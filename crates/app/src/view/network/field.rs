use std::collections::HashSet;
use std::ops::RangeInclusive;

use app_state::profiles::{
    self, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB,
    Family, Overrides,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Theme, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{AnyElement, App, AppContext, Context, Entity, ParentElement, SharedString, Styled, Window, div, px};

use super::item::{Item, Kind};
use super::{CONTROL_WIDTH, lockable, locked, save};
use crate::model::Model;
use crate::view::MainView;
use crate::view::widgets::text_input;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    ProxyPort,
    ApiPort,
    ApiSecret,
    ApiOrigin,
    WebDashboardUrl,
    TunIpv4,
    TunIpv6,
    TunExclude,
    DnsLogMemorySize,
    DnsLogRetention,
    DnsLogMaxSize,
    DnsLogFlushInterval,
}

pub const FIELDS: [Field; 12] = [
    Field::ProxyPort,
    Field::ApiPort,
    Field::ApiSecret,
    Field::ApiOrigin,
    Field::WebDashboardUrl,
    Field::TunIpv4,
    Field::TunIpv6,
    Field::TunExclude,
    Field::DnsLogMemorySize,
    Field::DnsLogRetention,
    Field::DnsLogMaxSize,
    Field::DnsLogFlushInterval,
];

const WIDE_CONTROL: f32 = 352.;

impl Field {
    fn is_wide(self) -> bool {
        matches!(self, Field::ApiOrigin | Field::WebDashboardUrl | Field::TunExclude)
    }

    fn placeholder(self) -> &'static str {
        match self {
            Field::ProxyPort => "例如：7890",
            Field::ApiPort => "例如：9090",
            Field::ApiSecret => "",
            Field::ApiOrigin => "例如：https://example.com",
            Field::WebDashboardUrl => "例如：https://example.com/ui.zip",
            Field::DnsLogMemorySize | Field::DnsLogRetention | Field::DnsLogMaxSize | Field::DnsLogFlushInterval => "",
            Field::TunIpv4 => "例如：172.19.0.1/30",
            Field::TunIpv6 => "例如：fdfe:dcba:9876::1/126",
            Field::TunExclude => "例如：192.168.0.0/16, 10.0.0.0/8",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Field::ProxyPort => "系统代理端口",
            Field::ApiPort => "API 端口",
            Field::ApiSecret => "密钥",
            Field::ApiOrigin => "CORS 允许来源",
            Field::WebDashboardUrl => "API Web 面板下载地址",
            Field::TunIpv4 => "IPv4 地址",
            Field::TunIpv6 => "IPv6 地址",
            Field::TunExclude => "排除网段",
            Field::DnsLogMemorySize => "内存记录数量",
            Field::DnsLogRetention => "保留时间",
            Field::DnsLogMaxSize => "存储容量上限",
            Field::DnsLogFlushInterval => "写入间隔",
        }
    }

    fn unit(self) -> Option<&'static str> {
        match self {
            Field::DnsLogMemorySize => Some("条"),
            Field::DnsLogRetention => Some("小时"),
            Field::DnsLogMaxSize => Some("MiB"),
            Field::DnsLogFlushInterval => Some("秒"),
            _ => None,
        }
    }

    fn applicable(self, o: &Overrides) -> bool {
        match self {
            Field::DnsLogMemorySize => o.dns_query_log.enabled,
            Field::DnsLogRetention | Field::DnsLogMaxSize | Field::DnsLogFlushInterval => o.dns_query_log.enabled && !o.dns_query_log.memory_only,
            Field::WebDashboardUrl => o.api.web_dashboard != Some(false),
            _ => true,
        }
    }

    pub fn preset(self) -> Option<&'static str> {
        match self {
            Field::TunExclude => Some("10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16"),
            _ => None,
        }
    }

    pub fn accepts(self, text: &str) -> bool {
        match self {
            Field::ProxyPort
            | Field::ApiPort
            | Field::DnsLogMemorySize
            | Field::DnsLogRetention
            | Field::DnsLogMaxSize
            | Field::DnsLogFlushInterval => text.chars().all(|c| c.is_ascii_digit()),
            Field::ApiSecret => profiles::is_api_secret(text),
            _ => true,
        }
    }

    pub fn saved(self, o: &Overrides) -> String {
        let port = |port: u16, default: u16| if port == 0 { default } else { port }.to_string();
        let tun_address = |family| profiles::tun_address(&o.tun, family).unwrap_or_default().to_owned();
        match self {
            Field::ProxyPort => port(o.proxy_port, DEFAULT_PROXY_PORT),
            Field::ApiPort => port(o.api.port, DEFAULT_API_PORT),
            Field::ApiSecret => o.api.secret.clone(),
            Field::ApiOrigin => o.api.allow_origin.join(", "),
            Field::WebDashboardUrl => o.api.web_dashboard_url.clone(),
            Field::TunIpv4 => tun_address(Family::V4),
            Field::TunIpv6 => tun_address(Family::V6),
            Field::TunExclude => o.tun.route_exclude_address.join(", "),
            Field::DnsLogMemorySize => o.dns_query_log.memory_size.to_string(),
            Field::DnsLogRetention => o.dns_query_log.retention_hours.to_string(),
            Field::DnsLogMaxSize => o.dns_query_log.max_size_mib.to_string(),
            Field::DnsLogFlushInterval => o.dns_query_log.flush_interval_seconds.to_string(),
        }
    }

    pub fn apply(self, text: &str, o: &mut Overrides) -> Result<(), &'static str> {
        let text = text.trim();
        let list = || text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>();
        let mut tun_address = |family, invalid| {
            if profiles::set_tun_address(&mut o.tun, family, text) {
                Ok(())
            } else {
                Err(if text.is_empty() { "IPv4 与 IPv6 地址至少保留一个" } else { invalid })
            }
        };
        match self {
            Field::ProxyPort => o.proxy_port = parse_port(text)?,
            Field::ApiPort => o.api.port = parse_port(text)?,
            Field::ApiSecret if text.is_empty() => return Err("密钥不能为空"),
            Field::ApiSecret => o.api.secret = text.to_owned(),
            Field::ApiOrigin => o.api.allow_origin = list(),
            Field::WebDashboardUrl if !profiles::is_web_dashboard_url(text) => return Err("地址格式无效"),
            Field::WebDashboardUrl => o.api.web_dashboard_url = text.to_owned(),
            Field::TunIpv4 => tun_address(Family::V4, "IPv4 地址格式无效")?,
            Field::TunIpv6 => tun_address(Family::V6, "IPv6 地址格式无效")?,
            Field::TunExclude => {
                let prefixes = list();
                if !prefixes.iter().all(|p| profiles::is_prefix(p)) {
                    return Err("网段格式无效");
                }
                o.tun.route_exclude_address = prefixes;
            }
            Field::DnsLogMemorySize => o.dns_query_log.memory_size = parse_within(text, DNS_QUERY_LOG_MEMORY_SIZE, "范围 1–100000")?,
            Field::DnsLogRetention => o.dns_query_log.retention_hours = parse_within(text, DNS_QUERY_LOG_RETENTION_HOURS, "范围 1–8760")?,
            Field::DnsLogMaxSize => o.dns_query_log.max_size_mib = parse_within(text, DNS_QUERY_LOG_SIZE_MIB, "范围 1–4294967295")?,
            Field::DnsLogFlushInterval => {
                o.dns_query_log.flush_interval_seconds = parse_within(text, DNS_QUERY_LOG_FLUSH_SECONDS, "范围 1–4294967295")?
            }
        }
        Ok(())
    }

    pub fn rejection(self, reason: &str, saved: &str) -> String {
        match self {
            Field::ApiSecret => reason.to_owned(),
            _ if saved.is_empty() => format!("{reason}，当前未设置"),
            _ => rejected_text(reason, saved),
        }
    }
}

pub fn parse_port(text: &str) -> Result<u16, &'static str> {
    text.trim().parse().ok().filter(|&port| port != 0).ok_or("端口范围 1–65535")
}

fn parse_within(text: &str, range: RangeInclusive<u32>, reason: &'static str) -> Result<u32, &'static str> {
    text.parse().ok().filter(|value| range.contains(value)).ok_or(reason)
}

pub fn rejected_text(reason: &str, saved: &str) -> String {
    format!("{reason}，已保存 {saved}")
}

pub struct Draft {
    saved: String,
    pub rejected: Option<&'static str>,
}

pub struct Entry {
    pub state: Entity<InputState>,
    pub draft: Option<Draft>,
}

pub struct Inputs {
    pub entries: [Entry; FIELDS.len()],
    pub proxy_address: Option<SharedString>,
    pub api_address: Option<SharedString>,
    added: HashSet<Item>,
    removed: Overrides,
}

impl Inputs {
    pub fn new(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let entries = FIELDS.map(|field| {
            let value = field.saved(model.read(cx).overrides());
            let state =
                cx.new(|cx| InputState::new(window, cx).placeholder(field.placeholder()).default_value(value).validate(move |text, _| field.accepts(text)));
            cx.subscribe_in(&state, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change if locked(&this.model, cx) => this.network_inputs.show_saved(field, &this.model, window, cx),
                InputEvent::Change => {
                    let saved = field.saved(this.model.read(cx).overrides());
                    this.network_inputs.entries[field as usize].draft = Some(Draft { saved, rejected: None });
                    this.network_inputs.added.extend(Item::of(field));
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => this.network_inputs.commit(field, &this.model, window, cx),
                InputEvent::Focus => {}
            })
            .detach();
            Entry { state, draft: None }
        });
        Self { entries, proxy_address: None, api_address: None, added: HashSet::new(), removed: Overrides::default() }
    }

    pub fn follow(&mut self, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        let locked = locked(model, cx);
        for field in FIELDS {
            let o = model.read(cx).overrides();
            let drafting = field.applicable(o) && self.entries[field as usize].draft.as_ref().is_some_and(|d| d.saved == field.saved(o));
            if locked || !drafting {
                self.show_saved(field, model, window, cx);
            }
        }
    }

    pub fn leave(&mut self, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        for field in FIELDS {
            self.commit(field, model, window, cx);
            self.show_saved(field, model, window, cx);
        }
        self.added.clear();
    }

    pub fn shows(&self, item: Item, o: &Overrides) -> bool {
        item.is_set(o) || self.added.contains(&item)
    }

    pub fn shown_overrides<'a>(&'a self, item: Item, m: &'a Model) -> &'a Overrides {
        if self.shows(item, m.overrides()) { m.overrides() } else { &self.removed }
    }

    pub fn add(&mut self, item: Item, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        let mut changed = model.read(cx).overrides().clone();
        item.add(&mut changed);
        let added = if item.is_set(&changed) { save(model, |o| *o = changed, cx) } else { !locked(model, cx) };
        if !added {
            return;
        }
        self.added.insert(item);
        if let Kind::Text(field) = item.kind() {
            self.show_saved(field, model, window, cx);
        }
        cx.notify();
    }

    pub fn remove(&mut self, item: Item, model: &Entity<Model>, cx: &mut Context<MainView>) {
        let saved = model.read(cx).overrides().clone();
        if locked(model, cx) || item.is_set(&saved) && !save(model, |o| item.remove(o), cx) {
            return;
        }
        self.removed = saved;
        self.added.remove(&item);
        if let Kind::Text(field) = item.kind() {
            self.entries[field as usize].draft = None;
        }
        cx.notify();
    }

    pub fn save_drafts(&self, model: &Entity<Model>, cx: &mut App) {
        for field in FIELDS {
            let _ = self.save_draft(field, model, cx);
        }
    }

    fn save_draft(&self, field: Field, model: &Entity<Model>, cx: &mut App) -> Result<(), &'static str> {
        let Entry { state, draft: Some(_) } = &self.entries[field as usize] else { return Ok(()) };
        let mut changed = model.read(cx).overrides().clone();
        field.apply(&state.read(cx).value(), &mut changed)?;
        save(model, |o| *o = changed, cx);
        Ok(())
    }

    fn commit(&mut self, field: Field, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        if !locked(model, cx)
            && let Err(reason) = self.save_draft(field, model, cx)
            && let Some(draft) = &mut self.entries[field as usize].draft
        {
            draft.rejected = Some(reason);
            cx.notify();
            return;
        }
        self.show_saved(field, model, window, cx);
    }

    fn show_saved(&mut self, field: Field, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        let o = model.read(cx).overrides();
        let shown = Item::of(field).is_none_or(|item| self.shows(item, o));
        let value = field.saved(o);
        let entry = &mut self.entries[field as usize];
        if shown && entry.state.read(cx).value() != value {
            entry.state.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        if entry.draft.take().is_some() {
            cx.notify();
        }
    }

    pub fn valid_text(&self, field: Field, m: &Model, cx: &App) -> String {
        let text = self.entries[field as usize].state.read(cx).value().trim().to_owned();
        if field.apply(&text, &mut m.overrides().clone()).is_ok() { text } else { field.saved(m.overrides()) }
    }

    pub fn control(&self, field: Field, m: &Model, theme: &Theme, cx: &App) -> AnyElement {
        let Entry { state, draft } = &self.entries[field as usize];
        let applicable = field.applicable(Item::of(field).map_or(m.overrides(), |item| self.shown_overrides(item, m)));
        let rejection = draft.as_ref().and_then(|d| Some(field.rejection(d.rejected?, &d.saved)));
        let input = text_input(state, cx)
            .disabled(m.is_starting_or_running() || !applicable)
            .aria_label(field.label())
            .font_family(theme.mono_font_family.clone())
            .text_xs()
            .when_some(field.unit(), |input, unit| {
                input.suffix(div().font_family(theme.font_family.clone()).text_color(theme.muted_foreground).child(unit))
            });
        let control = v_flex()
            .w(px(if field.is_wide() { WIDE_CONTROL } else { CONTROL_WIDTH }))
            .gap_1()
            .child(if field == Field::ApiSecret { input.mask_toggle() } else { input })
            .children(rejection.map(|text| div().text_xs().text_color(theme.danger).child(text)));
        lockable(("network-field-lock", field as usize), control, m)
    }
}

use std::collections::HashSet;
use std::ops::RangeInclusive;

use app_state::profiles::{
    self, CACHE_FILE_BUFFER_SIZE_MIB, CACHE_FILE_FLUSH_SECONDS, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DNS_CACHE_CAPACITY, DNS_OPTIMISTIC_TIMEOUT_HOURS,
    DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsCacheMode, Family, Overrides, TUN_MTU,
    TUN_UDP_NAT_MAX, TUN_UDP_TIMEOUT_SECONDS, WEB_DASHBOARD_UPDATE_HOURS,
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
    WebDashboardUpdate,
    WebDashboardClient,
    TunExcludeSet,
    TunRoute,
    TunRouteSet,
    TunMtu,
    TunUdpTimeout,
    TunUdpNatMax,
    DnsOptimisticTimeout,
    DnsCacheCapacity,
    CacheFilePath,
    CacheFileBuffer,
    CacheFileFlush,
    ClashController,
    ClashSecret,
    ClashMode,
    ClashOrigin,
    ClashUi,
    ClashUiUrl,
    ClashUiDetour,
}

pub const FIELDS: [Field; 32] = [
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
    Field::WebDashboardUpdate,
    Field::WebDashboardClient,
    Field::TunExcludeSet,
    Field::TunRoute,
    Field::TunRouteSet,
    Field::TunMtu,
    Field::TunUdpTimeout,
    Field::TunUdpNatMax,
    Field::DnsOptimisticTimeout,
    Field::DnsCacheCapacity,
    Field::CacheFilePath,
    Field::CacheFileBuffer,
    Field::CacheFileFlush,
    Field::ClashController,
    Field::ClashSecret,
    Field::ClashMode,
    Field::ClashOrigin,
    Field::ClashUi,
    Field::ClashUiUrl,
    Field::ClashUiDetour,
];

const WIDE_CONTROL: f32 = 352.;

impl Field {
    fn is_wide(self) -> bool {
        matches!(
            self,
            Field::ApiOrigin
                | Field::WebDashboardUrl
                | Field::TunExclude
                | Field::TunExcludeSet
                | Field::TunRoute
                | Field::TunRouteSet
                | Field::CacheFilePath
                | Field::ClashOrigin
                | Field::ClashUiUrl
        )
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
            Field::WebDashboardUpdate => "例如：24",
            Field::WebDashboardClient => "例如：default",
            Field::TunExcludeSet => "例如：geoip-cn, geoip-private",
            Field::TunRoute => "例如：10.0.0.0/8",
            Field::TunRouteSet => "例如：geoip-telegram",
            Field::TunMtu => "例如：1500",
            Field::TunUdpTimeout => "例如：300",
            Field::TunUdpNatMax => "例如：16384",
            Field::DnsOptimisticTimeout => "",
            Field::DnsCacheCapacity => "例如：1024",
            Field::CacheFilePath => "例如：cache.db",
            Field::CacheFileBuffer => "例如：1",
            Field::CacheFileFlush => "例如：60",
            Field::ClashController => "例如：127.0.0.1:9091",
            Field::ClashSecret => "",
            Field::ClashMode => "例如：Rule",
            Field::ClashOrigin => "例如：https://example.com",
            Field::ClashUi => "例如：ui",
            Field::ClashUiUrl => "例如：https://example.com/ui.zip",
            Field::ClashUiDetour => "例如：direct",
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
            Field::WebDashboardUpdate => "API Web 面板更新间隔",
            Field::WebDashboardClient => "API Web 面板下载客户端",
            Field::TunExcludeSet => "排除规则集",
            Field::TunRoute => "路由网段",
            Field::TunRouteSet => "路由规则集",
            Field::TunMtu => "MTU",
            Field::TunUdpTimeout => "UDP 超时",
            Field::TunUdpNatMax => "UDP NAT 会话上限",
            Field::DnsOptimisticTimeout => "过期后可用时长",
            Field::DnsCacheCapacity => "DNS 缓存容量",
            Field::CacheFilePath => "缓存文件路径",
            Field::CacheFileBuffer => "写入缓冲大小",
            Field::CacheFileFlush => "缓存文件写入间隔",
            Field::ClashController => "Clash API 监听地址",
            Field::ClashSecret => "Clash API 密钥",
            Field::ClashMode => "Clash API 默认模式",
            Field::ClashOrigin => "Clash API CORS 允许来源",
            Field::ClashUi => "Clash API 外部面板目录",
            Field::ClashUiUrl => "Clash API 面板下载地址",
            Field::ClashUiDetour => "Clash API 面板下载出站",
        }
    }

    fn unit(self) -> Option<&'static str> {
        match self {
            Field::DnsLogMemorySize | Field::DnsCacheCapacity => Some("条"),
            Field::DnsLogRetention | Field::WebDashboardUpdate | Field::DnsOptimisticTimeout => Some("小时"),
            Field::DnsLogMaxSize | Field::CacheFileBuffer => Some("MiB"),
            Field::DnsLogFlushInterval | Field::TunUdpTimeout | Field::CacheFileFlush => Some("秒"),
            _ => None,
        }
    }

    fn applicable(self, o: &Overrides) -> bool {
        match self {
            Field::DnsLogMemorySize => o.dns_query_log.enabled,
            Field::DnsLogRetention | Field::DnsLogMaxSize | Field::DnsLogFlushInterval => o.dns_query_log.enabled && !o.dns_query_log.memory_only,
            Field::WebDashboardUrl | Field::WebDashboardUpdate | Field::WebDashboardClient => o.api.web_dashboard != Some(false),
            Field::DnsOptimisticTimeout => o.dns_cache.mode == Some(DnsCacheMode::Optimistic),
            _ => true,
        }
    }

    fn is_secret(self) -> bool {
        matches!(self, Field::ApiSecret | Field::ClashSecret)
    }

    pub fn preset(self) -> Option<String> {
        let preset = match self {
            Field::TunExclude => "10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16",
            Field::ClashSecret => return Some(profiles::new_secret()),
            Field::WebDashboardUpdate => "24",
            Field::TunMtu => "65535",
            Field::TunUdpTimeout => "300",
            Field::TunUdpNatMax => "16384",
            Field::DnsCacheCapacity => "1024",
            Field::CacheFilePath => "cache.db",
            Field::CacheFileBuffer => "1",
            Field::CacheFileFlush => "60",
            Field::ClashController => "127.0.0.1:9091",
            Field::ClashMode => "Rule",
            Field::ClashUi => "ui",
            _ => return None,
        };
        Some(preset.to_owned())
    }

    fn slot(self, o: &mut Overrides) -> Option<Slot<'_>> {
        let slot = match self {
            Field::ApiOrigin => Slot::List(&mut o.api.allow_origin),
            Field::WebDashboardUrl => Slot::Url(&mut o.api.web_dashboard_url),
            Field::WebDashboardUpdate => Slot::Number(&mut o.api.web_dashboard_update_hours, WEB_DASHBOARD_UPDATE_HOURS, "范围 1–8760"),
            Field::WebDashboardClient => Slot::Text(&mut o.api.web_dashboard_http_client),
            Field::TunExclude => Slot::Prefixes(&mut o.tun.route_exclude_address),
            Field::TunExcludeSet => Slot::List(&mut o.tun.route_exclude_address_set),
            Field::TunRoute => Slot::Prefixes(&mut o.tun.route_address),
            Field::TunRouteSet => Slot::List(&mut o.tun.route_address_set),
            Field::TunMtu => Slot::Number(&mut o.tun.mtu, TUN_MTU, "范围 1280–65535"),
            Field::TunUdpTimeout => Slot::Number(&mut o.tun.udp_timeout_seconds, TUN_UDP_TIMEOUT_SECONDS, "范围 1–86400"),
            Field::TunUdpNatMax => Slot::Number(&mut o.tun.udp_nat_max, TUN_UDP_NAT_MAX, "范围 1–1000000"),
            Field::DnsCacheCapacity => Slot::Number(&mut o.dns_cache.capacity, DNS_CACHE_CAPACITY, "范围 1024–1000000"),
            Field::CacheFilePath => Slot::Text(&mut o.cache_file.path),
            Field::CacheFileBuffer => Slot::Number(&mut o.cache_file.buffer_size_mib, CACHE_FILE_BUFFER_SIZE_MIB, "范围 1–1024"),
            Field::CacheFileFlush => Slot::Number(&mut o.cache_file.flush_interval_seconds, CACHE_FILE_FLUSH_SECONDS, "范围 1–86400"),
            Field::ClashController => Slot::Address(&mut o.clash_api.external_controller),
            Field::ClashSecret => Slot::Text(&mut o.clash_api.secret),
            Field::ClashMode => Slot::Text(&mut o.clash_api.default_mode),
            Field::ClashOrigin => Slot::List(&mut o.clash_api.allow_origin),
            Field::ClashUi => Slot::Text(&mut o.clash_api.external_ui),
            Field::ClashUiUrl => Slot::Url(&mut o.clash_api.external_ui_download_url),
            Field::ClashUiDetour => Slot::Text(&mut o.clash_api.external_ui_download_detour),
            _ => return None,
        };
        Some(slot)
    }

    pub fn accepts(self, text: &str) -> bool {
        match self {
            Field::ProxyPort
            | Field::ApiPort
            | Field::DnsLogMemorySize
            | Field::DnsLogRetention
            | Field::DnsLogMaxSize
            | Field::DnsLogFlushInterval
            | Field::WebDashboardUpdate
            | Field::TunMtu
            | Field::TunUdpTimeout
            | Field::TunUdpNatMax
            | Field::DnsOptimisticTimeout
            | Field::DnsCacheCapacity
            | Field::CacheFileBuffer
            | Field::CacheFileFlush => text.chars().all(|c| c.is_ascii_digit()),
            Field::ApiSecret | Field::ClashSecret => profiles::is_api_secret(text),
            _ => true,
        }
    }

    pub fn saved(self, o: &Overrides) -> String {
        let port = |port: u16, default: u16| if port == 0 { default } else { port }.to_string();
        let tun_address = |family| profiles::tun_address(&o.tun, family).unwrap_or_default().to_owned();
        if let Some(slot) = self.slot(&mut o.clone()) {
            return slot.text();
        }
        match self {
            Field::ProxyPort => port(o.proxy_port, DEFAULT_PROXY_PORT),
            Field::ApiPort => port(o.api.port, DEFAULT_API_PORT),
            Field::ApiSecret => o.api.secret.clone(),
            Field::TunIpv4 => tun_address(Family::V4),
            Field::TunIpv6 => tun_address(Family::V6),
            Field::DnsLogMemorySize => o.dns_query_log.memory_size.to_string(),
            Field::DnsLogRetention => o.dns_query_log.retention_hours.to_string(),
            Field::DnsLogMaxSize => o.dns_query_log.max_size_mib.to_string(),
            Field::DnsLogFlushInterval => o.dns_query_log.flush_interval_seconds.to_string(),
            Field::DnsOptimisticTimeout => o.dns_cache.optimistic_timeout_hours.to_string(),
            _ => unreachable!("{self:?} has a slot"),
        }
    }

    pub fn apply(self, text: &str, o: &mut Overrides) -> Result<(), &'static str> {
        let text = text.trim();
        if let Some(slot) = self.slot(o) {
            return slot.apply(text);
        }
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
            Field::TunIpv4 => tun_address(Family::V4, "IPv4 地址格式无效")?,
            Field::TunIpv6 => tun_address(Family::V6, "IPv6 地址格式无效")?,
            Field::DnsLogMemorySize => o.dns_query_log.memory_size = parse_within(text, DNS_QUERY_LOG_MEMORY_SIZE, "范围 1–100000")?,
            Field::DnsLogRetention => o.dns_query_log.retention_hours = parse_within(text, DNS_QUERY_LOG_RETENTION_HOURS, "范围 1–8760")?,
            Field::DnsLogMaxSize => o.dns_query_log.max_size_mib = parse_within(text, DNS_QUERY_LOG_SIZE_MIB, "范围 1–4294967295")?,
            Field::DnsLogFlushInterval => {
                o.dns_query_log.flush_interval_seconds = parse_within(text, DNS_QUERY_LOG_FLUSH_SECONDS, "范围 1–4294967295")?
            }
            Field::DnsOptimisticTimeout => o.dns_cache.optimistic_timeout_hours = parse_within(text, DNS_OPTIMISTIC_TIMEOUT_HOURS, "范围 1–8760")?,
            _ => unreachable!("{self:?} has a slot"),
        }
        Ok(())
    }

    pub fn rejection(self, reason: &str, saved: &str) -> String {
        match self {
            Field::ApiSecret | Field::ClashSecret => reason.to_owned(),
            _ if saved.is_empty() => format!("{reason}，当前未设置"),
            _ => rejected_text(reason, saved),
        }
    }
}

enum Slot<'a> {
    Text(&'a mut String),
    Url(&'a mut String),
    Address(&'a mut String),
    List(&'a mut Vec<String>),
    Prefixes(&'a mut Vec<String>),
    Number(&'a mut Option<u32>, RangeInclusive<u32>, &'static str),
}

impl Slot<'_> {
    fn text(&self) -> String {
        match self {
            Slot::Text(text) | Slot::Url(text) | Slot::Address(text) => text.to_string(),
            Slot::List(list) | Slot::Prefixes(list) => list.join(", "),
            Slot::Number(number, ..) => number.map(|number| number.to_string()).unwrap_or_default(),
        }
    }

    fn apply(self, text: &str) -> Result<(), &'static str> {
        let list = || text.split(',').map(str::trim).filter(|item| !item.is_empty()).map(str::to_owned).collect::<Vec<_>>();
        match self {
            Slot::Url(_) if !profiles::is_web_dashboard_url(text) => return Err("地址格式无效"),
            Slot::Address(_) if !text.is_empty() && profiles::listen_address_port(text).is_none() => return Err("地址格式无效"),
            Slot::Text(to) | Slot::Url(to) | Slot::Address(to) => *to = text.to_owned(),
            Slot::Prefixes(_) if !list().iter().all(|prefix| profiles::is_prefix(prefix)) => return Err("网段格式无效"),
            Slot::List(to) | Slot::Prefixes(to) => *to = list(),
            Slot::Number(to, ..) if text.is_empty() => *to = None,
            Slot::Number(to, range, reason) => *to = Some(parse_within(text, range, reason)?),
        }
        Ok(())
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
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(field.placeholder())
                    .masked(field.is_secret())
                    .default_value(value)
                    .validate(move |text, _| field.accepts(text))
            });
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
        if locked(model, cx) || self.shows(item, &changed) {
            return;
        }
        item.add(&mut changed);
        if !item.is_set(&changed) {
            self.added.insert(item);
        } else if !save(model, |o| *o = changed, cx) {
            return;
        }
        if let Kind::Text(field) = item.kind() {
            self.show_saved(field, model, window, cx);
        }
        cx.notify();
    }

    pub fn remove(&mut self, item: Item, model: &Entity<Model>, cx: &mut Context<MainView>) {
        let saved = model.read(cx).overrides().clone();
        if locked(model, cx) || !self.shows(item, &saved) || item.is_set(&saved) && !save(model, |o| item.remove(o), cx) {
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
        let item = Item::of(field);
        let shown = item.is_none_or(|item| self.shows(item, o));
        if let Some(item) = item.filter(|item| item.is_set(o)) {
            self.added.remove(&item);
        }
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
            .child(if field.is_secret() { input.mask_toggle() } else { input })
            .children(rejection.map(|text| div().text_xs().text_color(theme.danger).child(text)));
        lockable(("network-field-lock", field as usize), control, m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_examples_are_valid_and_an_empty_text_removes_the_value() {
        for field in FIELDS.into_iter().filter(|field| Item::of(*field).is_some()) {
            let example = field.placeholder().trim_start_matches("例如：").to_owned();
            let texts: Vec<_> = [Some(example), field.preset()].into_iter().flatten().filter(|text| !text.is_empty()).collect();
            assert!(!texts.is_empty(), "{field:?}");
            for text in texts {
                let mut overrides = Overrides::default();
                assert!(field.accepts(&text), "{field:?} {text}");
                field.apply(&text, &mut overrides).unwrap();
                assert_eq!(field.saved(&overrides), text, "{field:?}");
                field.apply(" ", &mut overrides).unwrap();
                assert_eq!(field.saved(&overrides), "", "{field:?}");
            }
        }
    }

    #[test]
    fn optional_numbers_name_the_range_they_refuse() {
        let mut overrides = Overrides::default();
        for field in FIELDS {
            let Some(Slot::Number(_, range, reason)) = field.slot(&mut overrides) else { continue };
            assert_eq!(reason, format!("范围 {}–{}", range.start(), range.end()), "{field:?}");
            for refused in [range.start() - 1, range.end() + 1] {
                assert_eq!(field.apply(&refused.to_string(), &mut Overrides::default()), Err(reason), "{field:?}");
            }
        }
    }
}

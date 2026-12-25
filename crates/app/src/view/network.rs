use std::net::Ipv4Addr;
use std::ops::RangeInclusive;

use app_state::profiles::{
    self, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsMode, Family, Overrides,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::MainView;
use super::address::{Ids, address_field};
use super::picker::{self, Picker, PickerItem};
use super::widgets::RaisedButton as _;
use super::widgets::{
    Segmented, TactileSwitch, action_button, copy_action_button, section_header, setting_card,
    setting_row, text_input, tooltip, web_dashboard_button,
};
use crate::assets::AppIcon;
use crate::model::Model;

const CONTROL_WIDTH: f32 = 256.;
const LOCKED: &str = "核心运行时无法修改";
const DEFAULT: &str = "默认";
const UNSET: &str = "不设置";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Basic,
    Tun,
    Experimental,
}

const SECTIONS: [(Section, &str); 3] = [(Section::Basic, "基础设置"), (Section::Tun, "虚拟网卡"), (Section::Experimental, "实验性")];

pub fn sections(section: Section, cx: &Context<MainView>) -> impl IntoElement {
    let selected = SECTIONS.iter().position(|(s, _)| *s == section).unwrap_or(0);
    h_flex().flex_shrink_0().child(Segmented::new(
        "network-sections",
        SECTIONS.map(|(_, label)| label),
        selected,
        cx.listener(|this, index: &usize, window, cx| this.show_network(SECTIONS[*index].0, window, cx)),
    ))
}

pub fn network(section: Section, model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &Context<MainView>) -> AnyElement {
    let cards = v_flex().gap_4();
    match section {
        Section::Basic => cards.child(local_proxy(model, m, inputs, theme, cx)).child(api(model, m, inputs, theme, cx)),
        Section::Tun => cards.child(tun(model, m, inputs, theme, cx)),
        Section::Experimental => cards.child(dns_query_log(model, m, inputs, theme, cx)),
    }
    .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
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

const FIELDS: [Field; 12] = [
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

impl Field {
    fn placeholder(self) -> &'static str {
        match self {
            Field::ProxyPort => "例如：7890",
            Field::ApiPort => "例如：9090",
            Field::ApiSecret => "",
            Field::ApiOrigin => "例如：https://example.com",
            Field::WebDashboardUrl => DEFAULT,
            Field::DnsLogMemorySize | Field::DnsLogRetention | Field::DnsLogMaxSize | Field::DnsLogFlushInterval => "",
            Field::TunIpv4 => "例如：172.19.0.1/30",
            Field::TunIpv6 => "例如：fdfe:dcba:9876::1/126",
            Field::TunExclude => "例如：192.168.0.0/16, 10.0.0.0/8",
        }
    }

    fn label(self) -> &'static str {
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
            _ => true,
        }
    }

    fn accepts(self, text: &str) -> bool {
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

    fn saved(self, m: &Model) -> String {
        let o = m.overrides();
        let tun_address = |family| profiles::tun_address(&o.tun, family).unwrap_or_default().to_owned();
        match self {
            Field::ProxyPort => m.preferred_proxy_port().to_string(),
            Field::ApiPort => m.preferred_api_port().to_string(),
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

    fn apply(self, text: &str, o: &mut Overrides) -> Result<(), &'static str> {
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

    fn rejection(self, reason: &str, saved: &str) -> String {
        match self {
            Field::ApiSecret => reason.to_owned(),
            Field::WebDashboardUrl if saved.is_empty() => format!("{reason}，当前使用默认地址"),
            _ if saved.is_empty() => format!("{reason}，当前未设置"),
            _ => rejected_text(reason, saved),
        }
    }
}

pub(super) fn parse_port(text: &str) -> Result<u16, &'static str> {
    text.trim().parse().ok().filter(|&port| port != 0).ok_or("端口范围 1–65535")
}

fn parse_within(text: &str, range: RangeInclusive<u32>, reason: &'static str) -> Result<u32, &'static str> {
    text.parse().ok().filter(|value| range.contains(value)).ok_or(reason)
}

pub(super) fn rejected_text(reason: &str, saved: &str) -> String {
    format!("{reason}，已保存 {saved}")
}

struct Draft {
    saved: String,
    rejected: Option<&'static str>,
}

struct Entry {
    state: Entity<InputState>,
    draft: Option<Draft>,
}

pub struct Inputs {
    entries: [Entry; FIELDS.len()],
    proxy_address: Option<SharedString>,
    api_address: Option<SharedString>,
}

impl Inputs {
    pub fn new(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let entries = FIELDS.map(|field| {
            let value = field.saved(model.read(cx));
            let state =
                cx.new(|cx| InputState::new(window, cx).placeholder(field.placeholder()).default_value(value).validate(move |text, _| field.accepts(text)));
            cx.subscribe_in(&state, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change if locked(&this.model, cx) => this.network_inputs.show_saved(field, &this.model, window, cx),
                InputEvent::Change => {
                    let saved = field.saved(this.model.read(cx));
                    this.network_inputs.entries[field as usize].draft = Some(Draft { saved, rejected: None });
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => this.network_inputs.commit(field, &this.model, window, cx),
                InputEvent::Focus => {}
            })
            .detach();
            Entry { state, draft: None }
        });
        Self { entries, proxy_address: None, api_address: None }
    }

    pub fn follow(&mut self, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        let locked = locked(model, cx);
        for field in FIELDS {
            let m = model.read(cx);
            let drafting = field.applicable(m.overrides()) && self.entries[field as usize].draft.as_ref().is_some_and(|d| d.saved == field.saved(m));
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
        let entry = &mut self.entries[field as usize];
        let value = field.saved(model.read(cx));
        if entry.state.read(cx).value() != value {
            entry.state.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        if entry.draft.take().is_some() {
            cx.notify();
        }
    }

    fn valid_text(&self, field: Field, m: &Model, cx: &App) -> String {
        let text = self.entries[field as usize].state.read(cx).value().trim().to_owned();
        if field.apply(&text, &mut m.overrides().clone()).is_ok() { text } else { field.saved(m) }
    }

    fn control(&self, field: Field, m: &Model, theme: &Theme, cx: &App) -> AnyElement {
        let Entry { state, draft } = &self.entries[field as usize];
        let rejection = draft.as_ref().and_then(|d| Some(field.rejection(d.rejected?, &d.saved)));
        let input = text_input(state, cx)
            .disabled(m.is_starting_or_running() || !field.applicable(m.overrides()))
            .aria_label(field.label())
            .font_family(theme.mono_font_family.clone())
            .text_xs()
            .when_some(field.unit(), |input, unit| {
                input.suffix(div().font_family(theme.font_family.clone()).text_color(theme.muted_foreground).child(unit))
            });
        let control = v_flex()
            .w(px(CONTROL_WIDTH))
            .gap_1()
            .child(if field == Field::ApiSecret { input.mask_toggle() } else { input })
            .children(rejection.map(|text| div().text_xs().text_color(theme.danger).child(text)));
        lockable(("network-field-lock", field as usize), control, m)
    }
}

fn locked(model: &Entity<Model>, cx: &App) -> bool {
    model.read(cx).is_starting_or_running()
}

fn save(model: &Entity<Model>, change: impl FnOnce(&mut Overrides), cx: &mut App) -> bool {
    !locked(model, cx) && model.update(cx, |m, cx| m.set_overrides(change, cx))
}

fn lockable(id: impl Into<ElementId>, control: impl IntoElement, m: &Model) -> AnyElement {
    if !m.is_starting_or_running() {
        return control.into_any_element();
    }
    div()
        .relative()
        .child(control)
        .child(div().id(id).absolute().inset_0().block_mouse_except_scroll().tooltip(tooltip(LOCKED)))
        .into_any_element()
}

fn setting(label: &'static str, control: impl IntoElement, theme: &Theme) -> gpui_kit::Div {
    setting_row(label, h_flex().gap_3().child(control), theme)
}

fn address(
    ids: Ids,
    name: &'static str,
    allow_lan: bool,
    picked: fn(&mut Inputs) -> &mut Option<SharedString>,
    saved: Option<&str>,
    url: impl Fn(Ipv4Addr) -> String,
    m: &Model,
    cx: &Context<MainView>,
) -> AnyElement {
    let view = cx.entity();
    let pick = move |ip: &SharedString, _: &mut Window, cx: &mut App| {
        view.update(cx, |this, cx| {
            *picked(&mut this.network_inputs) = Some(ip.clone());
            cx.notify();
        })
    };
    address_field(ids, name, &m.listen_addresses(allow_lan), saved, CONTROL_WIDTH, |address| url(address.ip), pick, cx)
}

fn facts(values: &[String], theme: &Theme) -> impl IntoElement {
    v_flex().items_end().gap_0p5().children(values.iter().map(|value| {
        div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground.opacity(0.88)).child(value.clone())
    }))
}

fn switch(id: &'static str, label: &'static str, on: bool, m: &Model, model: &Entity<Model>, set: fn(&mut Overrides, bool)) -> AnyElement {
    switch_when(true, id, label, on, m, model, set)
}

fn switch_when(
    applicable: bool,
    id: &'static str,
    label: &'static str,
    on: bool,
    m: &Model,
    model: &Entity<Model>,
    set: fn(&mut Overrides, bool),
) -> AnyElement {
    let model = model.clone();
    let control = TactileSwitch::new(id).checked(on).accessibility_label(label).disabled(m.is_starting_or_running() || !applicable).on_click(move |on: &bool, _, cx| {
        let on = *on;
        save(&model, |o| set(o, on), cx);
    });
    lockable((id, 0usize), control, m)
}

fn mode_label(mode: Option<DnsMode>) -> &'static str {
    mode.map_or(UNSET, DnsMode::as_str)
}

fn dns_mode_picker(model: &Entity<Model>, m: &Model) -> Picker {
    let current = m.overrides().tun.dns_mode;
    let model = model.clone();
    Picker::new(
        "tun-dns-mode",
        move |open, cx| picker::field("DNS 模式", AppIcon::Globe, mode_label(current), open, cx).into_any_element(),
        move |value, _, cx| {
            let mode = DnsMode::parse(value);
            save(&model, |o| o.tun.dns_mode = mode, cx);
        },
    )
    .disabled(m.is_starting_or_running())
    .width(px(CONTROL_WIDTH))
    .selected(Some(mode_label(current)))
    .items(std::iter::once(None).chain(DnsMode::ALL.map(Some)).map(|mode| PickerItem::new(mode_label(mode))))
}

fn tun(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let saved = &m.overrides().tun;
    let running = m.running_tun();
    let mut card = setting_card(theme)
        .id("tun")
        .role(Role::Group)
        .aria_label("虚拟网卡")
        .child(section_header("虚拟网卡", None, theme))
        .child(setting(
            "地址",
            v_flex().gap_1p5().child(inputs.control(Field::TunIpv4, m, theme, cx)).child(inputs.control(Field::TunIpv6, m, theme, cx)),
            theme,
        ))
        .child(setting_row("自动路由", TactileSwitch::new("tun-auto-route").checked(true).disabled(true).accessibility_label("自动路由"), theme))
        .when(cfg!(windows), |card| {
            card.child(setting(
                "严格路由",
                switch("tun-strict-route", "严格路由", saved.strict_route, m, model, |o, on| o.tun.strict_route = on),
                theme,
            ))
        })
        .child(setting("排除网段", inputs.control(Field::TunExclude, m, theme, cx), theme))
        .when(cfg!(not(windows)), |card| card.child(setting(
            "排除 APNs",
            switch("tun-exclude-apns", "排除 APNs", saved.exclude_apns, m, model, |o, on| o.tun.exclude_apns = on),
            theme,
        )))
        .child(setting(
            "DNS 模式",
            lockable("tun-dns-mode-lock", div().w(px(CONTROL_WIDTH)).child(dns_mode_picker(model, m)), m),
            theme,
        ));
    if let Some(tun) = running {
        card = card.child(setting(
            "DNS 地址",
            if tun.dns_address.is_empty() { div().text_sm().child("无").into_any_element() } else { facts(&tun.dns_address, theme).into_any_element() },
            theme,
        ));
    }
    card
}

fn local_proxy(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let o = m.overrides();
    let port = m.proxy_port();
    let address = address(
        Ids { field: "proxy-address", picker: "proxy-address-picker", copy: "copy-proxy-address" },
        "系统代理地址",
        o.allow_lan,
        |inputs| &mut inputs.proxy_address,
        inputs.proxy_address.as_deref(),
        |ip| format!("{ip}:{port}"),
        m,
        cx,
    );
    setting_card(theme)
        .id("local-proxy")
        .role(Role::Group)
        .aria_label("系统代理")
        .child(section_header("系统代理", None, theme))
        .child(setting_row("地址", address, theme))
        .child(setting("端口", inputs.control(Field::ProxyPort, m, theme, cx), theme))
        .child(setting(
            "允许局域网连接",
            switch("proxy-lan", "系统代理允许局域网连接", o.allow_lan, m, model, |o, on| o.allow_lan = on),
            theme,
        ))
}

fn api(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let o = m.overrides();
    let endpoint = m.running_api();
    let port = endpoint.map_or_else(|| m.preferred_api_port(), |e| e.port as u16);
    let address = address(
        Ids { field: "api-address", picker: "api-address-picker", copy: "copy-api-address" },
        "API 地址",
        o.api.allow_lan,
        |inputs| &mut inputs.api_address,
        inputs.api_address.as_deref(),
        |ip| format!("http://{ip}:{port}"),
        m,
        cx,
    );
    let web_dashboard = m.web_dashboard_url().map(|_| {
        let model = model.clone();
        web_dashboard_button("api-web-dashboard", theme, move |_, _, cx| {
            if let Some(url) = model.read(cx).web_dashboard_url() {
                cx.open_url(&url);
            }
        })
        .into_any_element()
    });
    let regenerate = {
        let model = model.clone();
        action_button("new-secret", cx)
            .icon(Icon::new(AppIcon::Refresh))
            .label("重新生成")
            .disabled_raised(m.is_starting_or_running())
            .on_click(move |_, _, cx| {
                save(&model, |o| o.api.secret = profiles::new_secret(), cx);
            })
    };
    let secret = h_flex()
        .items_start()
        .gap_1p5()
        .child(inputs.control(Field::ApiSecret, m, theme, cx))
        .child(
            copy_action_button("copy-secret", endpoint.map_or_else(|| inputs.valid_text(Field::ApiSecret, m, cx), |e| e.secret.clone()), cx)
                .accessibility_label("复制")
                .tooltip("复制密钥"),
        )
        .child(lockable("new-secret-lock", regenerate, m));
    setting_card(theme)
        .id("api")
        .role(Role::Group)
        .aria_label("API")
        .child(section_header("API", web_dashboard, theme))
        .child(setting_row("地址", address, theme))
        .child(setting("端口", inputs.control(Field::ApiPort, m, theme, cx), theme))
        .child(setting("密钥", secret, theme))
        .child(setting(
            "允许局域网连接",
            switch("api-lan", "API 允许局域网连接", o.api.allow_lan, m, model, |o, on| o.api.allow_lan = on),
            theme,
        ))
        .child(setting("CORS 允许来源", inputs.control(Field::ApiOrigin, m, theme, cx), theme))
        .child(setting(
            "Private Network Access",
            switch("api-private-network", "Private Network Access", o.api.allow_private_network, m, model, |o, on| o.api.allow_private_network = on),
            theme,
        ))
        .child(setting(
            "Web 面板",
            switch("api-web-dashboard-switch", "API Web 面板", o.api.web_dashboard, m, model, |o, on| o.api.web_dashboard = on),
            theme,
        ))
        .child(setting("Web 面板下载地址", inputs.control(Field::WebDashboardUrl, m, theme, cx), theme))
}

fn dns_query_log(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let saved = &m.overrides().dns_query_log;
    let field = |field: Field| setting(field.label(), inputs.control(field, m, theme, cx), theme);
    setting_card(theme)
        .id("dns-query-log")
        .role(Role::Group)
        .aria_label("DNS 查询日志")
        .child(section_header("DNS 查询日志", None, theme))
        .child(setting(
            "启用 DNS 查询日志",
            switch("dns-log-enabled", "启用 DNS 查询日志", saved.enabled, m, model, |o, on| o.dns_query_log.enabled = on),
            theme,
        ))
        .child(setting(
            "仅保存在内存",
            switch_when(saved.enabled, "dns-log-memory-only", "仅保存在内存", saved.memory_only, m, model, |o, on| o.dns_query_log.memory_only = on),
            theme,
        ))
        .child(field(Field::DnsLogMemorySize))
        .when(!saved.memory_only, |card| {
            card.child(field(Field::DnsLogRetention)).child(field(Field::DnsLogMaxSize)).child(field(Field::DnsLogFlushInterval))
        })
}

#[cfg(test)]
mod tests {
    use app_state::core::Snapshot;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use gpui_kit::{Focusable, TestAppContext};

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn apply(field: Field, text: &str) -> Result<Overrides, &'static str> {
        let mut overrides = Overrides { proxy_port: 7890, ..Default::default() };
        overrides.api.port = 9090;
        overrides.api.secret = "saved".into();
        field.apply(text, &mut overrides).map(|()| overrides)
    }

    #[test]
    fn ports_are_taken_whole_and_in_range() {
        for text in ["", "0", "65536", "70000", "99999", "7 890", "-1"] {
            assert!(apply(Field::ProxyPort, text).is_err(), "{text}");
            assert!(apply(Field::ApiPort, text).is_err(), "{text}");
        }
        for (text, port) in [("1", 1), ("65535", 65535), ("07890", 7890), (" 8080 ", 8080)] {
            assert_eq!(apply(Field::ProxyPort, text).unwrap().proxy_port, port);
            assert_eq!(apply(Field::ApiPort, text).unwrap().api.port, port);
        }
    }

    #[test]
    fn a_rejected_value_leaves_every_override_alone() {
        let saved = apply(Field::ProxyPort, "7890").unwrap();
        for (field, text) in [
            (Field::ProxyPort, "70000"),
            (Field::ApiPort, "0"),
            (Field::ApiSecret, "  "),
            (Field::WebDashboardUrl, "example.com/ui.zip"),
            (Field::TunIpv4, "10.0.0.1"),
            (Field::TunIpv4, "10.0.0.1/33"),
            (Field::TunIpv4, "fd00::1/126"),
            (Field::TunIpv6, "fd00::1"),
            (Field::TunExclude, "10.0.0.0/8, 192.168.0.0"),
        ] {
            let mut overrides = saved.clone();
            assert!(field.apply(text, &mut overrides).is_err(), "{field:?} {text}");
            assert_eq!(overrides, saved, "{field:?} {text}");
        }
    }

    #[test]
    fn the_last_tun_address_cannot_be_cleared() {
        let mut overrides = apply(Field::TunIpv4, "").unwrap();
        assert_eq!(Field::TunIpv6.apply("", &mut overrides), Err("IPv4 与 IPv6 地址至少保留一个"));
        assert_eq!(overrides.tun.address.len(), 1);
    }

    #[test]
    fn a_rejection_names_the_saved_value_but_not_the_secret() {
        assert_eq!(Field::ProxyPort.rejection("端口范围 1–65535", "7890"), "端口范围 1–65535，已保存 7890");
        assert_eq!(Field::WebDashboardUrl.rejection("地址格式无效", ""), "地址格式无效，当前使用默认地址");
        assert_eq!(Field::TunExclude.rejection("网段格式无效", ""), "网段格式无效，当前未设置");
        assert_eq!(Field::ApiSecret.rejection("密钥不能为空", "saved"), "密钥不能为空");
    }

    #[test]
    fn every_field_finds_its_own_entry() {
        for (index, field) in FIELDS.into_iter().enumerate() {
            assert_eq!(field as usize, index);
        }
    }

    #[test]
    fn dns_query_log_numbers_are_taken_within_the_range_they_name() {
        type Read = fn(&Overrides) -> u32;
        let fields: [(Field, RangeInclusive<u32>, Read); 4] = [
            (Field::DnsLogMemorySize, DNS_QUERY_LOG_MEMORY_SIZE, |o| o.dns_query_log.memory_size),
            (Field::DnsLogRetention, DNS_QUERY_LOG_RETENTION_HOURS, |o| o.dns_query_log.retention_hours),
            (Field::DnsLogMaxSize, DNS_QUERY_LOG_SIZE_MIB, |o| o.dns_query_log.max_size_mib),
            (Field::DnsLogFlushInterval, DNS_QUERY_LOG_FLUSH_SECONDS, |o| o.dns_query_log.flush_interval_seconds),
        ];
        for (field, range, read) in fields {
            for value in [*range.start(), *range.end()] {
                assert_eq!(read(&apply(field, &value.to_string()).unwrap()), value, "{field:?}");
            }
            let named = format!("范围 {}–{}", range.start(), range.end());
            for text in ["".into(), "0".into(), (u64::from(*range.end()) + 1).to_string()] {
                assert_eq!(apply(field, &text).unwrap_err(), named, "{field:?} {text}");
            }
            assert!(!field.accepts("24h") && field.accepts("24"), "{field:?}");
        }
    }

    fn replace(ui: &Ui, field: Field, text: &str, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| {
            let input = ui.view.read(cx).network_inputs.entries[field as usize].state.clone();
            input.focus_handle(cx).focus(window, cx);
        });
        ui.press("secondary-a", cx);
        ui.input(text, cx);
    }

    fn port(ui: &Ui, cx: &TestAppContext) -> (String, bool, u16) {
        let (text, rejected) = cx.read(|cx| {
            let Entry { state, draft } = &ui.view.read(cx).network_inputs.entries[Field::ProxyPort as usize];
            (state.read(cx).value().to_string(), draft.as_ref().is_some_and(|d| d.rejected.is_some()))
        });
        (text, rejected, ui.fixture.stored().overrides.proxy_port)
    }

    #[gpui_kit::test]
    async fn a_port_is_saved_only_when_its_field_loses_focus(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        let (_, _, before) = port(&ui, cx);
        replace(&ui, Field::ProxyPort, "1", cx);
        assert_eq!(port(&ui, cx), ("1".into(), false, before));
        for (key, text) in [("8", "18"), ("0", "180"), ("8", "1808"), ("0", "18080")] {
            ui.input(key, cx);
            assert_eq!(port(&ui, cx), (text.into(), false, before));
        }
        ui.press("tab", cx);
        assert_eq!(port(&ui, cx), ("18080".into(), false, 18080));
    }

    #[gpui_kit::test]
    async fn a_port_out_of_range_stays_a_draft_until_the_page_is_left(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        replace(&ui, Field::ProxyPort, "18080", cx);
        ui.press("enter", cx);
        assert_eq!(port(&ui, cx), ("18080".into(), false, 18080));
        for refused in ["70000", "100000", "0", ""] {
            replace(&ui, Field::ProxyPort, "", cx);
            for digit in refused.chars() {
                ui.input(&digit.to_string(), cx);
            }
            if refused.is_empty() {
                ui.press("backspace", cx);
            }
            ui.press("tab", cx);
            assert_eq!(port(&ui, cx), (refused.into(), true, 18080));
        }
        ui.show(Page::Overview, cx);
        ui.show(Page::Network, cx);
        assert_eq!(port(&ui, cx), ("18080".into(), false, 18080));
    }

    #[gpui_kit::test]
    async fn copying_the_secret_takes_the_edited_text_unless_it_is_empty(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        let saved = ui.fixture.stored().overrides.api.secret;
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            ui.view.read(cx).page_scroll[Page::Network as usize].scroll_to_bottom();
        });
        for (text, copied) in [("edited", "edited"), ("", saved.as_str())] {
            replace(&ui, Field::ApiSecret, text, cx);
            if text.is_empty() {
                ui.press("backspace", cx);
            }
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.click("copy-secret", cx);
            });
            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(copied));
        }
    }

    #[gpui_kit::test]
    async fn the_picked_address_is_copied_until_lan_access_ends(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        let port = ui.fixture.model.read_with(cx, |m, _| m.proxy_port());
        let copied = |cx: &mut TestAppContext| {
            click(&ui, "copy-proxy-address", cx);
            cx.read_from_clipboard().and_then(|item| item.text()).unwrap()
        };
        assert_eq!(copied(cx), format!("127.0.0.1:{port}"));
        ui.fixture.model.update(cx, |m, cx| {
            m.interface_addresses = [("Wi-Fi", [192, 168, 1, 23]), ("vnic0", [10, 211, 55, 2])]
                .map(|(name, ip)| app_state::paths::InterfaceAddress { name: name.into(), ip: ip.into() })
                .into();
            cx.notify();
        });
        click(&ui, "proxy-lan", cx);
        assert_eq!(copied(cx), format!("127.0.0.1:{port}"));
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.within("proxy-address-picker").click("picker-field", cx);
            window.render_frame(cx);
            window.click(("pick", 2usize), cx);
        });
        assert_eq!(copied(cx), format!("10.211.55.2:{port}"));
        click(&ui, "copy-api-address", cx);
        assert!(cx.read_from_clipboard().and_then(|item| item.text()).unwrap().starts_with("http://127.0.0.1:"));
        click(&ui, "proxy-lan", cx);
        assert_eq!(copied(cx), format!("127.0.0.1:{port}"));
    }

    #[gpui_kit::test]
    async fn leaving_the_page_saves_a_valid_draft(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        replace(&ui, Field::ProxyPort, "65535", cx);
        ui.show(Page::Overview, cx);
        assert_eq!(port(&ui, cx).2, 65535);
    }

    #[gpui_kit::test]
    async fn closing_the_window_saves_a_valid_draft(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        replace(&ui, Field::ProxyPort, "65535", cx);
        let Ui { window, view, fixture } = ui;
        drop(view);
        cx.update_window(window, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.stored().overrides.proxy_port, 65535);
    }

    #[gpui_kit::test]
    async fn a_core_that_starts_discards_the_draft(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        let (saved, _, before) = port(&ui, cx);
        replace(&ui, Field::ProxyPort, "18080", cx);
        ui.run_core(Snapshot::default(), cx);
        assert_eq!(port(&ui, cx), (saved, false, before));
    }

    fn edit_as_agent(ui: &Ui, value: serde_json::Value, cx: &mut TestAppContext) {
        let edit = serde_json::from_value(value).unwrap();
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        ui.fixture.model.update(cx, |m, cx| m.answer_agent(app_state::agent::Request::EditSettings { edit, reply }, cx));
        cx.run_until_parked();
        assert!(answer.try_recv().unwrap().unwrap().changed);
    }

    fn shown(ui: &Ui, field: Field, cx: &TestAppContext) -> String {
        cx.read(|cx| ui.view.read(cx).network_inputs.entries[field as usize].state.read(cx).value().to_string())
    }

    #[gpui_kit::test]
    async fn the_page_follows_the_agent(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        let tun = serde_json::json!({ "address": ["fd00::1/126"], "route_exclude_address": ["10.0.0.0/8", "fd00::/8"] });
        let api = serde_json::json!({ "port": 1090, "allow_origin": ["https://a.example", "*"], "web_dashboard_url": "https://example.com/ui.zip" });
        edit_as_agent(&ui, serde_json::json!({ "overrides": { "proxy_port": 1080, "api": api, "tun": tun } }), cx);
        for (field, text) in [
            (Field::ProxyPort, "1080"),
            (Field::ApiPort, "1090"),
            (Field::ApiOrigin, "https://a.example, *"),
            (Field::WebDashboardUrl, "https://example.com/ui.zip"),
            (Field::TunIpv4, ""),
            (Field::TunIpv6, "fd00::1/126"),
            (Field::TunExclude, "10.0.0.0/8, fd00::/8"),
        ] {
            assert_eq!(shown(&ui, field, cx), text, "{field:?}");
        }
    }

    #[gpui_kit::test]
    async fn a_draft_outlives_what_the_agent_changes_in_other_fields(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        replace(&ui, Field::ProxyPort, "18080", cx);
        edit_as_agent(&ui, serde_json::json!({ "auto_run": true, "overrides": { "allow_lan": true, "api": { "port": 1090 }, "tun": { "dns_mode": "native" } } }), cx);
        assert_eq!((shown(&ui, Field::ProxyPort, cx), shown(&ui, Field::ApiPort, cx)), ("18080".into(), "1090".into()));
        ui.input("1", cx);
        ui.press("backspace", cx);
        ui.press("tab", cx);
        let stored = ui.fixture.stored();
        assert_eq!((stored.auto_run, stored.overrides.proxy_port, stored.overrides.allow_lan, stored.overrides.api.port), (true, 18080, true, 1090));
        assert_eq!(stored.overrides.tun.dns_mode, Some(DnsMode::Native));

        replace(&ui, Field::ProxyPort, "2000", cx);
        edit_as_agent(&ui, serde_json::json!({ "overrides": { "proxy_port": 3000 } }), cx);
        assert_eq!(port(&ui, cx), ("3000".into(), false, 3000));
    }

    fn show_section(ui: &Ui, section: Section, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| ui.view.update(cx, |view, cx| view.show_network(section, window, cx)));
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    fn click(ui: &Ui, id: &'static str, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    fn switches(ui: &Ui, cx: &mut TestAppContext) -> Vec<&'static str> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            ["proxy-lan", "api-lan", "tun-auto-route", "dns-log-enabled"].into_iter().filter(|id| window.try_find(*id).is_some()).collect()
        })
    }

    #[gpui_kit::test]
    async fn each_section_shows_its_own_cards(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        assert_eq!(switches(&ui, cx), ["proxy-lan", "api-lan"]);
        for (section, shown) in [
            (Section::Tun, vec!["tun-auto-route"]),
            (Section::Experimental, vec!["dns-log-enabled"]),
            (Section::Basic, vec!["proxy-lan", "api-lan"]),
        ] {
            ui.act(cx, |window, cx| {
                let index = SECTIONS.iter().position(|(s, _)| *s == section).unwrap();
                window.within("network-sections").click(index, cx);
            });
            assert_eq!(switches(&ui, cx), shown, "{section:?}");
        }
        show_section(&ui, Section::Experimental, cx);
        ui.show(Page::Overview, cx);
        ui.show(Page::Network, cx);
        assert_eq!(switches(&ui, cx), ["dns-log-enabled"]);
    }

    #[gpui_kit::test]
    async fn changing_the_section_saves_a_valid_draft_and_drops_an_invalid_one(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        replace(&ui, Field::ProxyPort, "18080", cx);
        show_section(&ui, Section::Experimental, cx);
        assert_eq!(port(&ui, cx), ("18080".into(), false, 18080));
        replace(&ui, Field::DnsLogMemorySize, "100001", cx);
        show_section(&ui, Section::Basic, cx);
        assert_eq!((shown(&ui, Field::DnsLogMemorySize, cx), ui.fixture.stored().overrides.dns_query_log.memory_size), ("1000".into(), 1000));
    }

    #[gpui_kit::test]
    async fn dns_query_log_settings_outlive_the_switches_that_disable_them(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        show_section(&ui, Section::Experimental, cx);
        let log = |ui: &Ui| ui.fixture.stored().overrides.dns_query_log;
        let numbers = |ui: &Ui, cx: &mut TestAppContext| {
            let fields = [Field::DnsLogMemorySize, Field::DnsLogRetention, Field::DnsLogMaxSize, Field::DnsLogFlushInterval];
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                fields.into_iter().filter(|field| window.try_find_by_label(field.label()).is_some()).count()
            })
        };
        assert!(log(&ui).enabled && log(&ui).memory_only && numbers(&ui, cx) == 1);

        click(&ui, "dns-log-memory-only", cx);
        assert!(!log(&ui).memory_only && numbers(&ui, cx) == 4);
        for (field, text) in [
            (Field::DnsLogMemorySize, "500"),
            (Field::DnsLogRetention, "48"),
            (Field::DnsLogMaxSize, "128"),
            (Field::DnsLogFlushInterval, "10"),
        ] {
            replace(&ui, field, text, cx);
        }
        ui.press("enter", cx);
        let saved = log(&ui);
        assert_eq!((saved.memory_size, saved.retention_hours, saved.max_size_mib, saved.flush_interval_seconds), (500, 48, 128, 10));

        click(&ui, "dns-log-enabled", cx);
        assert!(!log(&ui).enabled && numbers(&ui, cx) == 4);
        click(&ui, "dns-log-memory-only", cx);
        assert!(!log(&ui).memory_only);
        click(&ui, "dns-log-enabled", cx);
        click(&ui, "dns-log-memory-only", cx);
        assert!(numbers(&ui, cx) == 1);
        click(&ui, "dns-log-memory-only", cx);
        assert_eq!(log(&ui), saved);
        for (field, text) in [(Field::DnsLogRetention, "48"), (Field::DnsLogMaxSize, "128"), (Field::DnsLogFlushInterval, "10")] {
            assert_eq!(shown(&ui, field, cx), text, "{field:?}");
        }
    }

    #[gpui_kit::test]
    async fn turning_the_dns_query_log_off_drops_a_rejected_draft(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        show_section(&ui, Section::Experimental, cx);
        replace(&ui, Field::DnsLogMemorySize, "0", cx);
        ui.press("enter", cx);
        assert_eq!(shown(&ui, Field::DnsLogMemorySize, cx), "0");
        click(&ui, "dns-log-enabled", cx);
        assert_eq!(shown(&ui, Field::DnsLogMemorySize, cx), "1000");
        assert_eq!(ui.fixture.stored().overrides.dns_query_log.memory_size, 1000);
    }

    #[gpui_kit::test]
    async fn a_running_core_locks_the_dns_query_log(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Network, cx);
        show_section(&ui, Section::Experimental, cx);
        let before = ui.fixture.stored();
        ui.run_core(Snapshot::default(), cx);
        click(&ui, "dns-log-enabled", cx);
        click(&ui, "dns-log-memory-only", cx);
        assert_eq!(ui.fixture.stored(), before);
    }
}

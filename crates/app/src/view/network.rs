mod add;
mod field;
mod item;

use std::net::Ipv4Addr;

use app_state::profiles::{self, DnsCacheMode, Overrides};
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, Div, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt as _, Window, div, px,
};

use super::look::LOOK;
use super::MainView;
use super::address::{Ids, address_field};
use super::motion::Fold;
use super::picker::{self, Picker, PickerItem};
use super::widgets::RaisedButton as _;
use super::widgets::{
    CONTROL_RADIUS, Pressable, Segmented, TactileSwitch, accent_ink, action_button, control_hover, copy_action_button, hairline, quiet_button, section_header,
    setting_card, tooltip, web_dashboard_button,
};
use crate::assets::AppIcon;
use crate::model::Model;
use field::Field;
pub use field::Inputs;
pub(super) use field::{parse_port, rejected_text};
use item::{Card, Choice, Item, Kind};

const CONTROL_WIDTH: f32 = 256.;
const LOCKED: &str = "核心运行时无法修改";
const ADD: &str = "添加覆写项";
const ROW_REACH: f32 = 8.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Basic,
    Tun,
    Dns,
    Experimental,
}

const SECTIONS: [(Section, &str); 4] =
    [(Section::Basic, "基础设置"), (Section::Tun, "虚拟网卡"), (Section::Dns, "DNS"), (Section::Experimental, "实验性")];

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
    let page = Page { model, m, inputs, theme, cx };
    let cards = v_flex().gap_4();
    match section {
        Section::Basic => cards.child(page.local_proxy()).child(page.api()),
        Section::Tun => cards.child(page.tun()),
        Section::Dns => cards.child(page.optional(Card::DnsCache)),
        Section::Experimental => {
            cards.child(page.dns_query_log()).children([Card::CacheFile, Card::DelayTest, Card::ClashApi].map(|card| page.optional(card)))
        }
    }
    .into_any_element()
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

fn section_card(id: &'static str, title: &'static str, trailing: Option<AnyElement>, theme: &Theme) -> gpui_kit::Stateful<Div> {
    setting_card(theme).id(id).role(Role::Group).aria_label(title).child(section_header(title, trailing, theme))
}

struct Label {
    leading: Option<AnyElement>,
    text: &'static str,
    hint: Option<&'static str>,
}

impl From<&'static str> for Label {
    fn from(text: &'static str) -> Self {
        Self { leading: None, text, hint: None }
    }
}

fn row(label: impl Into<Label>, control: impl IntoElement, theme: &Theme) -> Div {
    let Label { leading, text, hint } = label.into();
    let label = h_flex()
        .flex_1()
        .min_w_0()
        .gap_1p5()
        .children(leading)
        .child(div().text_size(px(13.5)).child(text))
        .children(hint.map(|hint| {
            div()
                .id(SharedString::from(format!("hint-{text}")))
                .flex_shrink_0()
                .text_color(theme.muted_foreground.opacity(0.6))
                .tooltip(tooltip(hint))
                .child(Icon::new(AppIcon::Info).size(px(14.)))
        }));
    h_flex().min_h(px(46.)).py(px(9.)).gap_4().border_t_1().border_color(hairline(theme)).child(label).child(control)
}

fn facts(values: &[String], theme: &Theme) -> impl IntoElement {
    v_flex().items_end().gap_0p5().children(values.iter().map(|value| {
        div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground.opacity(0.88)).child(value.clone())
    }))
}

struct Page<'a> {
    model: &'a Entity<Model>,
    m: &'a Model,
    inputs: &'a Inputs,
    theme: &'a Theme,
    cx: &'a Context<'a, MainView>,
}

impl Page<'_> {
    fn field(&self, field: Field) -> AnyElement {
        self.inputs.control(field, self.m, self.theme, self.cx)
    }

    fn field_row(&self, field: Field) -> Div {
        row(field.label(), self.field(field), self.theme)
    }

    fn switch(&self, id: impl Into<ElementId>, label: &'static str, on: bool, applicable: bool, set: impl Fn(&mut Overrides, bool) + 'static) -> AnyElement {
        let (id, model) = (id.into(), self.model.clone());
        let control = TactileSwitch::new(id.clone())
            .checked(on)
            .accessibility_label(label)
            .disabled(self.m.is_starting_or_running() || !applicable)
            .on_click(move |on: &bool, _, cx| {
                let on = *on;
                save(&model, |o| set(o, on), cx);
            });
        lockable((id, "lock"), control, self.m)
    }

    fn choice(&self, item: Item, choice: Choice, o: &Overrides) -> AnyElement {
        let Choice { options, get, set, .. } = choice;
        let (label, current, model) = (item.label(), get(o), self.model.clone());
        let shown = options.iter().find(|(value, ..)| Some(*value) == current).map_or("", |(_, label, _)| *label);
        let locked = self.m.is_starting_or_running();
        let picker = Picker::new(
            ("override-choice", item as usize),
            move |open, cx| picker::field(label, item.icon(), shown, open, cx).tab_stop(!locked).into_any_element(),
            move |value, _, cx| {
                save(&model, |o| set(o, Some(value)), cx);
            },
        )
        .disabled(locked)
        .width(px(CONTROL_WIDTH))
        .selected(current)
        .items(options.iter().map(|&(value, label, detail)| PickerItem::new(value).label(label).detail(detail)));
        lockable(("override-choice-lock", item as usize), div().w(px(CONTROL_WIDTH)).child(picker), self.m)
    }

    fn optional(&self, card: Card) -> impl IntoElement {
        section_card(card.id(), card.title(), None, self.theme).children(self.overrides(card))
    }

    fn overrides(&self, card: Card) -> impl Iterator<Item = AnyElement> {
        card.items().map(|item| self.override_row(item)).chain([self.add_row(card)])
    }

    fn optimistic_timeout_row(&self) -> impl IntoElement {
        let field = Field::DnsOptimisticTimeout;
        let label = Label { leading: Some(div().w(px(19.)).into_any_element()), text: field.label(), hint: Some("过期记录仍可返回的时间") };
        Fold::new("optimistic-timeout", self.m.overrides().dns_cache.mode == Some(DnsCacheMode::Optimistic), row(label, self.field(field), self.theme))
    }

    fn override_row(&self, item: Item) -> AnyElement {
        let o = self.inputs.shown_overrides(item, self.m);
        let control = match item.kind() {
            Kind::Switch(switch) => {
                self.switch(("override-switch", item as usize), item.label(), (switch.get)(o).unwrap_or(true), true, move |o, on| (switch.set)(o, Some(on)))
            }
            Kind::Text(field) => self.field(field),
            Kind::Choice(choice) => self.choice(item, choice, o),
        };
        let label = Label { leading: Some(self.remove_button(item)), text: item.label(), hint: Some(item.hint()) };
        let body = div()
            .px(px(ROW_REACH))
            .child(row(label, control, self.theme))
            .when(item == Item::DnsCacheMode, |el| el.child(self.optimistic_timeout_row()));
        div()
            .mx(px(-ROW_REACH))
            .child(Fold::new(("override", item as usize), self.inputs.shows(item, self.m.overrides()), body))
            .into_any_element()
    }

    fn remove_button(&self, item: Item) -> AnyElement {
        let button = quiet_button(("remove-override", item as usize), self.cx)
            .size(px(22.))
            .p_0()
            .icon(Icon::new(AppIcon::MinusCircle).size(px(16.)))
            .accessibility_label(SharedString::from(format!("移除 {}", item.label())))
            .tooltip("移除")
            .disabled_raised(self.m.is_starting_or_running())
            .on_click(self.cx.listener(move |this, _, _, cx| this.network_inputs.remove(item, &this.model, cx)));
        div().ml(px(-3.)).flex_shrink_0().child(lockable(("remove-override-lock", item as usize), button, self.m)).into_any_element()
    }

    fn add_row(&self, card: Card) -> AnyElement {
        let theme = self.theme;
        let enabled = !self.m.is_starting_or_running();
        let hover = control_hover(theme);
        let button = h_flex()
            .id(("add-override", card as usize))
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{ADD} {}", card.title())))
            .min_h(px(34.))
            .px(px(ROW_REACH))
            .gap_1p5()
            .rounded(px(CONTROL_RADIUS))
            .text_size(px(13.5))
            .text_color(accent_ink(theme))
            .child(div().w(px(19.)).flex_shrink_0().child(Icon::new(AppIcon::PlusCircle).size(px(16.))))
            .child(ADD)
            .when(!enabled, |el| el.opacity(0.5))
            .when(enabled, |el| {
                el.pressable(theme)
                    .cursor(LOOK.control_cursor)
                    .hover(move |s| s.bg(hover))
                    .on_click(self.cx.listener(move |this, _, window, cx| add::open(card, &this.model, window, cx)))
            });
        let body = v_flex()
            .child(div().mx(px(ROW_REACH)).h(px(1.)).bg(hairline(theme)))
            .child(div().py(px(5.)).child(lockable(("add-override-lock", card as usize), button, self.m)));
        let open = card.items().any(|item| !self.inputs.shows(item, self.m.overrides()));
        div().mx(px(-ROW_REACH)).child(Fold::new(("add-override-row", card as usize), open, body)).into_any_element()
    }

    fn address(
        &self,
        ids: Ids,
        allow_lan: bool,
        picked: fn(&mut Inputs) -> &mut Option<SharedString>,
        saved: Option<&str>,
        url: impl Fn(Ipv4Addr) -> String,
    ) -> AnyElement {
        let view = self.cx.entity();
        let pick = move |ip: &SharedString, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                *picked(&mut this.network_inputs) = Some(ip.clone());
                cx.notify();
            })
        };
        address_field(ids, &self.m.listen_addresses(allow_lan), saved, CONTROL_WIDTH, |address| url(address.ip), pick, self.cx)
    }

    fn local_proxy(&self) -> impl IntoElement {
        let (o, port) = (self.m.overrides(), self.m.proxy_port());
        let address = self.address(
            Ids { name: "系统代理地址", field: "proxy-address", picker: "proxy-address-picker", copy: "copy-proxy-address", align_end: true },
            o.allow_lan,
            |inputs| &mut inputs.proxy_address,
            self.inputs.proxy_address.as_deref(),
            |ip| format!("{ip}:{port}"),
        );
        section_card("local-proxy", "系统代理", None, self.theme)
            .child(row("地址", address, self.theme))
            .child(row("端口", self.field(Field::ProxyPort), self.theme))
            .child(row("允许局域网连接", self.switch("proxy-lan", "系统代理允许局域网连接", o.allow_lan, true, |o, on| o.allow_lan = on), self.theme))
    }

    fn api(&self) -> impl IntoElement {
        let Self { model, m, inputs, theme, cx } = *self;
        let o = m.overrides();
        let endpoint = m.running_api();
        let port = endpoint.map_or_else(|| m.preferred_api_port(), |e| e.port as u16);
        let address = self.address(
            Ids { name: "API 地址", field: "api-address", picker: "api-address-picker", copy: "copy-api-address", align_end: true },
            o.api.allow_lan,
            |inputs| &mut inputs.api_address,
            inputs.api_address.as_deref(),
            |ip| format!("http://{ip}:{port}"),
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
            .child(self.field(Field::ApiSecret))
            .child(
                copy_action_button("copy-secret", endpoint.map_or_else(|| inputs.valid_text(Field::ApiSecret, m, cx), |e| e.secret.clone()), cx)
                    .accessibility_label("复制")
                    .tooltip("复制密钥"),
            )
            .child(lockable("new-secret-lock", regenerate, m));
        section_card(Card::Api.id(), Card::Api.title(), web_dashboard, theme)
            .child(row("地址", address, theme))
            .child(row("端口", self.field(Field::ApiPort), theme))
            .child(row("密钥", secret, theme))
            .child(row("允许局域网连接", self.switch("api-lan", "API 允许局域网连接", o.api.allow_lan, true, |o, on| o.api.allow_lan = on), theme))
            .children(self.overrides(Card::Api))
    }

    fn tun(&self) -> impl IntoElement {
        let (m, theme) = (self.m, self.theme);
        let address = v_flex().gap_1p5().child(self.field(Field::TunIpv4)).child(self.field(Field::TunIpv6));
        let apns = Label { leading: None, text: "排除 APNs", hint: Some("Apple 推送服务不经过虚拟网卡与系统代理") };
        section_card(Card::Tun.id(), Card::Tun.title(), None, theme)
            .child(row("地址", address, theme))
            .when(cfg!(not(windows)), |card| {
                let on = m.overrides().tun.exclude_apns;
                card.child(row(apns, self.switch("tun-exclude-apns", "排除 APNs", on, true, |o, on| o.tun.exclude_apns = on), theme))
            })
            .children(m.running_tun().map(|tun| {
                let addresses = if tun.dns_address.is_empty() { div().text_sm().child("无").into_any_element() } else { facts(&tun.dns_address, theme).into_any_element() };
                row("DNS 地址", addresses, theme)
            }))
            .children(self.overrides(Card::Tun))
    }

    fn dns_query_log(&self) -> impl IntoElement {
        let saved = &self.m.overrides().dns_query_log;
        let enabled = self.switch("dns-log-enabled", "启用 DNS 查询日志", saved.enabled, true, |o, on| o.dns_query_log.enabled = on);
        let memory_only = self.switch("dns-log-memory-only", "仅保存在内存", saved.memory_only, saved.enabled, |o, on| o.dns_query_log.memory_only = on);
        section_card("dns-query-log", "DNS 查询日志", None, self.theme)
            .child(row("启用 DNS 查询日志", enabled, self.theme))
            .child(row("仅保存在内存", memory_only, self.theme))
            .child(self.field_row(Field::DnsLogMemorySize))
            .when(!saved.memory_only, |card| {
                card.children([Field::DnsLogRetention, Field::DnsLogMaxSize, Field::DnsLogFlushInterval].map(|field| self.field_row(field)))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::ops::RangeInclusive;

    use app_state::core::Snapshot;
    use app_state::profiles::{DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsMode};
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use gpui_kit::{AppContext, Focusable, TestAppContext};

    use super::field::{Entry, FIELDS};
    use super::*;
    use crate::view::Page as Shown;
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Overview, cx);
        ui.show(Shown::Network, cx);
        assert_eq!(port(&ui, cx), ("18080".into(), false, 18080));
    }

    #[gpui_kit::test]
    async fn copying_the_secret_takes_the_edited_text_unless_it_is_empty(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        let saved = ui.fixture.stored().overrides.api.secret;
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            ui.view.read(cx).page_scroll[Shown::Network as usize].scroll_to_bottom();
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
        replace(&ui, Field::ProxyPort, "65535", cx);
        ui.show(Shown::Overview, cx);
        assert_eq!(port(&ui, cx).2, 65535);
    }

    #[gpui_kit::test]
    async fn closing_the_window_saves_a_valid_draft(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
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

    fn click(ui: &Ui, id: impl Into<ElementId>, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    fn switches(ui: &Ui, cx: &mut TestAppContext) -> Vec<&'static str> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            ["proxy-lan", "api-lan", "dns-log-enabled"].into_iter().filter(|id| window.try_find(*id).is_some()).collect()
        })
    }

    #[gpui_kit::test]
    async fn each_section_shows_its_own_cards(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        assert_eq!(switches(&ui, cx), ["proxy-lan", "api-lan"]);
        for (section, shown) in [
            (Section::Tun, vec![]),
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
        ui.show(Shown::Overview, cx);
        ui.show(Shown::Network, cx);
        assert_eq!(switches(&ui, cx), ["dns-log-enabled"]);
    }

    #[gpui_kit::test]
    async fn changing_the_section_saves_a_valid_draft_and_drops_an_invalid_one(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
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
        ui.show(Shown::Network, cx);
        show_section(&ui, Section::Experimental, cx);
        let before = ui.fixture.stored();
        ui.run_core(Snapshot::default(), cx);
        click(&ui, "dns-log-enabled", cx);
        click(&ui, "dns-log-memory-only", cx);
        assert_eq!(ui.fixture.stored(), before);
    }

    fn rows(ui: &Ui, cx: &mut TestAppContext) -> Vec<Item> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            let items = item::CARDS.into_iter().flat_map(Card::items);
            items.filter(|item| window.try_find(("remove-override", *item as usize)).is_some()).collect()
        })
    }

    fn has(ui: &Ui, id: impl Into<ElementId>, cx: &mut TestAppContext) -> bool {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
    }

    fn overrides(ui: &Ui) -> Overrides {
        ui.fixture.stored().overrides
    }

    #[gpui_kit::test]
    async fn items_move_from_the_drawer_to_the_card_until_none_is_left(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        show_section(&ui, Section::Tun, cx);
        overrides_without_strict_route(&ui, cx);
        assert_eq!(rows(&ui, cx), []);
        click(&ui, ("add-override", Card::Tun as usize), cx);
        click(&ui, ("pick-override", Item::TunExclude as usize), cx);
        assert_eq!(overrides(&ui).tun.route_exclude_address, ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"]);
        assert_eq!(shown(&ui, Field::TunExclude, cx), "10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16");
        assert!(!has(&ui, ("pick-override", Item::TunExclude as usize), cx) && cx.read(crate::view::drawer::is_open));
        for item in Card::Tun.items().filter(|item| *item != Item::TunExclude) {
            click(&ui, ("pick-override", item as usize), cx);
        }
        assert_eq!(overrides(&ui).tun.dns_mode, Some(DnsMode::Hijack));
        assert!(!cx.read(crate::view::drawer::is_open));
        assert_eq!(rows(&ui, cx), Card::Tun.items().collect::<Vec<_>>());
        assert!(!has(&ui, ("add-override", Card::Tun as usize), cx));
        click(&ui, ("remove-override", Item::TunDnsMode as usize), cx);
        assert_eq!(overrides(&ui).tun.dns_mode, None);
        assert!(has(&ui, ("add-override", Card::Tun as usize), cx));
    }

    fn overrides_without_strict_route(ui: &Ui, cx: &mut TestAppContext) {
        ui.fixture.model.update(cx, |m, cx| m.set_overrides(|o| o.tun.strict_route = None, cx));
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    async fn the_optimistic_timeout_shows_only_with_its_mode(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        show_section(&ui, Section::Dns, cx);
        let timeout = |cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.try_find_by_label(Field::DnsOptimisticTimeout.label()).is_some()
            })
        };
        let set = |mode, cx: &mut TestAppContext| {
            ui.fixture.model.update(cx, |m, cx| m.set_overrides(|o| o.dns_cache.mode = mode, cx));
            cx.run_until_parked();
        };
        assert!(!timeout(cx));
        set(Some(DnsCacheMode::Optimistic), cx);
        assert!(timeout(cx));
        replace(&ui, Field::DnsOptimisticTimeout, "24", cx);
        ui.press("enter", cx);
        assert_eq!(overrides(&ui).dns_cache.optimistic_timeout_hours, 24);
        for mode in [Some(DnsCacheMode::Normal), None] {
            set(mode, cx);
            assert!(!timeout(cx));
        }
    }

    #[gpui_kit::test]
    async fn an_item_without_a_value_stays_until_the_page_is_left(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        assert_eq!(rows(&ui, cx), [Item::WebDashboard]);
        let before = overrides(&ui);
        click(&ui, ("add-override", Card::Api as usize), cx);
        click(&ui, ("pick-override", Item::ApiOrigin as usize), cx);
        click(&ui, ("pick-override", Item::WebDashboardUrl as usize), cx);
        ui.press("escape", cx);
        assert_eq!(rows(&ui, cx), [Item::WebDashboard, Item::WebDashboardUrl, Item::ApiOrigin]);
        assert_eq!(overrides(&ui), before);
        replace(&ui, Field::ApiOrigin, "https://a.example", cx);
        ui.press("enter", cx);
        ui.show(Shown::Overview, cx);
        ui.show(Shown::Network, cx);
        assert_eq!(rows(&ui, cx), [Item::WebDashboard, Item::ApiOrigin]);
        assert_eq!(overrides(&ui).api.allow_origin, ["https://a.example"]);

        replace(&ui, Field::ApiOrigin, "", cx);
        ui.press("backspace", cx);
        ui.press("enter", cx);
        assert!(overrides(&ui).api.allow_origin.is_empty());
        assert_eq!(rows(&ui, cx), [Item::WebDashboard, Item::ApiOrigin]);
        show_section(&ui, Section::Tun, cx);
        show_section(&ui, Section::Basic, cx);
        assert_eq!(rows(&ui, cx), [Item::WebDashboard]);
    }

    #[gpui_kit::test]
    async fn a_removed_item_drops_its_draft_and_comes_back_with_the_preset(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        show_section(&ui, Section::Tun, cx);
        let item = Item::TunExclude as usize;
        for text in ["10.0.0.0/8", "10.0.0.0/99"] {
            click(&ui, ("add-override", Card::Tun as usize), cx);
            click(&ui, ("pick-override", item), cx);
            ui.press("escape", cx);
            assert_eq!(shown(&ui, Field::TunExclude, cx), "10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16");
            replace(&ui, Field::TunExclude, text, cx);
            click(&ui, ("remove-override", item), cx);
            assert!(overrides(&ui).tun.route_exclude_address.is_empty());
            assert!(!has(&ui, ("remove-override", item), cx));
        }
        ui.show(Shown::Overview, cx);
        assert!(overrides(&ui).tun.route_exclude_address.is_empty());
    }

    #[gpui_kit::test]
    async fn a_removed_default_stays_removed_and_can_be_turned_off_instead(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        let item = Item::WebDashboard as usize;
        click(&ui, ("override-switch", item), cx);
        assert_eq!(overrides(&ui).api.web_dashboard, Some(false));
        click(&ui, ("remove-override", item), cx);
        assert_eq!((overrides(&ui).api.web_dashboard, rows(&ui, cx)), (None, vec![]));
        click(&ui, ("add-override", Card::Api as usize), cx);
        click(&ui, ("pick-override", item), cx);
        assert_eq!(overrides(&ui).api.web_dashboard, Some(true));
    }

    #[gpui_kit::test]
    async fn a_running_core_locks_the_overrides_and_an_open_drawer(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        click(&ui, ("add-override", Card::Api as usize), cx);
        let before = ui.fixture.stored();
        ui.run_core(Snapshot::default(), cx);
        for item in [Item::ApiPrivateNetwork, Item::ApiOrigin] {
            click(&ui, ("pick-override", item as usize), cx);
        }
        ui.press("escape", cx);
        click(&ui, ("add-override", Card::Api as usize), cx);
        assert!(!cx.read(crate::view::drawer::is_open));
        click(&ui, ("remove-override", Item::WebDashboard as usize), cx);
        assert_eq!((ui.fixture.stored(), rows(&ui, cx)), (before, vec![Item::WebDashboard]));
    }

    async fn dns_tab_stops(mode: Option<DnsCacheMode>, locked: bool, cx: &mut TestAppContext) -> usize {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        show_section(&ui, Section::Dns, cx);
        ui.fixture.model.update(cx, |m, cx| m.set_overrides(|o| o.dns_cache.mode = mode, cx));
        cx.run_until_parked();
        if locked {
            ui.run_core(Snapshot::default(), cx);
        }
        let mut stops = Vec::new();
        loop {
            ui.act(cx, |window, cx| window.render_frame(cx));
            ui.press("tab", cx);
            let stop = ui.act(cx, |window, cx| window.focused(cx)).unwrap();
            if stops.contains(&stop) {
                return stops.len();
            }
            stops.push(stop);
        }
    }

    #[gpui_kit::test]
    async fn tab_skips_a_dropdown_a_running_core_locks(cx: &mut TestAppContext) {
        assert!(dns_tab_stops(Some(DnsCacheMode::Normal), false, cx).await > dns_tab_stops(None, false, cx).await);
        assert_eq!(dns_tab_stops(Some(DnsCacheMode::Normal), true, cx).await, dns_tab_stops(None, true, cx).await);
    }

    #[gpui_kit::test]
    async fn rows_follow_what_the_agent_sets_and_removes(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        edit_as_agent(&ui, serde_json::json!({ "overrides": { "api": { "web_dashboard": null, "allow_origin": ["*"], "allow_private_network": false } } }), cx);
        assert_eq!(rows(&ui, cx), [Item::ApiOrigin, Item::ApiPrivateNetwork]);
        assert_eq!(shown(&ui, Field::ApiOrigin, cx), "*");
        edit_as_agent(&ui, serde_json::json!({ "overrides": { "api": { "web_dashboard": true, "allow_origin": [], "allow_private_network": null } } }), cx);
        assert_eq!(rows(&ui, cx), [Item::WebDashboard]);
    }

    #[gpui_kit::test]
    async fn an_item_added_here_goes_when_the_agent_removes_it(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        show_section(&ui, Section::Tun, cx);
        let before = rows(&ui, cx);
        for (item, key) in [(Item::TunDnsMode, "dns_mode"), (Item::TunMtu, "mtu"), (Item::TunExclude, "route_exclude_address")] {
            click(&ui, ("add-override", Card::Tun as usize), cx);
            click(&ui, ("pick-override", item as usize), cx);
            ui.press("escape", cx);
            if item == Item::TunMtu {
                replace(&ui, Field::TunMtu, "1500", cx);
                ui.press("enter", cx);
                assert_eq!(overrides(&ui).tun.mtu, Some(1500));
            }
            assert!(rows(&ui, cx).contains(&item));
            let none = if item == Item::TunExclude { serde_json::json!([]) } else { serde_json::json!(null) };
            edit_as_agent(&ui, serde_json::json!({ "overrides": { "tun": { key: none } } }), cx);
            assert_eq!(rows(&ui, cx), before, "{item:?}");
        }
    }

    #[gpui_kit::test]
    async fn adding_an_item_twice_keeps_its_value(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Shown::Network, cx);
        let secret = |cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| ui.view.update(cx, |main, cx| main.network_inputs.add(Item::ClashSecret, &ui.fixture.model, window, cx)));
            overrides(&ui).clash_api.secret
        };
        let first = secret(cx);
        assert!(!first.is_empty());
        assert_eq!(secret(cx), first);
    }
}

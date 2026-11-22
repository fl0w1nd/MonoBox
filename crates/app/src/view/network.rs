//! The network page: what every start sets in the profile. The tun inbound (虚拟网卡), the local
//! proxy the system proxy points at, and the API. Locked while the core runs.

use app_state::profiles::{self, DnsMode, Family, Overrides, TunOverrides};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::MainView;
use super::picker::{self, Picker, PickerItem};
use super::widgets::{
    TactileSwitch, action_button, inbound_color, quiet_button, recessed_border, section_header, setting_card,
    setting_row, sky_color, text_input, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

const CONTROL_WIDTH: f32 = 256.;
/// The tooltip of a setting locked while the core runs.
const LOCKED: &str = "核心运行时无法修改";

pub fn network(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> AnyElement {
    v_flex()
        .gap_4()
        .child(tun(model, m, inputs, theme, cx))
        .child(local_proxy(model, m, inputs, theme, cx))
        .child(api(model, m, inputs, theme, cx))
        .into_any_element()
}

/// The text fields of the settings below. Saved as they are typed (they apply at the next
/// start); left invalid, they go back. The tun prefixes commit on Enter or blur instead, checked
/// whole.
pub struct Inputs {
    proxy_port: Entity<InputState>,
    api_port: Entity<InputState>,
    api_secret: Entity<InputState>,
    api_origin: Entity<InputState>,
    tun_ipv4: Entity<InputState>,
    tun_ipv6: Entity<InputState>,
    tun_exclude: Entity<InputState>,
}

impl Inputs {
    pub fn new(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let digits = |text: &str| text.len() <= 5 && text.chars().all(|c| c.is_ascii_digit());
        Self {
            proxy_port: field(model, window, cx, |m| m.preferred_proxy_port().to_string(), digits, |text, o| {
                port(text).map(|p| o.proxy_port = p).is_some()
            }, "例如：7890"),
            api_port: field(model, window, cx, |m| m.preferred_api_port().to_string(), digits, |text, o| {
                port(text).map(|p| o.api.port = p).is_some()
            }, "例如：9090"),
            api_secret: field(model, window, cx, |m| m.overrides().api.secret.clone(), |_| true, |text, o| {
                let secret = text.trim();
                !secret.is_empty() && {
                    o.api.secret = secret.to_owned();
                    true
                }
            }, ""),
            api_origin: field(
                model,
                window,
                cx,
                |m| m.overrides().api.allow_origin.join(", "),
                |_| true,
                |text, o| {
                    o.api.allow_origin = list(text);
                    true
                },
                "例如：https://example.com",
            ),
            tun_ipv4: tun_address(model, window, cx, Family::V4),
            tun_ipv6: tun_address(model, window, cx, Family::V6),
            tun_exclude: tun_exclude(model, window, cx),
        }
    }
}

fn port(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|&p| p != 0)
}

/// Comma separated, blanks dropped.
fn list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// A text field over one of the overrides: `read` shows it, `commit` sets it from the text and says
/// whether the text was valid. `example` shows while it is empty.
fn field(
    model: &Entity<Model>,
    window: &mut Window,
    cx: &mut Context<MainView>,
    read: fn(&Model) -> String,
    validate: fn(&str) -> bool,
    commit: fn(&str, &mut Overrides) -> bool,
    example: &'static str,
) -> Entity<InputState> {
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(example).default_value(value).validate(move |text, _| validate(text)));
    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| match event {
        InputEvent::Change => {
            let text = state.read(cx).value().to_string();
            this.model.update(cx, |m, cx| {
                m.set_overrides(
                    |o| {
                        let mut changed = o.clone();
                        if commit(&text, &mut changed) {
                            *o = changed;
                        }
                    },
                    cx,
                )
            });
        }
        InputEvent::Blur | InputEvent::PressEnter { .. } => revert(state, read, this, window, cx),
        InputEvent::Focus => {}
    })
    .detach();
    state
}

/// The tun inbound's prefix of `family`, committed on Enter or blur; left invalid, or blank with
/// no prefix of the other family, it goes back.
fn tun_address(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>, family: Family) -> Entity<InputState> {
    let read = move |m: &Model| m.overrides().tun.address_of(family).unwrap_or_default().to_owned();
    let example = match family {
        Family::V4 => "例如：172.19.0.1/30",
        Family::V6 => "例如：fdfe:dcba:9876::1/126",
    };
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(example).default_value(value));
    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| {
        if let InputEvent::Blur | InputEvent::PressEnter { .. } = event {
            let mut changed = this.model.read(cx).overrides().tun.clone();
            if !this.model.read(cx).is_starting_or_running() && changed.set_address_of(family, &state.read(cx).value()) {
                this.model.update(cx, |m, cx| m.set_overrides(|o| o.tun = changed, cx));
            }
            set_text(state, read(this.model.read(cx)), window, cx);
        }
    })
    .detach();
    state
}

/// The tun inbound's excluded prefixes, comma separated, committed on Enter or blur; a list with an
/// invalid prefix goes back.
fn tun_exclude(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Entity<InputState> {
    let read = |m: &Model| m.overrides().tun.route_exclude_address.join(", ");
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).placeholder("例如：192.168.0.0/16, 10.0.0.0/8").default_value(value));
    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| {
        if let InputEvent::Blur | InputEvent::PressEnter { .. } = event {
            let prefixes = list(&state.read(cx).value());
            if !this.model.read(cx).is_starting_or_running() && prefixes.iter().all(|p| profiles::is_prefix(p)) {
                this.model.update(cx, |m, cx| m.set_overrides(|o| o.tun.route_exclude_address = prefixes, cx));
            }
            set_text(state, read(this.model.read(cx)), window, cx);
        }
    })
    .detach();
    state
}

/// Shows the saved value again when the text is not it.
fn revert(state: &Entity<InputState>, read: fn(&Model) -> String, this: &MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let value = read(this.model.read(cx));
    set_text(state, value, window, cx);
}

fn set_text(state: &Entity<InputState>, value: String, window: &mut Window, cx: &mut Context<MainView>) {
    if state.read(cx).value() != value {
        state.update(cx, |s, cx| s.set_value(value, window, cx));
    }
}

/// `control` as it is; while the core runs, covered by a surface that takes the pointer but the
/// scroll wheel, and tells why it is disabled.
fn lockable(id: &'static str, control: impl IntoElement, m: &Model) -> AnyElement {
    if !m.is_starting_or_running() {
        return control.into_any_element();
    }
    div()
        .relative()
        .child(control)
        .child(div().id(id).absolute().inset_0().block_mouse_except_scroll().tooltip(|window, cx| Tooltip::new(LOCKED).build(window, cx)))
        .into_any_element()
}

/// A setting with what the running core uses, when that is not it.
fn setting(label: &'static str, control: impl IntoElement, running: Option<String>, theme: &Theme) -> gpui_kit::Div {
    let control = h_flex()
        .gap_3()
        .children(running.map(|r| div().text_xs().text_color(theme.muted_foreground).child(format!("运行中：{r}"))))
        .child(control);
    setting_row(label, control, theme)
}

fn on_off(on: bool) -> String {
    if on { "开".into() } else { "关".into() }
}

fn none_or_joined(list: &[String]) -> String {
    if list.is_empty() { "无".to_owned() } else { list.join(", ") }
}

fn copy_button(id: &'static str, text: String, cx: &App) -> Button {
    quiet_button(id, cx).accessibility_label("复制").xsmall().icon(Icon::new(AppIcon::Copy)).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

/// `127.0.0.1:port`, and the LAN address when it listens there too, each in a recessed slot with a copy button.
fn addresses(id: &'static str, scheme: &str, port: u16, lan_ip: Option<std::net::IpAddr>, theme: &Theme, cx: &App) -> impl IntoElement {
    let mut list = vec![format!("{scheme}127.0.0.1:{port}")];
    if let Some(ip) = lan_ip {
        list.push(format!("{scheme}{ip}:{port}"));
    }
    v_flex().items_end().gap_1p5().children(list.into_iter().enumerate().map(|(i, address)| {
        h_flex()
            .id((id, i))
            .w(px(CONTROL_WIDTH))
            .h(px(29.))
            .pl_2p5()
            .pr_1()
            .gap_1p5()
            .rounded(px(super::widgets::CONTROL_RADIUS))
            .bg(super::widgets::node_background(theme))
            .border_1()
            .border_color(recessed_border(theme))
            .child(div().flex_1().min_w_0().truncate().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground).child(address.clone()))
            .child(copy_button(if i == 0 { "copy-local" } else { "copy-lan" }, address, cx))
    }))
}

/// Values one per line, in the mono face.
fn facts(values: &[String], theme: &Theme) -> impl IntoElement {
    v_flex().items_end().gap_0p5().children(values.iter().map(|value| {
        div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground.opacity(0.88)).child(value.clone())
    }))
}

fn switch(id: &'static str, label: &'static str, on: bool, m: &Model, model: &Entity<Model>, set: fn(&mut Overrides, bool)) -> TactileSwitch {
    let model = model.clone();
    TactileSwitch::new(id).checked(on).accessibility_label(label).disabled(m.is_starting_or_running()).on_click(move |on: &bool, _, cx| {
        let on = *on;
        model.update(cx, |m, cx| m.set_overrides(|o| set(o, on), cx));
    })
}

fn tun_switch(id: &'static str, label: &'static str, on: bool, m: &Model, model: &Entity<Model>, set: fn(&mut TunOverrides, bool)) -> TactileSwitch {
    let model = model.clone();
    TactileSwitch::new(id).checked(on).accessibility_label(label).disabled(m.busy() || m.is_starting_or_running()).on_click(move |on: &bool, _, cx| {
        let on = *on;
        model.update(cx, |m, cx| m.set_overrides(|o| set(&mut o.tun, on), cx));
    })
}

const UNSET: &str = "不设置";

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
            model.update(cx, |m, cx| m.set_overrides(|o| o.tun.dns_mode = mode, cx));
        },
    )
    .title("DNS 模式")
    .disabled(m.is_starting_or_running())
    .width(px(CONTROL_WIDTH))
    .selected(Some(mode_label(current)))
    .items(std::iter::once(None).chain(DnsMode::ALL.map(Some)).map(|mode| PickerItem::new(mode_label(mode))))
}

/// What the GUI writes in the tun inbound. Turned on and off in the header while the core runs.
fn tun(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let saved = &m.overrides().tun;
    let running = m.running_tun();
    // The settings of the running tun inbound, when there is one.
    let applied = running.and(m.running_overrides()).and_then(|r| r.tun.as_ref());
    let prefix_input = |id, state, label| {
        lockable(id, div().w(px(CONTROL_WIDTH)).child(text_input(state, cx).disabled(m.is_starting_or_running()).aria_label(label).font_family(theme.mono_font_family.clone()).text_xs()), m)
    };
    let mut card = setting_card(theme)
        .id("tun")
        .role(Role::Group)
        .aria_label("虚拟网卡")
        .child(section_header(AppIcon::Plugs, inbound_color(), "虚拟网卡", None))
        .child(setting(
            "地址",
            v_flex().gap_1p5().child(prefix_input("tun-ipv4-lock", &inputs.tun_ipv4, "IPv4 地址")).child(prefix_input("tun-ipv6-lock", &inputs.tun_ipv6, "IPv6 地址")),
            running.filter(|t| t.address != saved.address).map(|t| none_or_joined(&t.address)),
            theme,
        ))
        // The runtime config always has it, whatever the profile says.
        .child(setting_row("自动路由", TactileSwitch::new("tun-auto-route").checked(true).disabled(true).accessibility_label("自动路由"), theme))
        .when(cfg!(windows), |card| {
            card.child(setting(
                "严格路由",
                lockable("tun-strict-route-lock", tun_switch("tun-strict-route", "严格路由", saved.strict_route, m, model, |t, on| t.strict_route = on), m),
                applied.filter(|r| r.strict_route != saved.strict_route).map(|r| on_off(r.strict_route)),
                theme,
            ))
        })
        .child(setting(
            "排除网段",
            prefix_input("tun-exclude-lock", &inputs.tun_exclude, "排除网段"),
            applied.filter(|r| r.route_exclude_address != saved.route_exclude_address).map(|r| none_or_joined(&r.route_exclude_address)),
            theme,
        ))
        .when(cfg!(not(windows)), |card| card.child(setting(
            "排除 APNs",
            lockable("tun-exclude-apns-lock", tun_switch("tun-exclude-apns", "排除 APNs", saved.exclude_apns, m, model, |t, on| t.exclude_apns = on), m),
            applied.filter(|r| r.exclude_apns != saved.exclude_apns).map(|r| on_off(r.exclude_apns)),
            theme,
        )))
        .child(setting(
            "DNS 模式",
            lockable("tun-dns-mode-lock", div().w(px(CONTROL_WIDTH)).child(dns_mode_picker(model, m)), m),
            // Unset, the core runs what the profile says: not a difference.
            running
                .and_then(|t| helper_api::dns_mode(t.dns_mode()))
                .filter(|&mode| saved.dns_mode.is_some_and(|saved| saved != mode))
                .map(|mode| mode.as_str().to_owned()),
            theme,
        ));
    // As the settings make it; unset, the DNS mode is the profile's.
    let dns_address = if saved.dns_mode == Some(DnsMode::Disabled) { Vec::new() } else { profiles::tun_dns_address(&saved.address) };
    card = card.child(setting(
        "DNS 地址",
        if dns_address.is_empty() { div().text_sm().child("无").into_any_element() } else { facts(&dns_address, theme).into_any_element() },
        running.filter(|t| t.dns_address != dns_address).map(|t| none_or_joined(&t.dns_address)),
        theme,
    ));
    card
}

fn local_proxy(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let o = m.overrides();
    let running = m.running_overrides();
    let port = m.proxy_port();
    let lan = running.map_or(o.allow_lan, |r| r.allow_lan);
    let lan_ip = if lan { m.lan_ip } else { None };
    setting_card(theme)
        .id("local-proxy")
        .role(Role::Group)
        .aria_label("系统代理")
        .child(section_header(AppIcon::Globe, sky_color(), "系统代理", None))
        .child(setting_row("地址", addresses("proxy-address", "", port, lan_ip, theme, cx), theme))
        .child(setting(
            "端口",
            lockable(
                "proxy-port-lock",
                div().w(px(CONTROL_WIDTH)).child(text_input(&inputs.proxy_port, cx).disabled(m.is_starting_or_running()).aria_label("系统代理端口").font_family(theme.mono_font_family.clone()).text_xs()),
                m,
            ),
            running.filter(|r| r.proxy_port as u16 != m.preferred_proxy_port()).map(|r| r.proxy_port.to_string()),
            theme,
        ))
        .child(setting(
            "允许局域网连接",
            lockable("proxy-lan-lock", switch("proxy-lan", "系统代理允许局域网连接", o.allow_lan, m, model, |o, on| o.allow_lan = on), m),
            running.filter(|r| r.allow_lan != o.allow_lan).map(|r| on_off(r.allow_lan)),
            theme,
        ))
}

fn api(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let o = m.overrides();
    let running = m.running_overrides();
    let port = running.map_or_else(|| m.preferred_api_port(), |r| r.api_port as u16);
    let lan = running.map_or(o.api.allow_lan, |r| r.api_allow_lan);
    let lan_ip = if lan { m.lan_ip } else { None };
    let regenerate = {
        let (model, secret) = (model.clone(), inputs.api_secret.clone());
        action_button("new-secret", cx)
            .icon(Icon::new(AppIcon::Refresh))
            .label("重新生成")
            .disabled(m.is_starting_or_running())
            .on_click(move |_, window, cx| {
                let new = profiles::new_secret();
                if model.update(cx, |m, cx| m.set_overrides(|o| o.api.secret = new.clone(), cx)) {
                    secret.update(cx, |s, cx| s.set_value(new, window, cx));
                }
            })
    };
    let secret = h_flex()
        .gap_1p5()
        .child(lockable(
            "api-secret-lock",
            div().w(px(CONTROL_WIDTH)).child(
                text_input(&inputs.api_secret, cx)
                    .disabled(m.is_starting_or_running())
                    .aria_label("密钥")
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .mask_toggle(),
            ),
            m,
        ))
        .child(
            action_button("copy-secret", cx)
                .accessibility_label("复制")
                .w(px(29.))
                .px_0()
                .icon(Icon::new(AppIcon::Copy))
                .tooltip("复制密钥")
                .on_click({
                    let text = o.api.secret.clone();
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    }
                }),
        )
        .child(lockable("new-secret-lock", regenerate, m));
    setting_card(theme)
        .id("api")
        .role(Role::Group)
        .aria_label("API")
        .child(section_header(AppIcon::Key, up_color(), "API", None))
        .child(setting_row("地址", addresses("api-address", "http://", port, lan_ip, theme, cx), theme))
        .child(setting(
            "端口",
            lockable(
                "api-port-lock",
                div().w(px(CONTROL_WIDTH)).child(text_input(&inputs.api_port, cx).disabled(m.is_starting_or_running()).aria_label("API 端口").font_family(theme.mono_font_family.clone()).text_xs()),
                m,
            ),
            running.filter(|r| r.api_port as u16 != m.preferred_api_port()).map(|r| r.api_port.to_string()),
            theme,
        ))
        .child(setting(
            "密钥",
            secret,
            running.filter(|r| r.api_secret != o.api.secret).map(|r| format!("…{}", tail(&r.api_secret))),
            theme,
        ))
        .child(setting(
            "允许局域网连接",
            lockable("api-lan-lock", switch("api-lan", "API 允许局域网连接", o.api.allow_lan, m, model, |o, on| o.api.allow_lan = on), m),
            running.filter(|r| r.api_allow_lan != o.api.allow_lan).map(|r| on_off(r.api_allow_lan)),
            theme,
        ))
        .child(setting(
            "允许的来源",
            lockable(
                "api-origin-lock",
                div().w(px(CONTROL_WIDTH)).child(text_input(&inputs.api_origin, cx).disabled(m.is_starting_or_running()).aria_label("允许的来源").font_family(theme.mono_font_family.clone()).text_xs()),
                m,
            ),
            running.filter(|r| r.api_allow_origin != o.api.allow_origin).map(|r| none_or_joined(&r.api_allow_origin)),
            theme,
        ))
        .child(setting(
            "允许私有网络访问",
            lockable(
                "api-private-network-lock",
                switch("api-private-network", "API 允许私有网络访问", o.api.allow_private_network, m, model, |o, on| o.api.allow_private_network = on),
                m,
            ),
            running.filter(|r| r.api_allow_private_network != o.api.allow_private_network).map(|r| on_off(r.api_allow_private_network)),
            theme,
        ))
}

/// The last four characters.
fn tail(secret: &str) -> &str {
    let start = secret.char_indices().rev().nth(3).map_or(0, |(i, _)| i);
    &secret[start..]
}

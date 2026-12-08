use app_state::profiles::{self, DnsMode, Family, Overrides};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::MainView;
use super::picker::{self, Picker, PickerItem};
use super::widgets::RaisedButton as _;
use super::widgets::{
    TactileSwitch, action_button, compact_button, copy, copy_button, copy_icon, inbound_color, recessed_border, section_header, setting_card,
    setting_row, sky_color, text_input, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

const CONTROL_WIDTH: f32 = 256.;
const LOCKED: &str = "核心运行时无法修改";

pub fn network(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> AnyElement {
    v_flex()
        .gap_4()
        .child(tun(model, m, inputs, theme, cx))
        .child(local_proxy(model, m, inputs, theme, cx))
        .child(api(model, m, inputs, theme, cx))
        .into_any_element()
}

type Read = fn(&Model) -> String;

pub struct Inputs {
    proxy_port: Entity<InputState>,
    api_port: Entity<InputState>,
    api_secret: Entity<InputState>,
    api_origin: Entity<InputState>,
    api_web_dashboard_url: Entity<InputState>,
    tun_ipv4: Entity<InputState>,
    tun_ipv6: Entity<InputState>,
    tun_exclude: Entity<InputState>,
    follows: Vec<(Entity<InputState>, Read)>,
}

impl Inputs {
    pub fn new(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let digits = |text: &str| text.len() <= 5 && text.chars().all(|c| c.is_ascii_digit());
        let mut follows = Vec::new();
        let mut follow = |(state, read): (Entity<InputState>, Read)| {
            follows.push((state.clone(), read));
            state
        };
        Self {
            proxy_port: follow(field(model, window, cx, |m| m.preferred_proxy_port().to_string(), digits, |text, o| {
                port(text).map(|p| o.proxy_port = p).is_some()
            }, "例如：7890")),
            api_port: follow(field(model, window, cx, |m| m.preferred_api_port().to_string(), digits, |text, o| {
                port(text).map(|p| o.api.port = p).is_some()
            }, "例如：9090")),
            api_secret: follow(field(model, window, cx, |m| m.overrides().api.secret.clone(), profiles::is_api_secret, |text, o| {
                let secret = text.trim();
                !secret.is_empty() && {
                    o.api.secret = secret.to_owned();
                    true
                }
            }, "")),
            api_origin: follow(field(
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
            )),
            api_web_dashboard_url: follow(field(
                model,
                window,
                cx,
                |m| m.overrides().api.web_dashboard_url.clone(),
                |_| true,
                |text, o| {
                    let url = text.trim();
                    if !profiles::is_web_dashboard_url(url) {
                        return false;
                    }
                    o.api.web_dashboard_url = url.to_owned();
                    true
                },
                "默认",
            )),
            tun_ipv4: follow(tun_address(model, window, cx, Family::V4)),
            tun_ipv6: follow(tun_address(model, window, cx, Family::V6)),
            tun_exclude: follow(tun_exclude(model, window, cx)),
            follows,
        }
    }

    pub fn follow(&self, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
        for (state, read) in &self.follows {
            if !state.read(cx).focus_handle(cx).is_focused(window) {
                set_text(state, read(model.read(cx)), window, cx);
            }
        }
    }
}

fn port(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|&p| p != 0)
}

fn list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn field(
    model: &Entity<Model>,
    window: &mut Window,
    cx: &mut Context<MainView>,
    read: Read,
    validate: fn(&str) -> bool,
    commit: fn(&str, &mut Overrides) -> bool,
    example: &'static str,
) -> (Entity<InputState>, Read) {
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(example).default_value(value).validate(move |text, _| validate(text)));
    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| match event {
        InputEvent::Change if locked(&this.model, cx) => revert(state, read, this, window, cx),
        InputEvent::Change => {
            let text = state.read(cx).value().to_string();
            save(
                &this.model,
                |o| {
                    let mut changed = o.clone();
                    if commit(&text, &mut changed) {
                        *o = changed;
                    }
                },
                cx,
            );
        }
        InputEvent::Blur | InputEvent::PressEnter { .. } => revert(state, read, this, window, cx),
        InputEvent::Focus => {}
    })
    .detach();
    (state, read)
}

fn tun_address_text(m: &Model, family: Family) -> String {
    profiles::tun_address(&m.overrides().tun, family).unwrap_or_default().to_owned()
}

fn tun_address(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>, family: Family) -> (Entity<InputState>, Read) {
    let read: Read = match family {
        Family::V4 => |m| tun_address_text(m, Family::V4),
        Family::V6 => |m| tun_address_text(m, Family::V6),
    };
    let example = match family {
        Family::V4 => "例如：172.19.0.1/30",
        Family::V6 => "例如：fdfe:dcba:9876::1/126",
    };
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(example).default_value(value));
    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| match event {
        InputEvent::Change if locked(&this.model, cx) => set_text(state, read(this.model.read(cx)), window, cx),
        InputEvent::Change => {
            let mut changed = this.model.read(cx).overrides().tun.clone();
            if profiles::set_tun_address(&mut changed, family, &state.read(cx).value()) {
                save(&this.model, |o| o.tun = changed, cx);
            }
        }
        InputEvent::Blur | InputEvent::PressEnter { .. } => set_text(state, read(this.model.read(cx)), window, cx),
        InputEvent::Focus => {}
    })
    .detach();
    (state, read)
}

fn tun_exclude(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> (Entity<InputState>, Read) {
    let read: Read = |m| m.overrides().tun.route_exclude_address.join(", ");
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).placeholder("例如：192.168.0.0/16, 10.0.0.0/8").default_value(value));
    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| match event {
        InputEvent::Change if locked(&this.model, cx) => revert(state, read, this, window, cx),
        InputEvent::Change => {
            let prefixes = list(&state.read(cx).value());
            if prefixes.iter().all(|p| profiles::is_prefix(p)) {
                save(&this.model, |o| o.tun.route_exclude_address = prefixes, cx);
            }
        }
        InputEvent::Blur | InputEvent::PressEnter { .. } => revert(state, read, this, window, cx),
        InputEvent::Focus => {}
    })
    .detach();
    (state, read)
}

fn locked(model: &Entity<Model>, cx: &App) -> bool {
    model.read(cx).is_starting_or_running()
}

fn save(model: &Entity<Model>, change: impl FnOnce(&mut Overrides), cx: &mut App) -> bool {
    !locked(model, cx) && model.update(cx, |m, cx| m.set_overrides(change, cx))
}

fn revert(state: &Entity<InputState>, read: Read, this: &MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let value = read(this.model.read(cx));
    set_text(state, value, window, cx);
}

fn set_text(state: &Entity<InputState>, value: String, window: &mut Window, cx: &mut Context<MainView>) {
    if state.read(cx).value() != value {
        state.update(cx, |s, cx| s.set_value(value, window, cx));
    }
}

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

fn setting(label: &'static str, control: impl IntoElement, theme: &Theme) -> gpui_kit::Div {
    setting_row(label, h_flex().gap_3().child(control), theme)
}

fn addresses(id: &'static str, scheme: &str, port: u16, lan_ips: &[app_state::paths::InterfaceAddress], theme: &Theme, cx: &App) -> impl IntoElement {
    let mut list = vec![format!("{scheme}127.0.0.1:{port}")];
    list.extend(lan_ips.iter().map(|address| format!("{scheme}{}:{port}", address.ip)));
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
            .child(copy_button(format!("{id}-copy-{i}"), address, cx).accessibility_label("复制"))
    }))
}

fn facts(values: &[String], theme: &Theme) -> impl IntoElement {
    v_flex().items_end().gap_0p5().children(values.iter().map(|value| {
        div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground.opacity(0.88)).child(value.clone())
    }))
}

fn switch(id: &'static str, label: &'static str, on: bool, m: &Model, model: &Entity<Model>, set: fn(&mut Overrides, bool)) -> TactileSwitch {
    let model = model.clone();
    TactileSwitch::new(id).checked(on).accessibility_label(label).disabled(m.is_starting_or_running()).on_click(move |on: &bool, _, cx| {
        let on = *on;
        save(&model, |o| set(o, on), cx);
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
            save(&model, |o| o.tun.dns_mode = mode, cx);
        },
    )
    .title("DNS 模式")
    .disabled(m.is_starting_or_running())
    .width(px(CONTROL_WIDTH))
    .selected(Some(mode_label(current)))
    .items(std::iter::once(None).chain(DnsMode::ALL.map(Some)).map(|mode| PickerItem::new(mode_label(mode))))
}

fn tun(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let saved = &m.overrides().tun;
    let running = m.running_tun();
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
            theme,
        ))
        // The runtime config always has it, whatever the profile says.
        .child(setting_row("自动路由", TactileSwitch::new("tun-auto-route").checked(true).disabled(true).accessibility_label("自动路由"), theme))
        .when(cfg!(windows), |card| {
            card.child(setting(
                "严格路由",
                lockable("tun-strict-route-lock", switch("tun-strict-route", "严格路由", saved.strict_route, m, model, |o, on| o.tun.strict_route = on), m),
                theme,
            ))
        })
        .child(setting(
            "排除网段",
            prefix_input("tun-exclude-lock", &inputs.tun_exclude, "排除网段"),
            theme,
        ))
        .when(cfg!(not(windows)), |card| card.child(setting(
            "排除 APNs",
            lockable("tun-exclude-apns-lock", switch("tun-exclude-apns", "排除 APNs", saved.exclude_apns, m, model, |o, on| o.tun.exclude_apns = on), m),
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

fn local_proxy(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let o = m.overrides();
    let port = m.proxy_port();
    let lan_ips = if o.allow_lan { m.lan_addresses() } else { Vec::new() };
    setting_card(theme)
        .id("local-proxy")
        .role(Role::Group)
        .aria_label("系统代理")
        .child(section_header(AppIcon::Globe, sky_color(), "系统代理", None))
        .child(setting_row("地址", addresses("proxy-address", "", port, &lan_ips, theme, cx), theme))
        .child(setting(
            "端口",
            lockable(
                "proxy-port-lock",
                div().w(px(CONTROL_WIDTH)).child(text_input(&inputs.proxy_port, cx).disabled(m.is_starting_or_running()).aria_label("系统代理端口").font_family(theme.mono_font_family.clone()).text_xs()),
                m,
            ),
            theme,
        ))
        .child(setting(
            "允许局域网连接",
            lockable("proxy-lan-lock", switch("proxy-lan", "系统代理允许局域网连接", o.allow_lan, m, model, |o, on| o.allow_lan = on), m),
            theme,
        ))
}

fn api(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let o = m.overrides();
    let endpoint = m.running_api();
    let port = endpoint.map_or_else(|| m.preferred_api_port(), |e| e.port as u16);
    let lan_ips = if o.api.allow_lan { m.lan_addresses() } else { Vec::new() };
    let web_dashboard = m.web_dashboard_url().map(|_| {
        let model = model.clone();
        compact_button("api-web-dashboard", cx)
            .icon(Icon::new(AppIcon::ExternalLink))
            .label("Web 面板")
            .on_click(move |_, _, cx| {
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
                .icon(copy_icon("copy-secret", cx))
                .tooltip("复制密钥")
                .on_click({
                    let text = endpoint.map_or_else(|| o.api.secret.clone(), |e| e.secret.clone());
                    move |_, _, cx| copy("copy-secret", text.clone(), cx)
                }),
        )
        .child(lockable("new-secret-lock", regenerate, m));
    setting_card(theme)
        .id("api")
        .role(Role::Group)
        .aria_label("API")
        .child(section_header(AppIcon::Key, up_color(), "API", web_dashboard))
        .child(setting_row("地址", addresses("api-address", "http://", port, &lan_ips, theme, cx), theme))
        .child(setting(
            "端口",
            lockable(
                "api-port-lock",
                div().w(px(CONTROL_WIDTH)).child(text_input(&inputs.api_port, cx).disabled(m.is_starting_or_running()).aria_label("API 端口").font_family(theme.mono_font_family.clone()).text_xs()),
                m,
            ),
            theme,
        ))
        .child(setting(
            "密钥",
            secret,
            theme,
        ))
        .child(setting(
            "允许局域网连接",
            lockable("api-lan-lock", switch("api-lan", "API 允许局域网连接", o.api.allow_lan, m, model, |o, on| o.api.allow_lan = on), m),
            theme,
        ))
        .child(setting(
            "允许的来源",
            lockable(
                "api-origin-lock",
                div().w(px(CONTROL_WIDTH)).child(text_input(&inputs.api_origin, cx).disabled(m.is_starting_or_running()).aria_label("允许的来源").font_family(theme.mono_font_family.clone()).text_xs()),
                m,
            ),
            theme,
        ))
        .child(setting(
            "允许私有网络访问",
            lockable(
                "api-private-network-lock",
                switch("api-private-network", "API 允许私有网络访问", o.api.allow_private_network, m, model, |o, on| o.api.allow_private_network = on),
                m,
            ),
            theme,
        ))
        .child(setting(
            "Web 面板",
            lockable("api-web-dashboard-lock", switch("api-web-dashboard-switch", "API Web 面板", o.api.web_dashboard, m, model, |o, on| o.api.web_dashboard = on), m),
            theme,
        ))
        .child(setting(
            "Web 面板下载地址",
            lockable(
                "api-web-dashboard-url-lock",
                div().w(px(CONTROL_WIDTH)).child(
                    text_input(&inputs.api_web_dashboard_url, cx)
                        .disabled(m.is_starting_or_running())
                        .aria_label("API Web 面板下载地址")
                        .font_family(theme.mono_font_family.clone())
                        .text_xs(),
                ),
                m,
            ),
            theme,
        ))
}

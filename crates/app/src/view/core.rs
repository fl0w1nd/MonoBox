//! The core page, after sing-box for Apple's (Settings → Core): the sing-box version, what every
//! start sets in the profile (the local proxy and the API), and the working directory.

use app_state::profiles::{self, Overrides};
use app_state::{format, installer};
use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::MainView;
use super::widgets::{
    ALERT_HEIGHT, AnyIcon, action_button, amber_color, centered_top, danger_button, inbound_color,
    quiet_button, section_header, setting_card, setting_row, sky_color, tag, text_input, up_color,
};
use crate::assets::AppIcon;
use crate::model::{Model, lan_ip};

const FIELD_WIDTH: f32 = 220.;
const SECRET_WIDTH: f32 = 280.;

pub fn core(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> AnyElement {
    v_flex()
        .gap_4()
        .child(info(m, theme))
        .child(local_proxy(model, m, inputs, theme, cx))
        .child(api(model, m, inputs, theme, cx))
        .child(work_dir(model, m, theme))
        .into_any_element()
}

/// The text fields of the settings below. Saved as they are typed (they apply at the next
/// start); left invalid, they go back.
pub struct Inputs {
    proxy_port: Entity<InputState>,
    api_port: Entity<InputState>,
    api_secret: Entity<InputState>,
    api_origin: Entity<InputState>,
}

impl Inputs {
    pub fn new(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let digits = |text: &str| text.len() <= 5 && text.chars().all(|c| c.is_ascii_digit());
        Self {
            proxy_port: field(model, window, cx, |m| m.preferred_proxy_port().to_string(), digits, |text, o| {
                port(text).map(|p| o.proxy_port = p).is_some()
            }),
            api_port: field(model, window, cx, |m| m.preferred_api_port().to_string(), digits, |text, o| {
                port(text).map(|p| o.api.port = p).is_some()
            }),
            api_secret: field(model, window, cx, |m| m.overrides().api.secret.clone(), |_| true, |text, o| {
                let secret = text.trim();
                !secret.is_empty() && {
                    o.api.secret = secret.to_owned();
                    true
                }
            }),
            api_origin: field(model, window, cx, |m| m.overrides().api.allow_origin.join(", "), |_| true, |text, o| {
                o.api.allow_origin = text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
                true
            }),
        }
    }
}

fn port(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|&p| p != 0)
}

/// A text field over one of the overrides: `read` shows it, `commit` sets it from the text and says
/// whether the text was valid.
fn field(
    model: &Entity<Model>,
    window: &mut Window,
    cx: &mut Context<MainView>,
    read: fn(&Model) -> String,
    validate: fn(&str) -> bool,
    commit: fn(&str, &mut Overrides) -> bool,
) -> Entity<InputState> {
    let value = read(model.read(cx));
    let state = cx.new(|cx| InputState::new(window, cx).default_value(value).validate(move |text, _| validate(text)));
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
        InputEvent::Blur | InputEvent::PressEnter { .. } => {
            let value = read(this.model.read(cx));
            if state.read(cx).value() != value {
                state.update(cx, |s, cx| s.set_value(value, window, cx));
            }
        }
        InputEvent::Focus => {}
    })
    .detach();
    state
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

fn copy_button(id: &'static str, text: String, model: &Entity<Model>, cx: &App) -> Button {
    let model = model.clone();
    quiet_button(id, cx).xsmall().icon(Icon::new(IconName::Copy)).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        model.update(cx, |m, cx| m.copied(&text, cx));
    })
}

/// `127.0.0.1:port`, and the LAN address when it listens there too, each in a recessed slot with a copy button.
fn addresses(id: &'static str, scheme: &str, port: u16, lan: bool, model: &Entity<Model>, theme: &Theme, cx: &App) -> impl IntoElement {
    let mut list = vec![format!("{scheme}127.0.0.1:{port}")];
    if let (true, Some(ip)) = (lan, lan_ip()) {
        list.push(format!("{scheme}{ip}:{port}"));
    }
    v_flex().items_end().gap_1p5().children(list.into_iter().enumerate().map(|(i, address)| {
        h_flex()
            .id((id, i))
            .h(px(28.))
            .pl_2p5()
            .pr_1()
            .gap_1p5()
            .rounded(px(7.))
            .border_1()
            .border_color(theme.border.opacity(0.65))
            .bg(theme.foreground.opacity(0.035))
            .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground).child(address.clone()))
            .child(copy_button(if i == 0 { "copy-local" } else { "copy-lan" }, address, model, cx))
    }))
}

fn switch(id: &'static str, label: &'static str, on: bool, model: &Entity<Model>, set: fn(&mut Overrides, bool)) -> Switch {
    let model = model.clone();
    Switch::new(id).checked(on).accessibility_label(label).on_click(move |on: &bool, _, cx| {
        let on = *on;
        model.update(cx, |m, cx| m.set_overrides(|o| set(o, on), cx));
    })
}

fn local_proxy(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let o = m.overrides();
    let running = m.running_overrides();
    let port = m.proxy_port();
    let lan = running.map_or(o.proxy_lan, |r| r.proxy_lan);
    setting_card(theme)
        .id("local-proxy")
        .role(Role::Group)
        .aria_label("系统代理")
        .child(section_header(AnyIcon::EthernetPort, inbound_color(), "系统代理", None))
        .child(setting_row("地址", addresses("proxy-address", "", port, lan, model, theme, cx), theme))
        .child(setting(
            "端口",
            div().w(px(FIELD_WIDTH)).child(text_input(&inputs.proxy_port, cx)),
            running.filter(|r| r.proxy_port as u16 != m.preferred_proxy_port()).map(|r| r.proxy_port.to_string()),
            theme,
        ))
        .child(setting(
            "允许局域网连接",
            switch("proxy-lan", "系统代理允许局域网连接", o.proxy_lan, model, |o, on| o.proxy_lan = on),
            running.filter(|r| r.proxy_lan != o.proxy_lan).map(|r| on_off(r.proxy_lan)),
            theme,
        ))
}

fn api(model: &Entity<Model>, m: &Model, inputs: &Inputs, theme: &Theme, cx: &App) -> impl IntoElement {
    let o = m.overrides();
    let running = m.running_overrides();
    let port = running.map_or_else(|| m.preferred_api_port(), |r| r.api_port as u16);
    let lan = running.map_or(o.api.lan, |r| r.api_lan);
    let regenerate = {
        let (model, secret) = (model.clone(), inputs.api_secret.clone());
        action_button("new-secret", cx)
            .icon(Icon::new(IconName::RefreshCw))
            .label("重新生成")
            .on_click(move |_, window, cx| {
                let new = profiles::new_secret();
                model.update(cx, |m, cx| m.set_overrides(|o| o.api.secret = new.clone(), cx));
                secret.update(cx, |s, cx| s.set_value(new.clone(), window, cx));
            })
    };
    let secret = h_flex()
        .gap_1p5()
        .child(
            div().w(px(SECRET_WIDTH)).child(
                text_input(&inputs.api_secret, cx)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .mask_toggle(),
            ),
        )
        .child(
            action_button("copy-secret", cx)
                .w(px(28.))
                .px_0()
                .icon(Icon::new(IconName::Copy))
                .tooltip("复制密钥")
                .on_click({
                    let model = model.clone();
                    let text = o.api.secret.clone();
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        model.update(cx, |m, cx| m.copied(&text, cx));
                    }
                }),
        )
        .child(regenerate);
    let origins = |list: &[String]| if list.is_empty() { "无".to_owned() } else { list.join(", ") };
    setting_card(theme)
        .id("api")
        .role(Role::Group)
        .aria_label("API")
        .child(section_header(AnyIcon::Globe, up_color(), "API", None))
        .child(setting_row("地址", addresses("api-address", "http://", port, lan, model, theme, cx), theme))
        .child(setting(
            "端口",
            div().w(px(FIELD_WIDTH)).child(text_input(&inputs.api_port, cx)),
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
            switch("api-lan", "API 允许局域网连接", o.api.lan, model, |o, on| o.api.lan = on),
            running.filter(|r| r.api_lan != o.api.lan).map(|r| on_off(r.api_lan)),
            theme,
        ))
        .child(setting(
            "允许的来源",
            div().w(px(FIELD_WIDTH)).child(text_input(&inputs.api_origin, cx)),
            running.filter(|r| r.api_allow_origin != o.api.allow_origin).map(|r| origins(&r.api_allow_origin)),
            theme,
        ))
        .child(setting(
            "允许私有网络访问",
            switch("api-private-network", "API 允许私有网络访问", o.api.allow_private_network, model, |o, on| {
                o.api.allow_private_network = on
            }),
            running.filter(|r| r.api_allow_private_network != o.api.allow_private_network).map(|r| on_off(r.api_allow_private_network)),
            theme,
        ))
}

/// The last four characters.
fn tail(secret: &str) -> &str {
    let start = secret.char_indices().rev().nth(3).map_or(0, |(i, _)| i);
    &secret[start..]
}

fn value(text: impl Into<gpui_kit::SharedString>, muted: bool, theme: &Theme) -> gpui_kit::Div {
    div()
        .text_sm()
        .font_family(theme.mono_font_family.clone())
        .when(muted, |el| el.text_color(theme.muted_foreground))
        .child(text.into())
}

fn info(m: &Model, theme: &Theme) -> impl IntoElement {
    let installed = m.core_version();
    // Before the helper is installed, the bundled core is what there is.
    let version = match (&installed, &m.bundled_core) {
        (Some(v), _) => value(v.clone(), false, theme),
        (None, Some(v)) if !m.connected() => value(format!("{v}（内置）"), false, theme),
        _ => value("—", true, theme),
    };
    let update = (m.connected() && m.outdated.core).then(|| match &m.bundled_core {
        Some(v) if installed.as_deref() != Some(v.as_str()) => tag(format!("可更新到 {v}"), sky_color()),
        _ => tag("可更新", sky_color()),
    });
    let size = match &m.work_dir {
        Some(Ok(dir)) => value(format::bytes(dir.size), false, theme),
        Some(Err(error)) => div().text_xs().text_color(theme.danger).child(error.clone()),
        None if m.connected() => value("…", true, theme),
        None => value("Helper 未连接", true, theme),
    };
    setting_card(theme)
        .id("core-info")
        .role(Role::Group)
        .aria_label("sing-box")
        .child(section_header(AppIcon::Core, sky_color(), "sing-box", None))
        .child(setting_row("版本", h_flex().gap_2().children(update).child(version), theme))
        .child(setting_row("数据大小", size, theme))
}

fn work_dir(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let known = m.work_dir.as_ref().and_then(|d| d.as_ref().ok());
    let path = known.map_or_else(|| installer::INSTALLED_CORE_DIR.to_owned(), |d| d.path.clone());
    let model_ = model.clone();
    let clean = danger_button("clean-work-dir")
        .icon(Icon::new(AnyIcon::Trash))
        .label("清空…")
        .disabled(known.is_none() || m.busy)
        .on_click(move |_, window, cx| confirm_clean(model_.clone(), window, cx));
    setting_card(theme)
        .id("core-work-dir")
        .role(Role::Group)
        .aria_label("工作目录")
        .child(section_header(AnyIcon::FolderOpen, amber_color(), "工作目录", None))
        .child(
            h_flex()
                .min_h(px(42.))
                .py_2()
                .gap_4()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(path),
                )
                .child(clean),
        )
}

/// Like the official client: a running core has to stop first, which the alert offers.
fn confirm_clean(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let running = model.read(cx).running();
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .title(if running { "核心正在运行" } else { "清空工作目录？" })
            .description("清空节点选择、规则集等缓存，不可撤销")
            .ok_text(if running { "停止并清空" } else { "清空" })
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.clean_work_dir(running, cx));
                true
            })
    });
}


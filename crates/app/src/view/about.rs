use app_state::updater::install::Method;
use app_state::updater::{Channel, GithubProxy, GithubToken, InvalidProxy, InvalidToken, github_repository_url};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, div, img, px,
};

use super::widgets::RaisedButton as _;
use super::widgets::{
    Segmented, TactileSwitch, action_button, card, copy, copy_icon, hairline, primary_button, quiet_button, section_header, setting_card, setting_row,
    text_input, tooltip,
};
use super::{MainView, update_dialog};
use crate::assets::{AppIcon, logo};
use crate::model::{Download, Model};

const LOGO_SIDE: f32 = 72.;
const CONTROL_WIDTH: f32 = 256.;
const CHANNELS: [(Channel, &str); 2] = [(Channel::Stable, "稳定版"), (Channel::Beta, "Beta")];

pub struct About {
    proxy: Entity<InputState>,
    token: Entity<InputState>,
    proxy_error: Option<&'static str>,
    token_error: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum Field {
    Proxy,
    Token,
}

impl About {
    pub fn new(model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let m = model.read(cx);
        let (proxy_text, token_text) = (saved(m, Field::Proxy), saved(m, Field::Token));
        let proxy = cx.new(|cx| InputState::new(window, cx).placeholder("例如：https://gh-proxy.com").default_value(proxy_text));
        let token = cx.new(|cx| InputState::new(window, cx).placeholder("可选").masked(true).default_value(token_text));
        for (state, field) in [(&proxy, Field::Proxy), (&token, Field::Token)] {
            cx.subscribe_in(state, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.about.error(field).take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => commit(this, field, false, window, cx),
                InputEvent::Focus => {}
            })
            .detach();
        }
        Self { proxy, token, proxy_error: None, token_error: None }
    }

    pub fn leave(this: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
        commit(this, Field::Proxy, true, window, cx);
        commit(this, Field::Token, true, window, cx);
    }

    fn input(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::Proxy => &self.proxy,
            Field::Token => &self.token,
        }
    }

    fn error(&mut self, field: Field) -> &mut Option<&'static str> {
        match field {
            Field::Proxy => &mut self.proxy_error,
            Field::Token => &mut self.token_error,
        }
    }
}

fn saved(m: &Model, field: Field) -> String {
    match field {
        Field::Proxy => m.settings.github_proxy.as_str().to_owned(),
        Field::Token => m.settings.github_token.expose().to_owned(),
    }
}

fn commit(this: &mut MainView, field: Field, leaving: bool, window: &mut Window, cx: &mut Context<MainView>) {
    let state = this.about.input(field).clone();
    let text = state.read(cx).value().to_string();
    let model = this.model.clone();
    let result = match field {
        Field::Proxy => GithubProxy::parse(&text).map(|proxy| model.update(cx, |m, cx| m.set_github_proxy(proxy, cx))).map_err(InvalidProxy::text),
        Field::Token => GithubToken::parse(&text).map(|token| model.update(cx, |m, cx| m.set_github_token(token, cx))).map_err(InvalidToken::text),
    };
    let error = result.err().filter(|_| !leaving);
    if error.is_none() {
        let value = saved(model.read(cx), field);
        if state.read(cx).value() != value {
            state.update(cx, |s, cx| s.set_value(value, window, cx));
        }
    }
    *this.about.error(field) = error;
    cx.notify();
}

pub fn about(model: &Entity<Model>, m: &Model, about: &About, theme: &Theme, cx: &App) -> AnyElement {
    v_flex().gap_4()
        .child(brand(m, theme, cx))
        .child(update(model, m, about, theme, cx))
        .child(third_party_licenses(theme))
        .into_any_element()
}

fn third_party_licenses(theme: &Theme) -> impl IntoElement {
    v_flex().id("third-party-licenses").gap_2().px_4().pt_3().pb_2().border_t_1().border_color(hairline(theme))
        .role(Role::Group).aria_label("第三方许可")
        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("第三方许可"))
        .child(
            h_flex().items_center().justify_between().gap_4()
                .child(
                    v_flex().items_start().gap_0p5()
                        .child(Link::new("twemoji-source").text_sm()
                            .href("https://github.com/jdecked/twemoji/tree/v17.0.3")
                            .child("Twemoji"))
                        .child(div().text_xs().text_color(theme.muted_foreground).child("国旗图稿 © Twitter, Inc. 及其他贡献者")),
                )
                .child(Link::new("twemoji-license").text_xs()
                    .href("https://github.com/jdecked/twemoji/blob/v17.0.3/LICENSE-GRAPHICS")
                    .child("CC BY 4.0")),
        )
}

fn platform() -> &'static str {
    match (cfg!(target_os = "macos"), cfg!(target_arch = "aarch64")) {
        (true, true) => "macOS arm64",
        (true, false) => "macOS x86_64",
        (false, true) => "Windows arm64",
        (false, false) => "Windows x86_64",
    }
}

fn brand(m: &Model, theme: &Theme, cx: &App) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let core = super::core::version_text(m);
    let versions = [("MonoBox", Some(env!("CARGO_PKG_VERSION"))), ("sing-box", core.as_deref()), ("平台", Some(platform()))]
        .into_iter()
        .filter_map(|(name, value)| Some(format!("{name} {}", value?)))
        .collect::<Vec<_>>()
        .join("\n");
    let fact = |id: &'static str, label: &'static str, value: Option<String>| {
        v_flex()
            .flex_auto()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(div().text_xs().text_color(muted).child(label))
            .child(
                div()
                    .id(id)
                    .max_w_full()
                    .truncate()
                    .text_sm()
                    .font_family(theme.mono_font_family.clone())
                    .when(value.is_none(), |el| el.text_color(muted))
                    .when_some(value.clone(), |el, value| el.tooltip(tooltip(value)))
                    .child(value.unwrap_or_else(|| "—".into())),
            )
    };
    let divider = || div().w(px(1.)).h(px(28.)).bg(hairline(theme));
    let github_url = SharedString::from(github_repository_url());
    card(theme)
        .id("about")
        .role(Role::Group)
        .aria_label("关于")
        .relative()
        .p_5()
        .gap_0()
        .child(
            v_flex()
                .items_center()
                .gap_1()
                .pt_4()
                .pb_5()
                .child(img(logo(theme.is_dark(), LOGO_SIDE)).size(px(LOGO_SIDE)).mb_2())
                .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("MonoBox"))
                .child(div().text_sm().text_color(muted).child("sing-box 桌面客户端")),
        )
        .child(
            h_flex()
                .pt_4()
                .border_t_1()
                .border_color(hairline(theme))
                .child(fact("about-app-version", "版本", Some(env!("CARGO_PKG_VERSION").into())))
                .child(divider())
                .child(fact("about-core-version", "核心", core.clone()))
                .child(divider())
                .child(fact("about-platform", "平台", Some(platform().into()))),
        )
        .child(
            h_flex()
                .absolute()
                .top_5()
                .right_5()
                .gap_1()
                .child(
                    quiet_button("about-copy-versions", cx)
                        .accessibility_label("复制版本信息")
                        .icon(copy_icon("about-copy-versions", cx))
                        .tooltip("复制版本信息")
                        .on_click(move |_, _, cx| copy("about-copy-versions", versions.clone(), cx)),
                )
                .child(
                    quiet_button("about-github", cx)
                        .accessibility_label("GitHub")
                        .icon(Icon::new(AppIcon::Github))
                        .tooltip(github_url.clone())
                        .on_click(move |_, _, cx| cx.open_url(github_url.as_str())),
                ),
        )
}

fn update(model: &Entity<Model>, m: &Model, about: &About, theme: &Theme, cx: &App) -> impl IntoElement {
    let update = &m.app_update;
    let model_ = model.clone();
    let check = action_button("check-update", cx)
        .icon(Icon::new(AppIcon::Refresh))
        .label("检查更新")
        .disabled_raised(!update.has_keys())
        .on_click(move |_, window, cx| update_dialog::open(model_.clone(), true, window, cx));
    let release = update.available.as_ref().map(|manifest| {
        let label = match &update.download {
            Download::Running { .. } => "下载中…".to_owned(),
            Download::Done(_) if update.file_missing() => format!("新版本 {}", manifest.version),
            Download::Done(_) if matches!(update.method, Method::Save(_)) => "显示文件".to_owned(),
            Download::Done(_) => format!("安装 {}", manifest.version),
            Download::Idle | Download::Failed(_) => format!("新版本 {}", manifest.version),
        };
        let model = model.clone();
        primary_button("show-update").label(label).on_click(move |_, window, cx| update_dialog::open(model.clone(), false, window, cx))
    });
    let disabled = (!update.has_keys()).then(|| div().text_xs().text_color(theme.muted_foreground).child("未启用更新"));
    let trailing = h_flex().gap_3().items_center().children(disabled).children(release).child(check).into_any_element();

    setting_card(theme)
        .id("update")
        .role(Role::Group)
        .aria_label("更新")
        .child(section_header(AppIcon::Refresh, "更新", Some(trailing), theme))
        .children(settings(model, m, about, theme, cx))
}

fn settings(model: &Entity<Model>, m: &Model, about: &About, theme: &Theme, cx: &App) -> Vec<AnyElement> {
    let s = &m.settings;
    let auto = {
        let model = model.clone();
        TactileSwitch::new("auto-check-updates").checked(s.auto_check_updates).accessibility_label("自动检查更新").on_click(move |on: &bool, _, cx| {
            let on = *on;
            model.update(cx, |m, cx| m.set_auto_check_updates(on, cx));
        })
    };
    let auto_download = {
        let model = model.clone();
        TactileSwitch::new("auto-download-updates")
            .checked(s.auto_download_updates)
            .disabled(!s.auto_check_updates)
            .accessibility_label("自动下载更新")
            .on_click(move |on: &bool, _, cx| {
                let on = *on;
                model.update(cx, |m, cx| m.set_auto_download_updates(on, cx));
            })
    };
    let channel = {
        let model = model.clone();
        let selected = CHANNELS.iter().position(|(c, _)| *c == s.update_channel).unwrap_or(0);
        Segmented::new("update-channel", CHANNELS.map(|(_, label)| label), selected, move |index, _, cx| {
            let channel = CHANNELS[*index].0;
            model.update(cx, |m, cx| m.set_update_channel(channel, cx));
        })
    };
    let field = |state: &Entity<InputState>, label: &'static str, error: Option<&'static str>, masked: bool| {
        let input = text_input(state, cx).aria_label(label).font_family(theme.mono_font_family.clone()).text_xs();
        v_flex()
            .w(px(CONTROL_WIDTH))
            .gap_1()
            .child(if masked { input.mask_toggle() } else { input })
            .children(error.map(|error| div().text_xs().text_color(theme.danger).child(error)))
    };
    let mut rows = vec![
        setting_row("自动检查更新", auto, theme).into_any_element(),
        setting_row("自动下载更新", auto_download, theme).into_any_element(),
        setting_row("更新通道", channel, theme).into_any_element(),
        setting_row("GitHub 加速代理", field(&about.proxy, "GitHub 加速代理", about.proxy_error, false), theme).into_any_element(),
        setting_row("GitHub Token", field(&about.token, "GitHub Token", about.token_error, true), theme).into_any_element(),
    ];
    if !s.github_proxy.is_empty() && !s.github_token.is_empty() {
        let model = model.clone();
        let send_token = TactileSwitch::new("send-token-to-github-proxy")
            .checked(s.send_token_to_github_proxy)
            .accessibility_label("向加速代理发送 Token")
            .on_click(move |on: &bool, _, cx| {
                let on = *on;
                model.update(cx, |m, cx| m.set_send_token_to_github_proxy(on, cx));
            });
        rows.push(setting_row("向加速代理发送 Token", send_token, theme).into_any_element());
    }
    rows
}

use app_state::{format, installer};
use app_state::helper::Connection;
use app_state::profiles::Profile;
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::widgets::{Pressable, Recessed, accent_ink, badge, big_button, card, copy_button, focus_ring};
use super::dashboard;
use super::preview::PreviewView;
use super::{MainView, profile_picker};
use crate::assets::AppIcon;
use crate::model::Model;

const PANEL_WIDTH: f32 = 340.;
const ROW_ICON: f32 = 30.;
const CONTROL_WIDTH: f32 = 240.;

pub fn overview(
    model: &Entity<Model>,
    m: &Model,
    ui: dashboard::Ui,
    preview: &Entity<PreviewView>,
    theme: &Theme,
    window: &Window,
    cx: &Context<MainView>,
) -> AnyElement {
    let running = m.connected() && m.launch_stage().is_none() && m.running_api().is_some();
    let controls = dashboard::controls(model, m, running, ui.width, ui.mode_focus, theme, cx);
    let page = v_flex().flex_1().min_h_0().gap(px(app_state::dashboard::GAP)).children(controls);
    if matches!(m.connection, Connection::Connecting) {
        return page.items_center().justify_center().child(Spinner::new().color(theme.muted_foreground).with_size(px(20.))).into_any_element();
    }
    if !m.connected() {
        return page.child(onboarding(model, m, theme)).into_any_element();
    }
    if let Some(stage) = m.launch_stage() {
        return page.child(div().flex_shrink_0().child(super::launch::panel(stage, model, m, theme, cx))).into_any_element();
    }
    if m.running_api().is_none() {
        return page.child(stopped(model, m, preview, theme, cx)).into_any_element();
    }
    page.child(dashboard::dashboard(model, m, ui, theme, window, cx)).into_any_element()
}

fn onboarding(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let unreachable = match &m.connection {
        Connection::Unreachable(error) => Some(error.clone()),
        _ => None,
    };
    let (icon, color, title) = match &m.connection {
        Connection::Unreachable(_) => (AppIcon::Warning, theme.warning, "MonoBox Helper 未连接"),
        Connection::Mismatch => (AppIcon::Warning, theme.warning, "MonoBox Helper 需要更新"),
        _ => (AppIcon::System, accent_ink(theme), "安装 MonoBox Helper"),
    };
    let label = if m.helper_action == Some(crate::model::HelperAction::Install) { "安装中…" } else { crate::model::InstallKind::of(&m.connection).label() };
    let can_install = m.helper_action.is_none() && m.bundled.is_some();
    let model = model.clone();
    let install = big_button(AppIcon::Import, label, can_install, theme)
        .id("install-helper")
        .test_support()
        .role(Role::Button)
        .aria_label(label)
        .when(can_install, |el| el.tab_index(0).focus_visible(|s| s.shadow(focus_ring(gpui_kit::white()))).active(|s| s.bg(theme.primary_active)))
        .when(can_install, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.install_helper(cx))));

    let panel = v_flex()
        .w(px(PANEL_WIDTH))
        .p_4()
        .gap_3()
        .rounded(px(super::widgets::TILE_RADIUS))
        .bg(super::widgets::node_background(theme))
        .child(install)
        .when(m.bundled.is_none(), |el| {
            el.child(div().text_xs().text_color(theme.danger).child(installer::NOT_SHIPPED))
        });

    card(theme)
        .id("onboarding")
        .role(Role::Group)
        .aria_label(title)
        .flex_1()
        .min_h(px(400.))
        .items_center()
        .justify_center()
        .py_12()
        .gap_5()
        .child(
            v_flex()
                .items_center()
                .gap_3()
                .child(badge(icon, color, 56., theme).rounded_full())
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title)),
        )
        .children(unreachable.map(|error| {
            div()
                .max_w(px(560.))
                .p_3()
                .rounded(px(super::widgets::TILE_RADIUS))
                .bg(super::widgets::node_background(theme))
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(muted)
                .child(error)
        }))
        .child(panel)
}

fn stopped(
    model: &Entity<Model>,
    m: &Model,
    preview: &Entity<PreviewView>,
    theme: &Theme,
    cx: &Context<MainView>,
) -> impl IntoElement {
        // GPUI can replay a cached view's paint output without advancing its fade.
    let preview = m.preview.is_some().then(|| preview.clone());
    v_flex().flex_1().min_h_0().gap_4()
        .child(div().flex_shrink_0().child(launch(model, m, theme, cx)))
        .children(preview)
}

fn launch(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let row = |icon: AppIcon, color: Hsla, title: &'static str, detail: SharedString, control: AnyElement| {
        h_flex()
            .min_h(px(62.))
            .px(px(18.))
            .py_3()
            .gap_3()
            .child(badge(icon, color, ROW_ICON, theme))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_xs().text_color(muted).truncate().child(detail)),
            )
            .child(div().flex_shrink_0().child(control))
    };

    let check = m.preview.as_ref().filter(|p| p.outline.is_ok()).and_then(|p| super::summary::check_capsule(p.check.as_ref(), theme));
    let profile = h_flex()
        .gap_3()
        .children(check)
        .child(div().w(px(CONTROL_WIDTH)).child(profile_picker("stopped-profile", model, m, px(CONTROL_WIDTH))))
        .into_any_element();
    let summary = m.selected_profile().map(summary).unwrap_or_default();

    let address = format!("127.0.0.1:{}", m.preferred_proxy_port());
    let detail: SharedString = if m.overrides().allow_lan {
        match m.lan_addresses().as_slice() {
            [] => "HTTP · SOCKS5 · 局域网".into(),
            [address] => format!("HTTP · SOCKS5 · 局域网 {}:{}", address.ip, m.preferred_proxy_port()).into(),
            addresses => format!("HTTP · SOCKS5 · 局域网 {} 个地址", addresses.len()).into(),
        }
    } else {
        "HTTP · SOCKS5".into()
    };
    let copy = {
        let address = address.clone();
        copy_button("copy-proxy-address", address.clone(), cx)
            .accessibility_label(SharedString::from(format!("复制系统代理地址 {address}")))
    };
    let port = h_flex()
        .w(px(CONTROL_WIDTH))
        .h(px(32.))
        .pl_3()
        .pr_2()
        .rounded(px(super::widgets::CONTROL_RADIUS))
        .recessed(theme)
        .text_size(px(12.5))
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.foreground.opacity(0.92))
        .child(div().flex_1().min_w_0().truncate().child(address))
        .child(copy)
        .into_any_element();
    let proxy = row(AppIcon::Globe, accent_ink(theme), "系统代理", detail, port)
        .id("local-proxy")
        .test_support()
        .role(Role::Button)
        .aria_label("系统代理设置")
        .pressable_row(theme)
        .cursor_pointer()
        .rounded_b(px(super::widgets::CARD_RADIUS))
        .hover(|s| s.bg(theme.list_hover))
        .on_click(cx.listener(|this, _, window, cx| this.show_network(super::network::Section::Basic, window, cx)));

    card(theme)
        .id("launch")
        .role(Role::Group)
        .aria_label("启动设置")
        .p_0()
        .gap_0()
        .overflow_hidden()
        .child(row(AppIcon::LocalProfile, accent_ink(theme), "当前配置", summary, profile))
        .child(div().mx(px(18.)).h(px(1.)).bg(super::widgets::hairline(theme)))
        .child(proxy)
}

fn summary(profile: &Profile) -> SharedString {
    let kind = format::profile_kind(profile);
    match profile.remote() {
        Some(remote) => format!("{kind} · {}", format::updated_ago(format::now_ms() - remote.last_updated)).into(),
        None => kind.into(),
    }
}

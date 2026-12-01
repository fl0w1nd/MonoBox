//! The overview page: the dashboard while a core process is up. Otherwise, what a switch starts
//! it with: the profile and the local proxy's port, then what the profile holds.

use app_state::{format, installer};
use app_state::helper::Connection;
use app_state::profiles::Profile;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::component::{Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::widgets::{Pressable, badge, big_button, card, inbound_color, quiet_button, recessed_border, sky_color};
use super::dashboard;
use super::preview::PreviewView;
use super::{MainView, Page, profile_picker};
use crate::assets::AppIcon;
use crate::model::Model;

/// The onboarding panel of what the helper does and Install.
const PANEL_WIDTH: f32 = 340.;
/// The icons of the stopped state's rows.
const ROW_ICON: f32 = 30.;
/// The controls at the end of those rows.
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
    let page = v_flex().flex_1().min_h_0().gap_4();
    if !m.connected() {
        return page.child(onboarding(model, m, theme)).into_any_element();
    }
    if m.running_api().is_none() {
        return page.child(stopped(model, m, preview, theme, cx)).into_any_element();
    }
    dashboard::dashboard(model, m, ui, theme, window, cx)
}

/// GPUI-Box Helper is not installed (first run, or after uninstalling), does not answer, or is not
/// the bundled build: what it is for, and the one button that installs it.
fn onboarding(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let unreachable = match &m.connection {
        Connection::Unreachable(error) => Some(error.clone()),
        _ => None,
    };
    let (icon, color, title) = match &m.connection {
        Connection::Connecting => (AppIcon::System, sky_color(), "GPUI-Box Helper 连接中…"),
        Connection::Unreachable(_) => (AppIcon::Warning, theme.warning, "GPUI-Box Helper 未连接"),
        Connection::ExecutableHashMismatch { .. } => (AppIcon::Warning, theme.warning, "GPUI-Box Helper 需要更新"),
        _ => (AppIcon::System, sky_color(), "安装 GPUI-Box Helper"),
    };
    let label = if m.helper_action == Some(crate::model::HelperAction::Install) { "安装中…" } else { crate::model::InstallKind::of(&m.connection).label() };
    let can_install = m.helper_action.is_none() && m.bundled.is_some() && !matches!(m.connection, Connection::Connecting);
    let model = model.clone();
    let install = big_button(AppIcon::Import, label, can_install, theme)
        .id("install-helper")
        .role(Role::Button)
        .aria_label(label)
        .when(can_install, |el| el.pressable(theme).active(|s| s.bg(theme.primary_active)))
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
                .child(badge(icon, color, 56.).rounded_full())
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

/// No core process is up: what a switch starts it with. The switches are in the page header, as
/// on every other page; a failure is the banner over every page.
fn stopped(
    model: &Entity<Model>,
    m: &Model,
    preview: &Entity<PreviewView>,
    theme: &Theme,
    cx: &Context<MainView>,
) -> impl IntoElement {
    // Not a cached view: the page fades in, and a cached view would replay its first, faded frame.
    let preview = m.preview.is_some().then(|| preview.clone());
    v_flex().flex_1().min_h_0().gap_4()
        .child(div().flex_shrink_0().child(launch(model, m, theme, cx)))
        .children(preview)
}

/// What a switch starts the core with, as rows of a settings group: the profile, and the address of the local
/// proxy the system proxy points at (a click on the icon copies it; the row leads to its settings
/// on the core page).
fn launch(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let row = |icon: AppIcon, color: Hsla, title: &'static str, detail: SharedString, control: AnyElement| {
        h_flex()
            .min_h(px(62.))
            .px(px(18.))
            .py_3()
            .gap_3()
            .child(badge(icon, color, ROW_ICON))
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
        // Each one is on the network page.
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
        quiet_button("copy-proxy-address", cx)
            .accessibility_label(SharedString::from(format!("复制系统代理地址 {address}")))
            .xsmall()
            .icon(Icon::new(AppIcon::Copy))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(address.clone()));
            })
    };
    // Same width and height as the profile trigger above it, recessed to read as a value slot.
    let port = h_flex()
        .w(px(CONTROL_WIDTH))
        .h(px(32.))
        .pl_3()
        .pr_2()
        .rounded(px(super::widgets::CONTROL_RADIUS))
        .bg(super::widgets::node_background(theme))
        .border_1()
        .border_color(recessed_border(theme))
        .text_size(px(12.5))
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.foreground.opacity(0.92))
        .child(div().flex_1().min_w_0().truncate().child(address))
        .child(copy)
        .into_any_element();
    let proxy = row(AppIcon::Globe, inbound_color(), "系统代理", detail, port)
        .id("local-proxy")
        .role(Role::Button)
        .aria_label("系统代理设置")
        .pressable_row(theme)
        .cursor_pointer()
        .rounded_b(px(super::widgets::CARD_RADIUS))
        .hover(|s| s.bg(theme.list_hover))
        .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Network, window, cx)));

    card(theme)
        .id("launch")
        .role(Role::Group)
        .aria_label("启动设置")
        .p_0()
        .gap_0()
        .overflow_hidden()
        .child(row(AppIcon::LocalProfile, sky_color(), "当前配置", summary, profile))
        .child(div().mx(px(18.)).h(px(1.)).bg(super::widgets::hairline(theme)))
        .child(proxy)
}

/// Where a profile comes from and, for a remote one, how fresh.
fn summary(profile: &Profile) -> SharedString {
    let kind = format::profile_kind(profile);
    match profile.remote() {
        Some(remote) => format!("{kind} · {}", format::updated_ago(format::now_ms() - remote.last_updated)).into(),
        None => kind.into(),
    }
}

//! The core page, after sing-box for Apple's (Settings → Core): the sing-box version and the
//! working directory.

use app_state::{format, installer};
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{Disableable, Icon, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div,
    px,
};

use super::widgets::{ALERT_HEIGHT, amber_color, centered_top, danger_button, section_header, setting_card, setting_row, sky_color, tag};
use crate::assets::AppIcon;
use crate::model::Model;

pub fn core(model: &Entity<Model>, m: &Model, theme: &Theme) -> AnyElement {
    v_flex()
        .gap_4()
        .child(info(m, theme))
        .child(work_dir(model, m, theme))
        .into_any_element()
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
    // Without a helper connection, show the bundled core's version.
    let version = match (&installed, &m.bundled_core_version) {
        (Some(v), _) => value(v.clone(), false, theme),
        (None, Some(v)) if !m.connected() => value(format!("{v}（内置）"), false, theme),
        _ => value("—", true, theme),
    };
    let update = (m.connected() && m.core_outdated).then(|| match &m.bundled_core_version {
        Some(v) if installed.as_deref() != Some(v.as_str()) => tag(format!("可更新到 {v}"), sky_color(), theme),
        _ => tag("可更新", sky_color(), theme),
    });
    let size = match &m.work_dir {
        Some(Ok(dir)) => value(format::bytes(dir.size_bytes), false, theme),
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
    let path = known.map_or_else(|| installer::installed_core_dir().display().to_string(), |d| d.path.clone());
    let model_ = model.clone();
    let clean = danger_button("clean-work-dir")
        .icon(Icon::new(AppIcon::Delete))
        .label("清空…")
        .disabled(known.is_none() || m.busy())
        .on_click(move |_, window, cx| confirm_clean(model_.clone(), window, cx));
    setting_card(theme)
        .id("core-work-dir")
        .role(Role::Group)
        .aria_label("工作目录")
        .child(section_header(AppIcon::ChooseFile, amber_color(), "工作目录", None))
        .child(
            h_flex()
                .min_h(px(42.))
                .py_2()
                .gap_4()
                .border_t_1()
                .border_color(super::widgets::hairline(theme))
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

/// A running core has to stop first, which the alert offers.
fn confirm_clean(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let running = model.read(cx).is_starting_or_running();
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title(if running { "核心正在运行" } else { "清空工作目录？" })
            .description("清空工作目录内的节点选择、规则集缓存、Tailscale 登录状态与收到的文件，不可撤销")
            .ok_text(if running { "停止并清空" } else { "清空" })
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.clear_working_directory_contents(running, cx));
                true
            })
    });
}


use app_state::{format, installer};
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{Disableable, Icon, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div,
    px,
};

use super::widgets::{ALERT_HEIGHT, middle_text, centered_top, copy_button, danger_button, section_header, setting_card, setting_row, tooltip};
use crate::assets::AppIcon;
use crate::model::Model;

pub fn core(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> AnyElement {
    v_flex()
        .gap_4()
        .child(info(m, theme))
        .child(work_dir(model, m, theme, cx))
        .into_any_element()
}

fn value(text: impl Into<gpui_kit::SharedString>, muted: bool, theme: &Theme) -> gpui_kit::Div {
    div()
        .text_sm()
        .font_family(theme.mono_font_family.clone())
        .when(muted, |el| el.text_color(theme.muted_foreground))
        .child(text.into())
}

pub fn version_text(m: &Model) -> Option<String> {
    match (m.core_version(), &m.bundled_core_version) {
        (Some(v), _) => Some(v),
        (None, Some(v)) if !m.connected() => Some(format!("{v}（内置）")),
        _ => None,
    }
}

fn info(m: &Model, theme: &Theme) -> impl IntoElement {
    let version = match version_text(m) {
        Some(v) => value(v, false, theme),
        None => value("—", true, theme),
    };
    let size = match &m.work_dir {
        Some(Ok(dir)) => value(format::bytes(dir.size_bytes), false, theme),
        Some(Err(error)) => div().text_xs().text_color(theme.danger).child(error.text()),
        None if m.connected() => value("…", true, theme),
        None => value("Helper 未连接", true, theme),
    };
    setting_card(theme)
        .id("core-info")
        .role(Role::Group)
        .aria_label("sing-box")
        .child(section_header(AppIcon::Core, "sing-box", None, theme))
        .child(setting_row("版本", version, theme))
        .child(setting_row("数据大小", size, theme))
}

fn work_dir(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> impl IntoElement {
    let known = m.work_dir.as_ref().and_then(|d| d.as_ref().ok());
    let path = known.map_or_else(|| installer::installed_core_dir().display().to_string(), |d| d.path.clone());
    let copy = copy_button("copy-work-dir", path.clone(), cx).accessibility_label("复制工作目录路径").tooltip("复制路径");
    let model_ = model.clone();
    let clean = danger_button("clean-work-dir", cx)
        .icon(Icon::new(AppIcon::Delete))
        .label("清空…")
        .disabled(known.is_none())
        .on_click(move |_, window, cx| confirm_clean(model_.clone(), window, cx));
    setting_card(theme)
        .id("core-work-dir")
        .role(Role::Group)
        .aria_label("工作目录")
        .child(section_header(AppIcon::ChooseFile, "工作目录", None, theme))
        .child(
            h_flex()
                .min_h(px(42.))
                .py_2()
                .gap_4()
                .border_t_1()
                .border_color(super::widgets::hairline(theme))
                .child(
                    div()
                        .id("core-work-dir-path")
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .tooltip(tooltip(path.clone()))
                        .child(middle_text(path)),
                )
                .child(copy)
                .child(clean),
        )
}

fn confirm_clean(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title("清空工作目录？")
            .description("关闭系统代理与虚拟网卡，停止核心，清空工作目录内的节点选择、规则集缓存、DNS 查询日志、Tailscale 登录状态与收到的文件，不能撤销")
            .ok_text("关闭并清空")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.clear_working_directory_contents(cx));
                true
            })
    });
}


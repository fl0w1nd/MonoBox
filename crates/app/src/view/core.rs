//! The core page, after sing-box for Apple's (Settings → Core): the sing-box version, its
//! working directory, and whether to warn about deprecated features after starting. Later also
//! where another core is picked.

use app_state::{format, installer};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div};

use super::widgets::{ALERT_HEIGHT, card, card_title, centered_top, setting_row, sky_color, tag};
use crate::model::Model;

pub fn core(model: &Entity<Model>, m: &Model, theme: &Theme) -> AnyElement {
    v_flex()
        .gap_4()
        .child(info(m, theme))
        .child(warnings(model, m, theme))
        .child(work_dir(model, m, theme))
        .into_any_element()
}

fn value(text: impl Into<gpui_kit::SharedString>, muted: bool, theme: &Theme) -> gpui_kit::Div {
    div()
        .text_sm()
        .font_family("Menlo")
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
        None => value("需要 Helper", true, theme),
    };
    card(theme)
        .id("core-info")
        .role(Role::Group)
        .aria_label("sing-box")
        .gap_0()
        .py_1()
        .child(setting_row("版本", h_flex().gap_2().children(update).child(version), theme).border_t_0())
        .child(setting_row("数据大小", size, theme))
        .when(m.connected() && m.outdated.core, |el| {
            el.child(div().pb_2().text_xs().text_color(theme.muted_foreground).child("内核随 Helper 一起更新，在「系统」页"))
        })
}

fn warnings(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let model = model.clone();
    let disabled = m.settings.disable_deprecated_warnings;
    card(theme).id("core-warnings").role(Role::Group).aria_label("警告").gap_2().child(card_title("警告", theme)).child(
        h_flex()
            .gap_4()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().child("关闭弃用警告"))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("启动后不再提示配置里用到的已弃用功能")),
            )
            .child(
                Switch::new("disable-deprecated-warnings")
                    .checked(disabled)
                    .accessibility_label("关闭弃用警告")
                    .on_click(move |on, _, cx| model.update(cx, |m, cx| m.set_disable_deprecated_warnings(*on, cx))),
            ),
    )
}

fn work_dir(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let known = m.work_dir.as_ref().and_then(|d| d.as_ref().ok());
    let path = known.map_or_else(|| installer::INSTALLED_CORE_DIR.to_owned(), |d| d.path.clone());
    let model_ = model.clone();
    let clean = Button::new("clean-work-dir")
        .small()
        .danger()
        .label("清空…")
        .disabled(known.is_none() || m.busy)
        .on_click(move |_, window, cx| confirm_clean(model_.clone(), window, cx));
    card(theme)
        .id("core-work-dir")
        .role(Role::Group)
        .aria_label("工作目录")
        .gap_2()
        .child(card_title("工作目录", theme))
        .child(
            h_flex()
                .gap_4()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_xs().font_family("Menlo").text_color(theme.muted_foreground).truncate().child(path))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("缓存文件（节点选择、规则集等）放在这里，只有 Helper 能读写"),
                        ),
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
            .description(if running {
                "要先停止核心才能清空工作目录。缓存的节点选择、规则集等会被删除。"
            } else {
                "缓存的节点选择、规则集等会被删除，不能撤销。"
            })
            .ok_text(if running { "停止并清空" } else { "清空" })
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.clean_work_dir(running, cx));
                true
            })
    });
}


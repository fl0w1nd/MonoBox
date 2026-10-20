//! The system page: GPUI-Box Helper and the sing-box it installs (state, versions, update,
//! reinstall, uninstall), and where the logs are.

use std::path::PathBuf;

use app_state::helper::Connection;
use app_state::installer;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled,
    div, px,
};

use super::widgets::{AnyIcon, badge, card, card_title, halo_dot, sky_color, tag};
use crate::model::Model;

pub fn system(model: &Entity<Model>, m: &Model, theme: &Theme) -> AnyElement {
    v_flex().gap_4().child(helper(model, m, theme)).child(logs(model, theme)).into_any_element()
}

/// A label on the left, its value on the right, over a hairline.
fn row(label: &'static str, value: impl IntoElement, theme: &Theme) -> gpui_kit::Div {
    h_flex()
        .min_h(px(40.))
        .py_2()
        .gap_4()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
        .child(div().flex_1().text_sm().child(label))
        .child(value)
}

fn helper(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let (state, color): (&str, Hsla) = match &m.connection {
        Connection::Connecting => ("连接中…", theme.muted_foreground),
        Connection::NotInstalled => ("未安装", theme.muted_foreground),
        Connection::Unreachable(_) => ("连不上", theme.danger),
        Connection::Connected { .. } => ("运行中", theme.success),
    };
    let (version, core_version) = match &m.connection {
        Connection::Connected { version, status } => (Some(version.clone()), Some(status.core_version.clone()).filter(|v| !v.is_empty())),
        _ => (None, None),
    };
    let installed = version.is_some();
    let outdated = if installed { m.outdated } else { Default::default() };

    let value = |text: Option<String>, update: Option<String>| {
        h_flex()
            .gap_2()
            .children(update.map(|u| tag(u, sky_color())))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .when(text.is_none(), |el| el.text_color(muted))
                    .child(text.unwrap_or_else(|| "—".into())),
            )
    };
    let core_update = outdated.core.then(|| match &m.bundled_core {
        Some(v) if core_version.as_deref() != Some(v.as_str()) => format!("可更新到 {v}"),
        _ => "可更新".into(),
    });
    // Before the first install the version that will be installed is what there is to show.
    let core_text = core_version.clone().or_else(|| m.bundled_core.clone().filter(|_| !installed).map(|v| format!("{v}（内置）")));

    let header = h_flex()
        .gap_3()
        .pb_3()
        .child(badge(AnyIcon::ShieldCheck, sky_color(), 36.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("GPUI-Box Helper"))
                .child(div().text_xs().text_color(muted).child("以管理员权限在后台运行，管理内核和系统代理")),
        )
        .child(
            h_flex()
                .id("helper-state")
                .role(Role::Status)
                .aria_label(SharedString::from(format!("Helper {state}")))
                .gap_1p5()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(halo_dot(color))
                .child(state),
        );

    let busy = m.installing || m.bundled.is_none();
    let model_ = model.clone();
    let install = Button::new("helper-install")
        .small()
        .when(!installed || outdated.any(), |b| b.primary())
        .when(installed && !outdated.any(), |b| b.outline())
        .label(match (installed, outdated.any()) {
            (false, _) => "安装",
            (true, true) => "更新",
            (true, false) => "重新安装",
        })
        .loading(m.installing)
        .disabled(busy)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.install_helper(cx)));
    let model_ = model.clone();
    let uninstall = Button::new("helper-uninstall")
        .small()
        .ghost()
        .label("卸载…")
        .disabled(busy)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.uninstall_helper(cx)));
    let actions = h_flex()
        .pt_3()
        .gap_2()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(muted)
                .child(if installed { "卸载会停止内核并还原系统代理" } else { "安装时会请求一次管理员密码" }),
        )
        // Uninstalling also clears a stuck or half-installed helper.
        .when(!matches!(m.connection, Connection::NotInstalled), |el| el.child(uninstall))
        .child(install);

    card(theme)
        .id("helper")
        .role(Role::Group)
        .aria_label("GPUI-Box Helper")
        .gap_0()
        .child(header)
        .child(row("Helper 版本", value(version, outdated.helper.then(|| "可更新".into())), theme))
        .child(row("sing-box 内核", value(core_text, core_update), theme))
        .child(row(
            "安装位置",
            div().text_xs().font_family("Menlo").text_color(muted).child(installer::INSTALLED_BIN),
            theme,
        ))
        .when(m.bundled.is_none(), |el| {
            el.child(
                div()
                    .pb_3()
                    .text_xs()
                    .text_color(theme.danger)
                    .child("要从 gpui-box.app 运行才能安装或卸载（scripts/macos/bundle.sh）"),
            )
        })
        .child(actions)
}

fn logs(model: &Entity<Model>, theme: &Theme) -> impl IntoElement {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let entries = [
        ("app-logs", "应用", "~/Library/Logs/gpui-box", home.join("Library/Logs/gpui-box")),
        ("helper-logs", "Helper 与内核", installer::INSTALLED_LOGS, PathBuf::from(installer::INSTALLED_LOGS)),
    ];
    card(theme).id("logs").role(Role::Group).aria_label("日志").gap_0().child(div().pb_3().child(card_title("日志", theme))).children(
        entries.into_iter().map(|(id, label, shown, dir)| {
            let model = model.clone();
            row(
                label,
                h_flex()
                    .gap_3()
                    .child(div().text_xs().font_family("Menlo").text_color(theme.muted_foreground).child(shown))
                    .child(
                        Button::new(id)
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::FolderOpen))
                            .label("显示")
                            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.reveal(dir.clone(), cx))),
                    ),
                theme,
            )
        }),
    )
}

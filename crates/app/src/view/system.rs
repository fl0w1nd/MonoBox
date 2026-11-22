//! The system page: GPUI-Box Helper (state, version, update, reinstall, restart, uninstall; it installs
//! sing-box too, whose version the core page shows), what quitting does with the core running,
//! the menu bar item or tray (the rate beside the macOS menu bar icon, the group rows' selected
//! node), on Windows the Taildrop verb in Explorer's menu, where the logs are, and the GUI's panic
//! in its last run.


use app_state::helper::Connection;
use app_state::events::LogSource;
use app_state::{format, installer};
use app_state::profiles::{MenuBarRate, QuitAction};
use gpui_kit::component::{Disableable, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled,
    div, px,
};

use super::details::{self, Details, log_dir};
use super::widgets::RaisedButton as _;
use super::widgets::{
    Segmented, TactileSwitch, action_button, amber_color, danger_button, down_color, halo_dot, primary_button, section_header,
    setting_card, setting_row, sky_color, teal_color,
};
use crate::assets::AppIcon;
use crate::model::{HelperAction, Model};

pub fn system(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> AnyElement {
    let page = v_flex().gap_4().child(helper(model, m, theme, cx)).child(quit(model, m, theme)).child(menu_bar(model, m, theme));
    #[cfg(windows)]
    let page = page.child(context_menu(model, m, theme));
    page.child(logs(model, m, theme, cx)).into_any_element()
}

const QUIT_ACTIONS: [(QuitAction, &str); 3] =
    [(QuitAction::Ask, "询问"), (QuitAction::Stop, "立即停止"), (QuitAction::Keep, "在后台保持运行")];

fn quit(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let selected = QUIT_ACTIONS.iter().position(|(action, _)| *action == m.settings.quit).unwrap_or(0);
    let model = model.clone();
    let control = Segmented::new("quit-action", QUIT_ACTIONS.map(|(_, label)| label), selected, move |index, _, cx| {
        let action = QUIT_ACTIONS[*index].0;
        model.update(cx, |m, cx| m.set_quit_action(action, cx));
    });
    setting_card(theme)
        .id("quit")
        .role(Role::Group)
        .aria_label("退出")
        .child(section_header(AppIcon::Power, amber_color(), "退出", None))
        .child(setting_row("核心运行时", control, theme))
}

/// What Explorer's menu offers for files.
#[cfg(windows)]
fn context_menu(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let model = model.clone();
    let taildrop = TactileSwitch::new("taildrop-menu")
        .checked(m.settings.taildrop_menu)
        .accessibility_label(app_state::taildrop_menu::VERB)
        .on_click(move |on: &bool, _, cx| {
            let on = *on;
            model.update(cx, |m, cx| m.set_taildrop_menu(on, cx));
        });
    setting_card(theme)
        .id("context-menu")
        .role(Role::Group)
        .aria_label("右键菜单")
        .child(section_header(AppIcon::Send, sky_color(), "右键菜单", None))
        .child(setting_row(app_state::taildrop_menu::VERB, taildrop, theme))
}

const MENU_BAR_RATES: [(MenuBarRate, &str); 3] =
    [(MenuBarRate::Off, "不显示"), (MenuBarRate::Split, "上下行"), (MenuBarRate::Total, "合计")];

/// The menu bar item on macOS, the tray elsewhere: the rate beside the macOS menu bar icon, and
/// whether the menu's group rows show their selected node.
fn menu_bar(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let title = if cfg!(target_os = "macos") { "菜单栏" } else { "托盘" };
    let selection = {
        let model = model.clone();
        TactileSwitch::new("tray-selection").checked(m.settings.tray_selection).accessibility_label("策略组当前节点").on_click(move |on: &bool, _, cx| {
            let on = *on;
            model.update(cx, |m, cx| m.set_tray_selection(on, cx));
        })
    };
    setting_card(theme)
        .id("menu-bar")
        .role(Role::Group)
        .aria_label(title)
        .child(section_header(AppIcon::AppWindow, down_color(), title, None))
        .when(cfg!(target_os = "macos"), |el| {
            let selected = MENU_BAR_RATES.iter().position(|(rate, _)| *rate == m.settings.menu_bar_rate).unwrap_or(0);
            let model = model.clone();
            let control = Segmented::new("menu-bar-rate", MENU_BAR_RATES.map(|(_, label)| label), selected, move |index, _, cx| {
                let rate = MENU_BAR_RATES[*index].0;
                model.update(cx, |m, cx| m.set_menu_bar_rate(rate, cx));
            });
            el.child(setting_row("实时速率", control, theme))
        })
        .child(setting_row("策略组当前节点", selection, theme))
}

fn helper(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let (state, color): (&str, Hsla) = match &m.connection {
        Connection::Connecting => ("连接中…", theme.muted_foreground),
        Connection::EndpointMissing => ("未安装", theme.muted_foreground),
        Connection::Unreachable(_) => ("未连接", theme.danger),
        Connection::ExecutableHashMismatch { .. } => ("需要更新", theme.warning),
        Connection::Connected { .. } => ("运行中", theme.success),
    };
    let version = match &m.connection {
        Connection::Connected { version, .. } | Connection::ExecutableHashMismatch { version } => Some(version.clone()),
        _ => None,
    };
    let installed = !matches!(m.connection, Connection::EndpointMissing);
    // Installing replaces the core too.
    let update = installed && (matches!(m.connection, Connection::ExecutableHashMismatch { .. }) || m.core_outdated);

    let value = |text: Option<String>| {
        div()
            .text_sm()
            .font_family(theme.mono_font_family.clone())
            .when(text.is_none(), |el| el.text_color(muted))
            .child(text.unwrap_or_else(|| "—".into()))
    };

    let status_pill = h_flex()
        .id("helper-state")
        .role(Role::Status)
        .aria_label(SharedString::from(format!("Helper {state}")))
        .h(px(24.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .bg(super::widgets::word_fill(color))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if matches!(m.connection, Connection::Connected { .. } | Connection::Unreachable(_) | Connection::ExecutableHashMismatch { .. }) {
            super::widgets::tint_ink(color, theme)
        } else {
            theme.muted_foreground
        })
        .child(halo_dot(color))
        .child(state)
        .into_any_element();

    let busy = m.helper_action.is_some() || m.bundled.is_none() || matches!(m.connection, Connection::Connecting);
    let model_ = model.clone();
    let needs_primary = !installed || update;
    let operation = match (installed, update) {
        (false, _) => "安装 GPUI-Box Helper",
        (true, true) => "更新 GPUI-Box Helper",
        (true, false) => "重新安装 GPUI-Box Helper",
    };
    let install = if needs_primary {
        primary_button("helper-install")
    } else {
        action_button("helper-install", cx).icon(Icon::new(AppIcon::Refresh))
    }
    .label(match (installed, update) {
        (false, _) => "安装",
        (true, true) => "更新",
        (true, false) => "重新安装",
    })
    .loading(m.helper_action == Some(HelperAction::Install))
    .disabled_raised(busy)
    .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.install_helper(operation, cx)));

    let model_ = model.clone();
    let restart = action_button("helper-restart", cx)
        .icon(Icon::new(AppIcon::Refresh))
        .label("重启")
        .loading(m.helper_action == Some(HelperAction::Restart))
        .disabled_raised(busy)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.restart_helper(cx)));
    let model_ = model.clone();
    let uninstall = danger_button("helper-uninstall")
        .icon(Icon::new(AppIcon::Delete))
        .label("卸载…")
        .loading(m.helper_action == Some(HelperAction::Uninstall))
        .disabled(busy)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.uninstall_helper(cx)));
    let actions = h_flex()
        .pt_2p5()
        .pb_1()
        .gap_2()
        .border_t_1()
        .border_color(super::widgets::hairline(theme))
        .child(install)
        // Uninstalling also clears a stuck or half-installed helper.
        .when(installed, |el| el.child(restart).child(uninstall));

    setting_card(theme)
        .id("helper")
        .role(Role::Group)
        .aria_label("GPUI-Box Helper")
        .child(section_header(AppIcon::System, sky_color(), "GPUI-Box Helper", Some(status_pill)))
        .child(setting_row("Helper 版本", value(version), theme))
        .child(setting_row(
            "安装位置",
            div().text_xs().font_family(theme.mono_font_family.clone()).text_color(muted).child(installer::installed_bin().display().to_string()),
            theme,
        ))
        .when(m.bundled.is_none(), |el| {
            el.child(
                div()
                    .pb_2()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(installer::NOT_SHIPPED),
            )
        })
        .child(actions)
}

fn logs(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> impl IntoElement {
    let entries = [
        ("app-logs", "应用", app_state::paths::display_path(&log_dir(LogSource::App)), log_dir(LogSource::App)),
        ("helper-logs", "Helper 与内核", installer::installed_logs().display().to_string(), log_dir(LogSource::Helper)),
    ];
    setting_card(theme)
        .id("logs")
        .role(Role::Group)
        .aria_label("日志")
        .child(section_header(AppIcon::Logs, teal_color(), "日志", None))
        .children(entries.into_iter().map(|(id, label, shown, dir)| {
            let model = model.clone();
            setting_row(
                label,
                h_flex()
                    .gap_3()
                    .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(shown))
                    .child(
                        action_button(id, cx)
                            .h(px(27.))
                            .px_2p5()
                            .icon(Icon::new(AppIcon::ChooseFile))
                            .label("显示")
                            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.reveal(dir.clone(), cx))),
                    ),
                theme,
            )
        }))
        .children(m.last_panic.as_ref().map(|panic| {
            let details = Details {
                title: "gpui-box 上次运行时崩溃".into(),
                reason: panic.detail.clone().into(),
                log: Some(panic.log.clone().into()),
                logs: LogSource::App,
            };
            let model = model.clone();
            setting_row(
                "上次崩溃",
                h_flex()
                    .gap_3()
                    .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(format::date_time(panic.at)))
                    .child(
                        action_button("last-panic", cx)
                            .h(px(26.))
                            .px_2()
                            .label("详情")
                            .on_click(move |_, window, cx| details::open(model.clone(), details.clone(), window, cx)),
                    ),
                theme,
            )
        }))
}

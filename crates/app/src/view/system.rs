use app_state::helper::Connection;
use app_state::{format, installer};
use app_state::profiles::{Appearance, MenuBarRate, TrayGroups};
use gpui_kit::component::{Disableable, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled,
    div, px,
};

use super::details::{self, Details, LogSource, log_dir};
use super::widgets::RaisedButton as _;
use super::widgets::{
    Segmented, TactileSwitch, action_button, danger_button, halo_dot, primary_button, section_header,
    setting_card, setting_row,
};
use crate::assets::AppIcon;
use crate::model::{HelperAction, InstallKind, Model};

pub fn system(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> AnyElement {
    let page = v_flex().gap_4().child(helper(model, m, theme, cx)).child(startup(model, m, theme)).child(appearance(model, m, theme)).child(menu_bar(model, m, theme));
    #[cfg(windows)]
    let page = page.child(context_menu(model, m, theme));
    page.child(backup(model, theme, cx)).child(logs(model, m, theme, cx)).into_any_element()
}

fn backup(model: &Entity<Model>, theme: &Theme, cx: &gpui_kit::App) -> impl IntoElement {
    let create = {
        let model = model.clone();
        action_button("create-backup", cx)
            .icon(Icon::new(AppIcon::Export))
            .label("创建备份…")
            .on_click(move |_, window, cx| super::backup::open_create(model.clone(), window, cx))
    };
    let restore = {
        let model = model.clone();
        action_button("choose-backup", cx)
            .icon(Icon::new(AppIcon::Import))
            .label("选择备份文件…")
            .on_click(move |_, window, cx| super::backup::choose(model.clone(), window, cx))
    };
    setting_card(theme)
        .id("backup")
        .role(Role::Group)
        .aria_label("备份与恢复")
        .child(section_header("备份与恢复", None, theme))
        .child(setting_row("备份", create, theme))
        .child(setting_row("恢复", restore, theme))
}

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
        .child(section_header("右键菜单", None, theme))
        .child(setting_row(app_state::taildrop_menu::VERB, taildrop, theme))
}

fn startup(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let toggle = {
        let model = model.clone();
        TactileSwitch::new("launch-at-login")
            .checked(m.launch_at_login == Some(true))
            .disabled(m.launch_at_login.is_none())
            .accessibility_label("登录时启动")
            .on_click(move |on: &bool, _, cx| {
                let on = *on;
                model.update(cx, |m, cx| m.set_launch_at_login(on, cx));
            })
    };
    let auto_run = {
        let model = model.clone();
        TactileSwitch::new("auto-run").checked(m.settings.auto_run).accessibility_label("自动运行").on_click(move |on: &bool, _, cx| {
            let on = *on;
            model.update(cx, |m, cx| m.set_auto_run(on, cx));
        })
    };
    setting_card(theme)
        .id("startup")
        .role(Role::Group)
        .aria_label("启动")
        .child(section_header("启动", None, theme))
        .child(setting_row("登录时启动", toggle, theme))
        .child(setting_row("自动运行", auto_run, theme))
}

const APPEARANCES: [(Appearance, &str); 3] = [(Appearance::System, "跟随系统"), (Appearance::Light, "浅色"), (Appearance::Dark, "深色")];

fn appearance(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let selected = APPEARANCES.iter().position(|(appearance, _)| *appearance == m.settings.appearance).unwrap_or(0);
    let model = model.clone();
    let control = Segmented::new("appearance", APPEARANCES.map(|(_, label)| label), selected, move |index, window, cx| {
        let appearance = APPEARANCES[*index].0;
        let appearance = model.update(cx, |m, cx| {
            m.set_appearance(appearance, cx);
            m.settings.appearance
        });
        super::apply_appearance(appearance, window, cx);
    });
    setting_card(theme)
        .id("appearance")
        .role(Role::Group)
        .aria_label("外观")
        .child(section_header("外观", None, theme))
        .child(setting_row("主题", control, theme))
}

const MENU_BAR_RATES: [(MenuBarRate, &str); 3] =
    [(MenuBarRate::Off, "不显示"), (MenuBarRate::Split, "上下行"), (MenuBarRate::Total, "合计")];

const TRAY_GROUPS: [(TrayGroups, &str); 3] =
    [(TrayGroups::Submenu, "子菜单"), (TrayGroups::Inline, "平铺"), (TrayGroups::Off, "不显示")];

fn menu_bar(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let title = if cfg!(target_os = "macos") { "菜单栏" } else { "托盘" };
    let groups = {
        let selected = TRAY_GROUPS.iter().position(|(mode, _)| *mode == m.settings.tray_groups).unwrap_or(0);
        let model = model.clone();
        Segmented::new("tray-groups", TRAY_GROUPS.map(|(_, label)| label), selected, move |index, _, cx| {
            let mode = TRAY_GROUPS[*index].0;
            model.update(cx, |m, cx| m.set_tray_groups(mode, cx));
        })
    };
    setting_card(theme)
        .id("menu-bar")
        .role(Role::Group)
        .aria_label(title)
        .child(section_header(title, None, theme))
        .when(cfg!(target_os = "macos"), |el| {
            let selected = MENU_BAR_RATES.iter().position(|(rate, _)| *rate == m.settings.menu_bar_rate).unwrap_or(0);
            let model = model.clone();
            let control = Segmented::new("menu-bar-rate", MENU_BAR_RATES.map(|(_, label)| label), selected, move |index, _, cx| {
                let rate = MENU_BAR_RATES[*index].0;
                model.update(cx, |m, cx| m.set_menu_bar_rate(rate, cx));
            });
            el.child(setting_row("实时速率", control, theme))
        })
        .child(setting_row("策略组", groups, theme))
}

fn helper(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let (state, color): (&str, Hsla) = match &m.connection {
        Connection::Connecting => ("连接中…", theme.muted_foreground),
        Connection::EndpointMissing => ("未安装", theme.muted_foreground),
        Connection::Unreachable(_) => ("未连接", theme.danger),
        Connection::Mismatch => ("需要更新", theme.warning),
        Connection::Connected { .. } => ("运行中", theme.success),
    };
    let installed = !matches!(m.connection, Connection::EndpointMissing);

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
        .text_color(if matches!(m.connection, Connection::Connected { .. } | Connection::Unreachable(_) | Connection::Mismatch) {
            super::widgets::tint_ink(color, theme)
        } else {
            theme.muted_foreground
        })
        .child(halo_dot(color))
        .child(state)
        .into_any_element();

    let busy = m.helper_action.is_some() || m.bundled.is_none() || matches!(m.connection, Connection::Connecting);
    let model_ = model.clone();
    let kind = InstallKind::of(&m.connection);
    let install = if kind == InstallKind::Reinstall {
        action_button("helper-install", cx).icon(Icon::new(AppIcon::Refresh))
    } else {
        primary_button("helper-install")
    }
    .label(kind.label())
    .loading(m.helper_action == Some(HelperAction::Install))
    .disabled_raised(busy)
    .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.install_helper(cx)));

    let model_ = model.clone();
    let restart = action_button("helper-restart", cx)
        .icon(Icon::new(AppIcon::Refresh))
        .label("重启")
        .loading(m.helper_action == Some(HelperAction::Restart))
        .disabled_raised(busy)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.restart_helper(cx)));
    let model_ = model.clone();
    let uninstall = danger_button("helper-uninstall", cx)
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
        .when(installed, |el| el.child(restart).child(uninstall));

    setting_card(theme)
        .id("helper")
        .role(Role::Group)
        .aria_label("MonoBox Helper")
        .child(section_header("MonoBox Helper", Some(status_pill), theme))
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
        ("app-logs", "应用", LogSource::App),
        ("helper-logs", "Helper", LogSource::Helper),
        ("core-logs", "核心", LogSource::Core),
    ];
    setting_card(theme)
        .id("logs")
        .role(Role::Group)
        .aria_label("日志")
        .child(section_header("日志", None, theme))
        .children(entries.into_iter().map(|(id, label, source)| {
            let model = model.clone();
            let dir = log_dir(source);
            let shown = app_state::paths::display_path(&dir);
            setting_row(
                label,
                h_flex()
                    .gap_3()
                    .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(shown))
                    .child(
                        action_button(id, cx)
                            .icon(Icon::new(AppIcon::ChooseFile))
                            .label("显示")
                            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.open_dir(dir.clone(), cx))),
                    ),
                theme,
            )
        }))
        .children(m.last_panic.as_ref().map(|panic| {
            let details = Details {
                title: "MonoBox 上次运行时崩溃".into(),
                reason: panic.detail.clone().into(),
                log: Some(panic.log.clone().into()),
                logs: Some(LogSource::App),
            };
            let model = model.clone();
            setting_row(
                "上次崩溃",
                h_flex()
                    .gap_3()
                    .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(format::date_time(panic.at)))
                    .child(
                        action_button("last-panic", cx)
                            .label("详情")
                            .on_click(move |_, window, cx| details::open(model.clone(), details.clone(), window, cx)),
                    ),
                theme,
            )
        }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    #[gpui_kit::test]
    async fn each_log_has_a_directory_of_its_own(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::System, cx);
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            for id in ["app-logs", "helper-logs", "core-logs"] {
                assert!(window.try_find(id).is_some(), "{id}");
            }
        });
        let [app, helper, core] = [LogSource::App, LogSource::Helper, LogSource::Core].map(log_dir);
        assert_ne!(app, helper);
        assert_eq!(core.parent(), Some(helper.as_path()));
    }
}

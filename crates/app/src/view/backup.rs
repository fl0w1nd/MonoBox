use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use app_state::format;
use app_state::profiles::ProfileId;
use app_state::profiles::backup::{Backup, Contents, Outcome, ProfileChoice, Selection};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::tools::group;
use super::widgets::{ALERT_HEIGHT, CONTROL_RADIUS, DIALOG_CHROME, Segmented, action_button, centered_top, hairline, measure, primary_button, quiet_ink};
use super::widgets::{Pressable as _, RaisedButton as _};
use crate::assets::AppIcon;
use crate::model::Model;

const WIDTH: f32 = 480.;
const FOOTER: f32 = 40.;
const ROW_HEIGHT: f32 = 40.;
const PROFILE_HEIGHT: f32 = 32.;
const LIST_HEIGHT: f32 = 208.;
const CONTENT_X: f32 = 14.;
const SETTINGS: &str = "应用选项";
const PROFILES: &str = "配置文件";

fn row(control: impl IntoElement, note: impl Into<SharedString>, theme: &Theme) -> Div {
    h_flex()
        .h(px(ROW_HEIGHT))
        .px(px(CONTENT_X))
        .gap_3()
        .child(div().flex_1().min_w_0().child(control))
        .child(div().flex_shrink_0().text_xs().text_color(quiet_ink(theme)).child(note.into()))
}

fn count(profiles: usize) -> String {
    format!("{profiles} 个")
}

struct CreateBackup {
    model: Entity<Model>,
    contents: Contents,
}

pub fn open_create(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let contents = Contents { settings: model.read(cx).settings_error.is_none(), profiles: true };
    let view = cx.new(|_| CreateBackup { model, contents });
    window.open_dialog(cx, move |dialog, window, cx| {
        let contents = view.read(cx).contents;
        let create = {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                window.close_dialog(cx);
                let CreateBackup { model, contents } = view.read(cx);
                let contents = *contents;
                model.clone().update(cx, |m, cx| m.create_backup(contents, cx));
            }
        };
        dialog
            .title("创建备份")
            .w(px(WIDTH))
            .margin_top(centered_top(window, ALERT_HEIGHT + 2. * ROW_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .child(view.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(action_button("backup-cancel", cx).label("取消").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(primary_button("backup-confirm").label("创建备份").disabled_raised(!contents.settings && !contents.profiles).on_click(create)),
            )
    });
}

impl Render for CreateBackup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        let unreadable = m.settings_error.is_some();
        let profiles = m.list.iter().filter(|profile| !profile.builtin).count();
        let settings = Checkbox::new("backup-settings").label(SETTINGS).checked(self.contents.settings).disabled(unreadable).on_click(cx.listener(|this, on, window, cx| {
            this.contents.settings = *on;
            window.refresh();
            cx.notify();
        }));
        let library = Checkbox::new("backup-profiles").label(PROFILES).checked(self.contents.profiles).on_click(cx.listener(|this, on, window, cx| {
            this.contents.profiles = *on;
            window.refresh();
            cx.notify();
        }));
        v_flex()
            .id("backup-dialog")
            .role(Role::Group)
            .aria_label("创建备份")
            .gap_3()
            .child(
                group(theme)
                    .child(row(settings, if unreadable { "无法读取" } else { "" }, theme))
                    .child(row(library, count(profiles), theme).border_t_1().border_color(hairline(theme))),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child("备份文件可能包含密码、密钥及订阅地址等敏感数据。"))
    }
}

pub fn choose(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("选择".into()) });
    window
        .spawn(cx, async move |cx| {
            let backup = match crate::model::dialog_answer(paths, cx).await {
                Ok(Some(paths)) => {
                    let Some(path) = paths.into_iter().next() else { return };
                    model.update(cx, |m, cx| m.open_backup(path, cx)).await
                }
                Ok(None) => return,
                Err(error) => Err(error),
            };
            match backup {
                Ok(backup) => drop(cx.update(|window, cx| open_restore(model, backup, window, cx))),
                Err(error) => model.update(cx, |m, cx| m.show_error("读取备份", error, cx)),
            }
        })
        .detach();
}

struct RestoreBackup {
    model: Entity<Model>,
    backup: Arc<Backup>,
    settings: bool,
    profiles: bool,
    replace: bool,
    picked: HashSet<ProfileId>,
    expanded: bool,
    started: bool,
    height: Rc<Cell<f32>>,
}

fn open_restore(model: Entity<Model>, backup: Backup, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| {
        cx.observe_in(&model, window, |this: &mut RestoreBackup, model, window, cx| {
            if this.started && !model.read(cx).is_leaving() {
                this.started = false;
                window.close_dialog(cx);
            }
        })
        .detach();
        RestoreBackup::new(model, backup)
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        let this = view.read(cx);
        let (idle, ready) = (!this.started, this.selection(cx).is_some());
        let restore = {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| this.restore(cx));
                window.refresh();
            }
        };
        dialog
            .title("恢复备份")
            .w(px(WIDTH))
            .margin_top(centered_top(window, this.height.get() + DIALOG_CHROME + FOOTER))
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(false)
            .keyboard(idle)
            .close_button(idle)
            .child(view.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(action_button("restore-cancel", cx).label("取消").disabled_raised(!idle).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(primary_button("restore-confirm").label("恢复").loading(!idle).disabled_raised(!idle || !ready).on_click(restore)),
            )
    });
}

impl RestoreBackup {
    fn new(model: Entity<Model>, backup: Backup) -> Self {
        let Contents { settings, profiles } = backup.contents();
        let picked = backup.profiles().map(|profile| profile.id).collect();
        Self { model, backup: Arc::new(backup), settings, profiles, replace: false, picked, expanded: false, started: false, height: Rc::new(Cell::new(320.)) }
    }

    fn profile_choice(&self) -> Option<ProfileChoice> {
        match (self.profiles, self.replace) {
            (false, _) => None,
            (true, true) => Some(ProfileChoice::Replace),
            (true, false) => (!self.picked.is_empty()).then(|| ProfileChoice::Merge(self.picked.clone())),
        }
    }

    fn selection(&self, cx: &App) -> Option<Selection> {
        let profiles = self.profile_choice();
        let changes = profiles.as_ref().is_some_and(|choice| self.outcome(choice, cx).changes());
        (self.settings || changes).then_some(Selection { settings: self.settings, profiles })
    }

    fn outcome(&self, choice: &ProfileChoice, cx: &App) -> Outcome {
        self.model.read(cx).preview_restore(&self.backup, choice)
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.selection(cx).filter(|_| !self.started) else { return };
        self.started = true;
        let backup = self.backup.clone();
        self.model.update(cx, |m, cx| m.restore(backup, selection, cx));
        cx.notify();
    }

    fn change(cx: &Context<Self>, change: impl Fn(&mut Self, bool) + 'static) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        cx.listener(move |this, on: &bool, window, cx| {
            change(this, *on);
            window.refresh();
            cx.notify();
        })
    }

    fn facts(&self, theme: &Theme) -> Div {
        let manifest = &self.backup.manifest;
        let platform = match manifest.platform.as_str() {
            "macos" => "macOS",
            "windows" => "Windows",
            other => other,
        };
        let facts = [
            ("创建时间", format::date_time(manifest.created_at)),
            ("平台", platform.to_owned()),
            ("MonoBox", manifest.app_version.clone()),
            ("核心", manifest.core_version.clone().unwrap_or_else(|| "—".into())),
        ];
        v_flex().gap_1p5().children(facts.map(|(label, value)| {
            h_flex().gap_3().text_sm().child(div().w(px(76.)).flex_shrink_0().text_color(theme.muted_foreground).child(label)).child(div().flex_1().min_w_0().truncate().child(value))
        }))
    }

    fn picker(&self, total: usize, theme: &Theme, cx: &Context<Self>) -> Div {
        let picked = self.picked.len();
        let header = h_flex()
            .id("restore-expand")
            .test_support()
            .role(Role::Button)
            .aria_label("选择配置")
            .aria_expanded(self.expanded)
            .h(px(ROW_HEIGHT))
            .px(px(CONTENT_X))
            .gap_2()
            .rounded(px(CONTROL_RADIUS))
            .pressable_row(theme)
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.expanded = !this.expanded;
                cx.notify();
            }))
            .child(Icon::new(if self.expanded { AppIcon::CaretDown } else { AppIcon::CaretRight }).size(px(12.)).text_color(quiet_ink(theme)))
            .child(div().flex_1().text_size(px(13.)).child("选择配置"))
            .child(div().text_xs().text_color(quiet_ink(theme)).child(format!("{picked}/{total}")));
        let all = Checkbox::new("restore-all")
            .label("全选")
            .checked(picked == total)
            .indeterminate(picked > 0 && picked < total)
            .disabled(self.started)
            .on_click(Self::change(cx, |this, on| this.picked = if on { this.backup.profiles().map(|profile| profile.id).collect() } else { HashSet::new() }));
        let profiles = self.backup.profiles().map(|profile| {
            let id = profile.id;
            let pick = Checkbox::new(SharedString::from(format!("restore-{id}"))).label(profile.name).checked(self.picked.contains(&id)).disabled(self.started).on_click(Self::change(cx, move |this, on| {
                if on { this.picked.insert(id) } else { this.picked.remove(&id) };
            }));
            row(pick, if profile.remote { "远程" } else { "本地" }, theme).h(px(PROFILE_HEIGHT))
        });
        v_flex().border_t_1().border_color(hairline(theme)).child(header).when(self.expanded, |el| {
            el.child(
                v_flex()
                    .id("restore-list")
                    .max_h(px(LIST_HEIGHT))
                    .overflow_y_scroll()
                    .pb_1()
                    .child(row(all, "", theme).h(px(PROFILE_HEIGHT)).flex_shrink_0())
                    .children(profiles.map(|profile| profile.flex_shrink_0())),
            )
        })
    }

    fn effects(&self, cx: &App) -> Vec<String> {
        let settings = self.settings.then(|| "应用选项将整体替换".to_owned());
        let profiles = self.profile_choice().map(|choice| match self.outcome(&choice, cx) {
            Outcome::Merge { added, copied, skipped } => format!("配置文件将新增 {added} 个，添加副本 {copied} 个，跳过 {skipped} 个"),
            Outcome::Replace { restored, removed } => format!("配置文件将替换为备份中的 {restored} 个，移除当前 {removed} 个"),
        });
        let restart = self.selection(cx).map(|_| "核心将停止，MonoBox 将重新启动".to_owned());
        settings.into_iter().chain(profiles).chain(restart).collect()
    }
}

impl Render for RestoreBackup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let contents = self.backup.contents();
        let total = self.backup.profiles().count();
        let settings = contents.settings.then(|| {
            let toggle = Checkbox::new("restore-settings").label(SETTINGS).checked(self.settings).disabled(self.started).on_click(Self::change(cx, |this, on| this.settings = on));
            row(toggle, "", theme)
        });
        let profiles = contents.profiles.then(|| {
            let toggle = Checkbox::new("restore-profiles").label(PROFILES).checked(self.profiles).disabled(self.started).on_click(Self::change(cx, |this, on| this.profiles = on));
            row(toggle, count(total), theme).when(contents.settings, |el| el.border_t_1().border_color(hairline(theme)))
        });
        let mode = self.profiles.then(|| {
            let view = cx.entity();
            let mode = Segmented::new("restore-mode", ["合并", "覆盖"], usize::from(self.replace), move |index, window, cx| {
                view.update(cx, |this, cx| {
                    this.replace = *index == 1;
                    cx.notify();
                });
                window.refresh();
            })
            .disabled(self.started);
            h_flex().h(px(48.)).px(px(CONTENT_X)).border_t_1().border_color(hairline(theme)).child(div().flex_1().text_size(px(13.)).child("恢复方式")).child(mode)
        });
        let picker = (self.profiles && !self.replace && total > 0).then(|| self.picker(total, theme, cx));
        let effects = self.effects(cx);
        v_flex()
            .id("restore-dialog")
            .role(Role::Group)
            .aria_label("恢复备份")
            .relative()
            .gap_4()
            .child(measure(self.height.clone()))
            .child(self.facts(theme))
            .child(group(theme).children(settings).children(profiles).children(mode).children(picker))
            .when(!effects.is_empty(), |el| {
                el.child(v_flex().id("restore-effects").role(Role::Status).gap_1().text_xs().text_color(theme.muted_foreground).children(effects.into_iter().map(|effect| div().whitespace_normal().child(effect))))
            })
    }
}

#[cfg(test)]
mod tests {
    use app_state::profiles::{Checked, Profiles, Source};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::test_ui::Ui;

    const ALL: Contents = Contents { settings: true, profiles: true };

    async fn preview(names: &[&str], contents: Contents, cx: &mut TestAppContext) -> Ui {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        for name in names {
            profiles.create(name, Source::Local, &Checked::new("{}".into()).unwrap()).unwrap();
        }
        let mut settings = profiles.settings().unwrap();
        (settings.system_proxy, settings.auto_run, settings.overrides.proxy_port) = (true, true, 2099);
        profiles.save_settings(&settings).unwrap();
        let path = data.path().join("backup.zip");
        profiles.back_up(&path, contents, "0.0.6", None).unwrap();

        let ui = Ui::open(cx).await;
        let model = ui.fixture.model.clone();
        let backup = model.update(cx, |m, cx| m.open_backup(path, cx)).await.unwrap();
        ui.act(cx, |window, cx| open_restore(model, backup, window, cx));
        assert!(ui.has_dialog(cx));
        ui
    }

    fn click(ui: &Ui, id: &'static str, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
    }

    fn shows(ui: &Ui, id: &'static str, cx: &mut TestAppContext) -> bool {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
    }

    fn names(ui: &Ui) -> Vec<String> {
        ui.fixture.library().list().into_iter().filter(|profile| !profile.builtin).map(|profile| profile.name).collect()
    }

    fn leaving(ui: &Ui, cx: &TestAppContext) -> bool {
        ui.fixture.model.read_with(cx, |m, _| m.is_leaving())
    }

    #[gpui_kit::test]
    async fn creating_needs_at_least_one_category(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let model = ui.fixture.model.clone();
        ui.act(cx, |window, cx| open_create(model, window, cx));
        assert!(ui.has_dialog(cx));
        for id in ["backup-settings", "backup-profiles", "backup-confirm"] {
            click(&ui, id, cx);
        }
        assert!(ui.has_dialog(cx));
        click(&ui, "backup-profiles", cx);
        click(&ui, "backup-confirm", cx);
        assert!(!ui.has_dialog(cx));
    }

    #[gpui_kit::test]
    async fn merging_is_the_default_and_restores_everything(cx: &mut TestAppContext) {
        let ui = preview(&["甲", "乙"], ALL, cx).await;
        click(&ui, "restore-confirm", cx);
        assert_eq!(names(&ui), ["配置", "甲", "乙"]);
        let stored = ui.fixture.stored();
        assert_eq!((stored.system_proxy, stored.auto_run, stored.overrides.proxy_port), (false, true, 2099));
        assert!(leaving(&ui, cx));
    }

    #[gpui_kit::test]
    async fn merging_nothing_is_not_a_restore(cx: &mut TestAppContext) {
        let ui = preview(&["甲", "乙"], ALL, cx).await;
        click(&ui, "restore-settings", cx);
        assert!(!shows(&ui, "restore-all", cx));
        click(&ui, "restore-expand", cx);
        click(&ui, "restore-all", cx);
        click(&ui, "restore-confirm", cx);
        assert!(ui.has_dialog(cx) && !leaving(&ui, cx));
        assert_eq!(names(&ui), ["配置"]);
    }

    #[gpui_kit::test]
    async fn overwriting_hides_the_list_and_takes_the_whole_library(cx: &mut TestAppContext) {
        let ui = preview(&["甲"], Contents { settings: false, profiles: true }, cx).await;
        assert!(!shows(&ui, "restore-settings", cx) && shows(&ui, "restore-expand", cx));
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.within("restore-mode").click(1usize, cx);
        });
        assert!(!shows(&ui, "restore-expand", cx));
        click(&ui, "restore-confirm", cx);
        assert_eq!(names(&ui), ["甲"]);
        assert_ne!(ui.fixture.stored().overrides.proxy_port, 2099);
    }

    #[gpui_kit::test]
    async fn a_failed_restore_leaves_the_app_usable(cx: &mut TestAppContext) {
        let ui = preview(&["甲"], ALL, cx).await;
        let blocked = ui.fixture.library().settings_path().with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        click(&ui, "restore-confirm", cx);
        assert!(!ui.has_dialog(cx) && !leaving(&ui, cx));
        assert_eq!(names(&ui), ["配置"]);
        ui.fixture.model.read_with(cx, |m, _| assert!(m.message.as_ref().unwrap().error.as_ref().unwrap().text().contains("应用选项")));

        std::fs::remove_dir(&blocked).unwrap();
        ui.fixture.model.update(cx, |m, cx| m.set_auto_run(true, cx));
        assert!(ui.fixture.stored().auto_run);
    }

    #[gpui_kit::test]
    async fn a_restore_does_not_start_while_the_switches_cannot_be_turned_off(cx: &mut TestAppContext) {
        let ui = preview(&["甲"], Contents { settings: false, profiles: true }, cx).await;
        ui.fixture.model.update(cx, |m, cx| (m.set_auto_run(true, cx), m.set_system_proxy(true, cx)));
        assert!(ui.fixture.stored().system_proxy);
        let blocked = ui.fixture.library().settings_path().with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        click(&ui, "restore-confirm", cx);
        std::fs::remove_dir(&blocked).unwrap();
        assert!(!ui.has_dialog(cx) && !leaving(&ui, cx));
        assert_eq!(names(&ui), ["配置"]);
        assert_eq!(model_message(&ui, cx).as_deref(), Some("保存设置失败"));
        ui.fixture.model.update(cx, |m, cx| m.set_auto_run(false, cx));
        assert!(!ui.fixture.stored().auto_run);
    }

    #[gpui_kit::test]
    async fn a_running_restore_cannot_be_dismissed_or_started_twice(cx: &mut TestAppContext) {
        let ui = preview(&["甲"], ALL, cx).await;
        cx.update_window(ui.window, |_, window, cx| {
            window.render_frame(cx);
            window.click("restore-confirm", cx);
            window.render_frame(cx);
            window.press("escape", cx);
            window.click("restore-cancel", cx);
            window.click("restore-confirm", cx);
            assert!(window.has_active_dialog(cx));
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(names(&ui), ["配置", "甲"]);
    }

    fn pick(ui: &Ui, path: Option<std::path::PathBuf>, cx: &mut TestAppContext) {
        let model = ui.fixture.model.clone();
        ui.act(cx, |window, cx| choose(model, window, cx));
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            path.map(|path| vec![path])
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    async fn a_saved_backup_opens_for_restoring(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let model = ui.fixture.model.clone();
        let saved = tempfile::tempdir().unwrap();
        let path = saved.path().join("backup.zip");
        for target in [None, Some(path.clone())] {
            let model = model.clone();
            ui.act(cx, |window, cx| open_create(model, window, cx));
            assert!(ui.has_dialog(cx));
            click(&ui, "backup-confirm", cx);
            cx.simulate_new_path_selection(|_| target.clone());
            cx.run_until_parked();
            assert_eq!(path.exists(), target.is_some());
            let said = model_message(&ui, cx);
            assert_eq!(said.is_some_and(|text| text.starts_with("备份已保存到 ")), target.is_some());
        }

        pick(&ui, None, cx);
        assert!(!ui.has_dialog(cx));
        pick(&ui, Some(path.clone()), cx);
        assert!(ui.has_dialog(cx));
        ui.press("escape", cx);
        assert!(!ui.has_dialog(cx));

        std::fs::write(&path, "not a zip").unwrap();
        pick(&ui, Some(path), cx);
        assert!(!ui.has_dialog(cx));
        assert_eq!(model_message(&ui, cx).as_deref(), Some("读取备份失败"));
    }

    fn model_message(ui: &Ui, cx: &TestAppContext) -> Option<String> {
        ui.fixture.model.read_with(cx, |m, _| m.message.as_ref().map(|message| message.text.to_string()))
    }
}

use app_state::format;
use app_state::updater::install::Method;
use app_state::updater::{Channel, Manifest, Version};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Div, ElementId, Entity, FocusHandle, FontWeight, Global, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Pixels, Render, Role, SharedString, Size, StatefulInteractiveElement, Styled, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img, px, relative,
};

use super::look::LOOK;
use super::press::PressButton;
use super::widgets::RaisedButton as _;
use super::widgets::{
    CHIP_RADIUS, CONTROL_RADIUS, accent_color, action_button, hairline, node_background, primary_button, quiet_button, sidebar_background, spinner, tabular, tint_ink, windows_dialog_title_bar, word_fill,
};
use super::{TITLE_BAR_HEIGHT, apply_appearance, sync_theme};
use crate::assets::{AppIcon, logo};
use crate::model::{AppUpdate, Download, Model, Shown};

const TITLE: &str = "软件更新";
const RELEASE: Size<Pixels> = if cfg!(windows) { Size { width: px(560.), height: px(460.) } } else { Size { width: px(560.), height: px(410.) } };
const RESULT: Size<Pixels> = if cfg!(windows) { Size { width: px(440.), height: px(196.) } } else { Size { width: px(420.), height: px(168.) } };
const LOGO: f32 = if cfg!(windows) { 48. } else { 52. };
const PAD: f32 = if cfg!(windows) { 24. } else { 20. };
const TOP: f32 = if cfg!(windows) { TITLE_BAR_HEIGHT + 16. } else { 38. };
const BUTTON: f32 = if cfg!(windows) { 32. } else { 28. };

enum Opened {
    Opening,
    Open(AnyWindowHandle),
}

impl Global for Opened {}

pub fn check(model: &Entity<Model>, cx: &mut App) {
    model.update(cx, |m, cx| m.check_update(true, cx));
    show(model, cx);
}

pub fn open(model: &Entity<Model>, cx: &mut App) {
    model.update(cx, |m, cx| {
        m.app_update.clear_failed_check();
        cx.notify();
    });
    show(model, cx);
}

pub fn announce(model: &Entity<Model>, cx: &mut App) {
    let model = model.clone();
    cx.defer(move |cx| {
        if !is_open(cx) {
            show(&model, cx);
        }
    });
}

fn is_open(cx: &App) -> bool {
    match cx.try_global() {
        Some(Opened::Opening) => true,
        Some(Opened::Open(window)) => cx.windows().contains(window),
        None => false,
    }
}

fn show(model: &Entity<Model>, cx: &mut App) {
    if is_open(cx) {
        if let Opened::Open(window) = cx.global() {
            let (window, model) = (*window, model.clone());
            cx.defer(move |cx| if is_open(cx) { activate(window, cx) } else { show(&model, cx) });
        }
        return;
    }
    let update = &model.read(cx).app_update;
    if !update.has_result() {
        return;
    }
    let shown = Content::of(update);
    cx.set_global(Opened::Opening);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, shown.size(), cx))),
        titlebar: Some(TitlebarOptions { title: Some(TITLE.into()), appears_transparent: true, traffic_light_position: None }),
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let model = model.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        #[cfg(windows)]
        super::fonts::configure_window(window, cx);
        let handle = window.window_handle();
        cx.set_global(Opened::Open(handle));
        cx.defer(move |cx| activate(handle, cx));
        cx.new(|cx| UpdateWindow::new(model, shown, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            tracing::error!(%error, "update window");
            cx.update(|cx| {
                cx.remove_global::<Opened>();
            });
        }
    })
    .detach();
}

fn activate(window: AnyWindowHandle, cx: &mut App) {
    let _ = window.update(cx, |_, window, _| window.activate_window());
    cx.activate(true);
}

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Release,
    Checking,
    Outcome,
}

impl Content {
    fn of(update: &AppUpdate) -> Self {
        match update.shown() {
            Shown::Release(_) => Self::Release,
            Shown::Checking => Self::Checking,
            Shown::Latest | Shown::Failed(_) => Self::Outcome,
        }
    }

    fn size(self) -> Size<Pixels> {
        if self == Self::Release { RELEASE } else { RESULT }
    }
}

struct UpdateWindow {
    model: Entity<Model>,
    shown: Content,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl UpdateWindow {
    fn new(model: Entity<Model>, shown: Content, window: &mut Window, cx: &mut Context<Self>) -> Self {
        apply_appearance(model.read(cx).settings.appearance, window, cx);
        let subscriptions = [
            cx.observe_in(&model, window, |this, _, window, cx| this.follow(window, cx)),
            cx.observe_window_appearance(window, |this, window, cx| {
                sync_theme(this.model.read(cx).settings.appearance, window, cx);
            }),
            cx.on_focus_lost(window, |this, window, cx| this.focus.focus(window, cx)),
        ];
        cx.defer_in(window, Self::follow);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self { model, shown, focus, _subscriptions: subscriptions }
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let update = &self.model.read(cx).app_update;
        if !update.has_result() {
            window.remove_window();
            return;
        }
        let before = std::mem::replace(&mut self.shown, Content::of(update));
        if before.size() == self.shown.size() {
            self.model.update(cx, |m, _| m.app_update.take_announcement());
            cx.notify();
            return;
        }
        window.remove_window();
        if self.shown == Content::Checking || (before == Content::Checking && window.is_window_active()) {
            let model = self.model.clone();
            cx.defer(move |cx| show(&model, cx));
        } else if before == Content::Checking {
            self.model.update(cx, |m, cx| {
                m.app_update.announce();
                cx.notify();
            });
        }
    }
}

impl Render for UpdateWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        let (body, buttons) = content(&self.model, m, cx);
        v_flex()
            .id("update-window")
            .role(Role::Dialog)
            .aria_label(TITLE)
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(body.flex_1().min_h_0().pt(px(TOP)).px(px(PAD)))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap(px(if cfg!(windows) { 8. } else { 12. }))
                    .px(px(PAD))
                    .map(|el| if cfg!(windows) { el.py_4().border_t_1().border_color(hairline(theme)).bg(sidebar_background(theme)) } else { el.pt_4().pb(px(PAD)) })
                    .children(buttons),
            )
            .when(cfg!(windows), |el| el.child(windows_dialog_title_bar(TITLE, window, cx)))
    }
}

fn sized(button: PressButton) -> PressButton {
    if cfg!(windows) { button.h(px(BUTTON)).min_w(px(96.)) } else { button.h(px(BUTTON)).px_4().rounded_full() }
}

fn close(id: &'static str, label: &'static str, cx: &App) -> PressButton {
    action_button(id, cx).label(label).on_click(|_, window, _| window.remove_window())
}

fn footer(left: Option<PressButton>, right: impl IntoIterator<Item = PressButton>) -> Vec<AnyElement> {
    let mut row: Vec<_> = left.map(|button| sized(button).into_any_element()).into_iter().collect();
    row.push(div().flex_1().into_any_element());
    row.extend(right.into_iter().map(|button| sized(button).into_any_element()));
    row
}

fn header(title: impl IntoElement, lines: Vec<AnyElement>, theme: &Theme) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap(px(14.))
        .child(img(logo(theme.is_dark(), LOGO)).size(px(LOGO)).flex_shrink_0())
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(div().text_size(px(if cfg!(windows) { 16. } else { 14. })).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(v_flex().text_size(px(12.)).line_height(px(17.)).text_color(theme.muted_foreground).children(lines)),
        )
}

fn line(text: impl Into<SharedString>) -> AnyElement {
    div().whitespace_normal().child(text.into()).into_any_element()
}

fn content(model: &Entity<Model>, m: &Model, cx: &App) -> (Div, Vec<AnyElement>) {
    let theme = cx.theme();
    let result = |title: &'static str, lines| v_flex().child(header(title, lines, theme));
    match m.app_update.shown() {
        Shown::Release(manifest) => (release(model, m, manifest, cx), release_buttons(model, m, cx)),
        Shown::Checking => {
            let spinner = spinner().color(theme.muted_foreground).with_size(px(16.)).into_any_element();
            (result("正在检查更新…", vec![spinner]), footer(None, [close("update-close", "关闭", cx)]))
        }
        Shown::Latest => {
            let ok = primary_button("update-ok").label("好").on_click(|_, window, _| window.remove_window());
            (result("已是最新版本", vec![line(format!("MonoBox {}", Version::current()))]), footer(None, [ok]))
        }
        Shown::Failed(error) => {
            let model = model.clone();
            let retry = primary_button("update-retry").label("重试").on_click(move |_, _, cx| model.update(cx, |m, cx| m.check_update(true, cx)));
            (result("检查更新失败", error.summary().map(line).into_iter().collect()), footer(None, [close("update-close", "关闭", cx), retry]))
        }
    }
}

fn release(model: &Entity<Model>, m: &Model, manifest: &Manifest, cx: &App) -> Div {
    let theme = cx.theme();
    let update = &m.app_update;
    let date = manifest.pub_date.split('T').next().unwrap_or_default().to_owned();
    let facts: Vec<String> = Some(date).filter(|date| !date.is_empty()).into_iter().chain(update.asset().map(|asset| format::bytes(asset.size))).collect();
    let beta = div()
        .flex_shrink_0()
        .px_1p5()
        .rounded(px(CHIP_RADIUS))
        .bg(word_fill(theme.warning))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(tint_ink(theme.warning, theme))
        .child("Beta");
    let title = h_flex().gap_2().child("MonoBox 有新版本").when(manifest.channel == Channel::Beta, |el| el.child(beta));
    let lines = vec![
        line(format!("{} 已发布，当前版本 {}", manifest.version, Version::current())),
        div().font_features(tabular()).child(facts.join(" · ")).into_any_element(),
    ];
    let url = manifest.release_url.clone();
    let github = quiet_button("update-github", cx)
        .accessibility_label("GitHub")
        .icon(Icon::new(AppIcon::ExternalLink))
        .tooltip("GitHub")
        .on_click(move |_, _, cx| cx.open_url(&url));

    let id = SharedString::from(format!("update-notes-{}", manifest.version));
    let notes = div()
        .id(ElementId::Name(id.clone()))
        .role(Role::Document)
        .aria_label("更新说明")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_4()
        .py_3()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(LOOK.input_edge.of(theme))
        .text_size(px(13.))
        .child(TextView::markdown(id, manifest.notes.clone()));

    let model = model.clone();
    let auto_check = Checkbox::new("update-auto-check").label("自动检查更新").checked(m.settings.auto_check_updates).on_click(move |on: &bool, _, cx| {
        let on = *on;
        model.update(cx, |m, cx| m.set_auto_check_updates(on, cx));
    });
    let status = status(update, theme);
    v_flex()
        .gap_4()
        .child(header(title, lines, theme).child(github))
        .child(notes)
        .when(!status.is_empty(), |el| el.child(v_flex().id("update-status").role(Role::Status).flex_shrink_0().gap_2().children(status)))
        .child(h_flex().flex_shrink_0().child(auto_check))
        .when(cfg!(windows), |el| el.pb_4())
}

fn status(update: &AppUpdate, theme: &Theme) -> Vec<AnyElement> {
    let muted = theme.muted_foreground;
    let note = |text: String, color| div().text_xs().text_color(color).whitespace_normal().child(text).into_any_element();
    let mut status = Vec::new();
    match (update.asset(), &update.method) {
        (None, _) => return vec![note("当前平台暂无安装包".into(), muted)],
        (Some(_), Method::Save(reason)) => status.push(note(format!("{}，下载后手动替换", reason.text()), muted)),
        (Some(_), _) => {}
    }
    match &update.download {
        Download::Running { progress, .. } => {
            let p = *progress.borrow();
            status.push(progress_bar(p.downloaded, p.total, p.rate, theme));
        }
        Download::Failed(error) => status.push(note(error.summary().unwrap_or_else(|| "下载失败".into()), theme.danger)),
        Download::Done(_) if update.file_missing() => status.push(note("安装包已丢失".into(), theme.danger)),
        Download::Done(path) => {
            if matches!(update.method, Method::Save(_)) {
                let path = app_state::paths::display_path(path);
                status.push(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(muted).whitespace_normal().child(path).into_any_element());
            }
            if let Some(error) = &update.install_error {
                status.push(note(error.summary().unwrap_or_else(|| "安装失败".into()), theme.danger));
            }
        }
        Download::Idle => {}
    }
    status
}

fn release_buttons(model: &Entity<Model>, m: &Model, cx: &App) -> Vec<AnyElement> {
    let update = &m.app_update;
    let skipped = m.update_notice().is_none();
    let model_ = model.clone();
    let skip = action_button("update-skip", cx).label(if skipped { "已跳过" } else { "跳过此版本" }).disabled_raised(skipped || update.installing).on_click(move |_, window, cx| {
        if model_.update(cx, |m, cx| m.ignore_update(cx)) {
            window.remove_window();
        }
    });
    let later = || close("update-later", "稍后提醒", cx);
    let act = |id: &'static str, label: &'static str, act: fn(&mut Model, &mut Context<Model>)| {
        let model = model.clone();
        primary_button(id).label(label).on_click(move |_, _, cx| model.update(cx, act))
    };
    let right = match (&update.download, update.asset()) {
        (Download::Running { .. }, _) => {
            let model = model.clone();
            let cancel = action_button("update-cancel", cx).label("取消下载").on_click(move |_, _, cx| model.update(cx, |m, cx| m.cancel_update_download(cx)));
            vec![cancel, primary_button("update-background").label("后台下载").on_click(|_, window, _| window.remove_window())]
        }
        (_, None) => vec![later()],
        (Download::Done(_), _) if update.file_missing() => vec![later(), act("update-redownload", "重新下载", Model::redownload_update)],
        (Download::Done(_), _) if matches!(update.method, Method::Save(_)) => vec![later(), act("update-reveal", "显示文件", Model::install_update)],
        (Download::Done(_), _) => {
            vec![later().disabled_raised(update.installing), act("update-install", "重启并安装", Model::install_update).loading(update.installing).disabled_raised(update.installing)]
        }
        (Download::Idle | Download::Failed(_), _) => vec![later(), act("update-download", "下载更新", Model::download_update)],
    };
    footer(Some(skip), right)
}

fn progress_bar(downloaded: u64, total: u64, rate: u64, theme: &Theme) -> AnyElement {
    let fraction = if total == 0 { 0. } else { (downloaded as f32 / total as f32).clamp(0., 1.) };
    v_flex()
        .id("update-progress")
        .role(Role::ProgressIndicator)
        .gap_1()
        .child(div().h(px(6.)).w_full().rounded_full().bg(node_background(theme)).child(div().h_full().w(relative(fraction)).rounded_full().bg(accent_color())))
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .font_features(tabular())
                .text_color(theme.muted_foreground)
                .child(format!("{} / {}", format::bytes(downloaded), format::bytes(total)))
                .child(format::rate(rate)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::test_ui::Fixture;

    fn offered(cx: &mut TestAppContext) -> Fixture {
        let fixture = Fixture::new(cx);
        fixture.model.update(cx, |m, _| {
            m.app_update.available = Some(Manifest {
                version: "99.0.0".parse().unwrap(),
                channel: Channel::Stable,
                pub_date: "2026-12-01T00:00:00Z".into(),
                release_url: String::new(),
                notes: "- 说明".into(),
                core_version: String::new(),
                assets: BTreeMap::new(),
            });
        });
        fixture
    }

    fn announced(cx: &mut TestAppContext) -> (Fixture, AnyWindowHandle) {
        let fixture = offered(cx);
        cx.update(|cx| (show(&fixture.model, cx), show(&fixture.model, cx)));
        cx.run_until_parked();
        cx.update(|cx| (show(&fixture.model, cx), open(&fixture.model, cx)));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| window.render_frame(cx)).unwrap();
        (fixture, window)
    }

    #[gpui_kit::test]
    fn there_is_one_window_and_it_opens_again_after_escape(cx: &mut TestAppContext) {
        let (fixture, window) = announced(cx);
        cx.update_window(window, |_, window, cx| window.press("escape", cx)).unwrap();
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        cx.update(|cx| show(&fixture.model, cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui_kit::test]
    fn a_reminder_put_off_keeps_the_version_on_offer_and_stores_nothing(cx: &mut TestAppContext) {
        let (fixture, window) = announced(cx);
        let before = fixture.stored();
        cx.update_window(window, |_, window, cx| window.click("update-later", cx)).unwrap();
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(fixture.model.read_with(cx, |m, _| m.update_notice().is_some()));
        assert_eq!(fixture.stored(), before);
    }

    #[gpui_kit::test]
    fn skipping_a_version_remembers_it_and_closes_the_window(cx: &mut TestAppContext) {
        let (fixture, window) = announced(cx);
        cx.update_window(window, |_, window, cx| window.click("update-skip", cx)).unwrap();
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert_eq!(fixture.stored().ignored_update_version.as_deref(), Some("99.0.0"));
    }

    #[gpui_kit::test]
    fn the_checkbox_changes_only_the_automatic_check(cx: &mut TestAppContext) {
        let (fixture, window) = announced(cx);
        let before = fixture.stored();
        assert!(before.auto_check_updates);
        cx.update_window(window, |_, window, cx| window.click("update-auto-check", cx)).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.stored(), app_state::profiles::Settings { auto_check_updates: false, ..before });
    }

    #[gpui_kit::test]
    fn the_window_closes_when_its_result_is_dropped(cx: &mut TestAppContext) {
        let (fixture, _) = announced(cx);
        fixture.model.update(cx, |m, cx| m.set_update_channel(Channel::Beta, cx));
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    fn a_check_requested_while_the_window_is_opening_is_shown(cx: &mut TestAppContext) {
        let fixture = offered(cx);
        cx.update(|cx| {
            show(&fixture.model, cx);
            check(&fixture.model, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        assert_eq!(cx.update_window(cx.windows()[0], |_, window, _| window.bounds().size).unwrap(), RESULT);
    }

    #[gpui_kit::test]
    fn a_check_brings_forward_the_window_that_replaces_an_announced_version(cx: &mut TestAppContext) {
        let fixture = offered(cx);
        cx.update(|cx| show(&fixture.model, cx));
        cx.run_until_parked();
        cx.update(|cx| check(&fixture.model, cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        assert_eq!(cx.update(|cx| cx.active_window()), Some(cx.windows()[0]));
    }

    #[gpui_kit::test]
    fn escape_closes_the_window_after_the_focused_button_is_gone(cx: &mut TestAppContext) {
        let (fixture, window) = announced(cx);
        let press = |key: &str, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| window.press(key, cx)).unwrap();
            cx.run_until_parked();
        };
        press("shift-tab", cx);
        assert!(cx.update_window(window, |_, window, cx| window.focused(cx).is_some()).unwrap());
        fixture.model.update(cx, |m, cx| {
            m.app_update.download = Download::Running {
                _task: gpui_kit::Task::ready(()),
                _progress_task: gpui_kit::Task::ready(()),
                progress: tokio::sync::watch::channel(app_state::updater::Progress { downloaded: 0, total: 1, rate: 0 }).1,
            };
            cx.notify();
        });
        cx.run_until_parked();
        press("escape", cx);
        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    fn a_window_of_another_size_takes_over_when_the_content_changes(cx: &mut TestAppContext) {
        let (fixture, window) = announced(cx);
        let bounds = |cx: &mut TestAppContext| {
            let windows = cx.windows();
            assert_eq!(windows.len(), 1);
            cx.update_window(windows[0], |_, window, _| window.bounds()).unwrap()
        };
        let release = bounds(cx);
        assert_eq!(release.size, RELEASE);
        fixture.model.update(cx, |m, cx| m.check_update(true, cx));
        cx.run_until_parked();
        assert_ne!(cx.windows()[0], window);
        assert_eq!(bounds(cx).size, RESULT);
        assert_eq!(bounds(cx).center(), release.center());
        cx.update(|cx| open(&fixture.model, cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }
}

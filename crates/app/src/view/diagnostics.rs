use app_state::core::{Grade, Live};
use app_state::diagnostics::export::{Export, full_report};
use app_state::diagnostics::{Check, Details, Diagnosis, Outcome, Row, Section};
use app_state::{format, installer, paths};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::Followed;
use super::drawer;
use super::tools::{RUN_BUTTON_WIDTH, group};
use super::widgets::{ALERT_HEIGHT, CONTROL_RADIUS, action_button, centered_top, copy, copy_button, copy_icon, dot, grade_color, grade_ink, hairline, node_background, primary_button, quiet_ink, tabular, text_width, tooltip, untested_color};
use super::widgets::{Pressable as _, RaisedButton as _};
use crate::assets::AppIcon;
use crate::model::Model;

const STATUS_HEIGHT: f32 = 36.;
const FACT_HEIGHT: f32 = 30.;
const FACT_TEXT: f32 = 13.;
const LABEL_WIDTH: f32 = 112.;
const DOT: f32 = 7.;
const DOT_GAP: f32 = 9.;
const CONTENT_X: f32 = 14.;
const LABEL_GAP: f32 = 8.;
pub(super) const NARROW: f32 = 380.;
pub(super) const FIGURE_NARROW: f32 = 13.;
pub(super) const FIGURE_WIDE: f32 = 15.;
const COPY_REPORT: &str = "diagnostics-copy";

pub struct DiagnosticsView {
    model: Entity<Model>,
    diagnosis: Option<Followed<Diagnosis>>,
    details: Option<Followed<Details>>,
    expanded: Vec<&'static str>,
    include_core_log: bool,
}

impl DiagnosticsView {
    pub fn new(model: Entity<Model>) -> Self {
        Self { model, diagnosis: None, details: None, expanded: Vec::new(), include_core_log: true }
    }

    fn diagnosis(&self) -> Diagnosis {
        self.diagnosis.as_ref().map(|live| live.get().clone()).unwrap_or_default()
    }

    fn details(&self) -> Details {
        self.details.as_ref().map(|live| live.get().clone()).unwrap_or_default()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.diagnosis().checking {
            self.start(Model::read_network, cx);
        }
    }

    fn start(&mut self, run: fn(&Model, Diagnosis) -> Live<Diagnosis>, cx: &mut Context<Self>) {
        let (diagnosis, details) = {
            let model = self.model.read(cx);
            (run(model, self.diagnosis()), model.network_details(self.details()))
        };
        self.diagnosis = Some(Followed::new(diagnosis, cx));
        self.details = Some(Followed::new(details, cx));
        cx.notify();
    }

    fn toggle_check(&mut self, cx: &mut Context<Self>) {
        match &self.diagnosis {
            Some(live) if live.get().checking => live.stop(),
            _ => self.start(Model::check_network, cx),
        }
        cx.notify();
    }

    fn report(&self) -> String {
        full_report(&self.diagnosis(), &self.details(), env!("CARGO_PKG_VERSION"))
    }

    fn export(&self, cx: &mut Context<Self>) {
        let export = Export {
            report: self.report(),
            details: self.details(),
            app_logs: paths::log_dir(),
            helper_logs: installer::installed_logs(),
            recent_core_log: self.include_core_log.then(|| self.model.read(cx).recent_core_output()),
        };
        let name = format!("monobox-diagnostics-{}.zip", format::file_stamp(format::now_ms()));
        let path = cx.prompt_for_new_path(&paths::downloads(), Some(&name));
        let model = self.model.clone();
        cx.spawn(async move |_, cx| {
            let result = match crate::model::dialog_answer(path, cx).await {
                Ok(Some(path)) => cx.background_spawn(async move { export.write(&path) }).await.map_err(app_state::Error::from),
                Ok(None) => return,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                model.update(cx, |m, cx| m.show_error("导出", error, cx));
            }
        })
        .detach();
    }

    fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.include_core_log = true;
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let toggle = {
                let view = view.clone();
                move |on: &bool, window: &mut Window, cx: &mut App| {
                    view.update(cx, |this, _| this.include_core_log = *on);
                    window.refresh();
                }
            };
            let export = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    window.close_dialog(cx);
                    view.update(cx, |this, cx| this.export(cx));
                }
            };
            let cancel = |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| window.close_dialog(cx);
            let theme = cx.theme();
            dialog
                .title("导出网络诊断")
                .w(px(440.))
                .margin_top(centered_top(window, ALERT_HEIGHT))
                .entrance(DialogEntrance::FadeSlide)
                .child(
                    group(theme).id("diagnostics-export-dialog").role(Role::Group).aria_label("导出网络诊断").child(
                        h_flex()
                            .h(px(44.))
                            .px(px(CONTENT_X))
                            .gap_3()
                            .child(Checkbox::new("export-core-log").label("核心日志").checked(view.read(cx).include_core_log).on_click(toggle).flex_1())
                            .child(div().flex_shrink_0().text_xs().text_color(quiet_ink(theme)).child("包含访问过的域名")),
                    ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(action_button("export-cancel", cx).label("取消").on_click(cancel))
                        .child(primary_button("export-confirm").label("导出").on_click(export)),
                )
        });
    }

    fn actions(&self, checking: bool, ready: bool, cx: &Context<Self>) -> Div {
        let (icon, label) = if checking { (AppIcon::Stop, "停止") } else { (AppIcon::Play, "开始检测") };
        h_flex()
            .pt_1()
            .gap_2()
            .child(
                primary_button("diagnostics-run")
                    .w(px(RUN_BUTTON_WIDTH))
                    .icon(Icon::new(icon))
                    .label(label)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_check(cx))),
            )
            .child(div().flex_1())
            .child(
                action_button(COPY_REPORT, cx)
                    .icon(copy_icon(COPY_REPORT, cx))
                    .label("复制")
                    .disabled_raised(!ready)
                    .on_click(cx.listener(|this, _, _, cx| copy(COPY_REPORT, this.report(), cx))),
            )
            .child(
                action_button("diagnostics-export", cx)
                    .icon(Icon::new(AppIcon::Export))
                    .label("导出…")
                    .disabled_raised(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.open_export(window, cx))),
            )
    }

    fn section(&self, section: &Section, ready: bool, theme: &Theme, cx: &Context<Self>) -> Div {
        let file = section.file;
        let open = self.expanded.contains(&file);
        let toggle = cx.listener(move |this, _, _, cx| {
            match this.expanded.iter().position(|open| *open == file) {
                Some(index) => drop(this.expanded.remove(index)),
                None => this.expanded.push(file),
            }
            cx.notify();
        });
        let header = h_flex()
            .id(SharedString::from(format!("diagnostics-section-{file}")))
            .test_support()
            .role(Role::Button)
            .aria_label(section.title)
            .aria_expanded(open)
            .h(px(STATUS_HEIGHT))
            .px(px(CONTENT_X))
            .gap_2()
            .rounded(px(CONTROL_RADIUS))
            .pressable_row(theme)
            .cursor_pointer()
            .on_click(toggle)
            .child(Icon::new(if open { AppIcon::CaretDown } else { AppIcon::CaretRight }).size(px(12.)).text_color(quiet_ink(theme)))
            .child(div().flex_1().min_w_0().text_size(px(13.)).child(section.title))
            .when(open && ready, |el| el.child(copy_button(format!("copy-section-{file}"), section.text.clone(), cx).tooltip("复制").accessibility_label(format!("复制 {}", section.title))));
        v_flex().child(header).when(open, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!("diagnostics-text-{file}")))
                    .mx(px(10.))
                    .mb_1()
                    .px_3()
                    .py_2p5()
                    .rounded(px(8.))
                    .bg(node_background(theme))
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(11.))
                    .line_height(px(17.))
                    .whitespace_nowrap()
                    .child(if ready { section.text.clone().into_any_element() } else { Spinner::new().color(theme.muted_foreground).with_size(px(13.)).into_any_element() }),
            )
        })
    }
}

fn heading(title: &'static str, theme: &Theme) -> Div {
    div().pt_5().pb_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(quiet_ink(theme)).child(title)
}

fn blank<const N: usize>(labels: [&str; N]) -> Vec<Row> {
    labels.map(|label| Row { label: label.into(), value: String::new(), grade: None }).to_vec()
}

fn row(id: String, row: &Row, status: bool, window: &Window, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let hover = SharedString::from(id.clone());
    let label = if status {
        h_flex()
            .gap(px(DOT_GAP))
            .child(dot(row.grade.map_or(untested_color(theme), grade_color)).size(px(DOT)))
            .child(div().font_weight(FontWeight::MEDIUM).child(row.label.clone()))
    } else {
        div().text_color(quiet_ink(theme)).truncate().child(row.label.clone())
    };
    let cut = !status && text_width(&row.label, FACT_TEXT, FontWeight::NORMAL, window) > LABEL_WIDTH - LABEL_GAP;
    let abnormal = row.grade.filter(|grade| *grade != Grade::Good);
    let absent = matches!(row.value.as_str(), "" | "—");
    h_flex()
        .id(hover.clone())
        .group(hover.clone())
        .min_h(px(if status { STATUS_HEIGHT } else { FACT_HEIGHT }))
        .px(px(CONTENT_X))
        .text_size(px(FACT_TEXT))
        .hover(|s| s.bg(super::widgets::control_hover(theme)))
        .child(
            label
                .id(SharedString::from(format!("label-{id}")))
                .test_support()
                .w(px(LABEL_WIDTH))
                .pr(px(LABEL_GAP))
                .flex_shrink_0()
                .when(cut, |el| el.tooltip(tooltip(row.label.clone()))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py_1()
                .when(absent, |el| el.text_color(quiet_ink(theme)))
                .when_some(abnormal, |el, grade| el.text_color(grade_ink(grade, theme)).font_weight(FontWeight::MEDIUM))
                .child(row.value.clone()),
        )
        .when(!absent, |el| {
            let key = format!("copy-{id}");
            el.child(
                div()
                    .flex_shrink_0()
                    .opacity(0.)
                    .group_hover(hover, |s| s.opacity(1.))
                    .child(copy_button(key, row.value.clone(), cx).tooltip("复制").accessibility_label(format!("复制 {}", row.label))),
            )
        })
}

pub(super) fn rows(prefix: &'static str, items: &[Row], status: bool, window: &Window, cx: &App) -> Div {
    group(cx.theme()).py_1().children(items.iter().enumerate().map(|(i, item)| row(format!("{prefix}-{i}"), item, status, window, cx)))
}

pub(super) fn figure(title: SharedString, separated: bool, size: f32, theme: &Theme, value: impl FnOnce(Div) -> Div) -> Stateful<Div> {
    let line = div().h(px(20.)).flex().items_center().text_size(px(size)).font_weight(FontWeight::SEMIBOLD).font_features(tabular());
    v_flex()
        .id(SharedString::from(format!("figure-{title}")))
        .role(Role::Group)
        .aria_label(title.clone())
        .flex_1()
        .min_w_0()
        .px(px(CONTENT_X))
        .gap_0p5()
        .whitespace_nowrap()
        .when(separated, |el| el.border_l_1().border_color(hairline(theme)))
        .child(div().text_xs().text_color(quiet_ink(theme)).child(title))
        .child(value(line))
}

pub(super) fn figure_ink(grade: Option<Grade>, measured: bool, theme: &Theme) -> Hsla {
    match grade {
        Some(grade) => grade_ink(grade, theme),
        None if measured => theme.foreground,
        None => quiet_ink(theme),
    }
}

fn check_figure(check: Check, diagnosis: &Diagnosis, size: f32, theme: &Theme) -> Stateful<Div> {
    let outcome = diagnosis.checks.get(check);
    figure(check.title().into(), check != Check::ALL[0], size, theme, |value| {
        if diagnosis.checks.current == Some(check) {
            return value.child(Spinner::new().color(theme.muted_foreground).with_size(px(13.)));
        }
        let grade = outcome.and_then(|outcome| check.grade(outcome));
        let measured = outcome.is_some_and(|outcome| outcome.delay().is_some());
        value.text_color(figure_ink(grade, measured, theme)).child(outcome.map_or_else(|| "—".to_owned(), Outcome::text))
    })
}

impl Render for DiagnosticsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (diagnosis, details) = (self.diagnosis(), self.details());
        let (status, network, monobox) = match &diagnosis.reading {
            Some(reading) => (reading.status(), reading.network(), reading.monobox()),
            None => (blank(["系统代理", "公网出口", "DNS"]), blank(["网卡", "IPv4", "IPv6", "网关", "DNS"]), blank(["核心", "代理端口", "虚拟网卡"])),
        };
        let size = if drawer::content_width(window) < NARROW { FIGURE_NARROW } else { FIGURE_WIDE };
        let ready = diagnosis.reading.is_some() && !details.sections.is_empty();
        let sections = if details.sections.is_empty() { Section::pending() } else { details.sections };
        v_flex()
            .id("network-diagnostics")
            .child(self.actions(diagnosis.checking, ready, cx))
            .child(rows("status", &status, true, window, cx).mt_5())
            .child(heading("连通性", theme))
            .child(group(theme).py_2p5().child(h_flex().children(Check::ALL.map(|check| check_figure(check, &diagnosis, size, theme)))))
            .child(heading("当前网络", theme))
            .child(rows("network", &network, false, window, cx))
            .child(heading("MonoBox", theme))
            .child(rows("monobox", &monobox, false, window, cx))
            .child(heading("高级信息", theme))
            .child(group(theme).py_1().children(sections.iter().map(|section| self.section(section, ready, theme, cx))))
    }
}

#[cfg(test)]
mod tests {
    use app_state::diagnostics::{MonoBox, Reading, System};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn open(ui: &Ui, cx: &mut TestAppContext) -> Entity<DiagnosticsView> {
        ui.show(Page::Tools, cx);
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click("open-network-diagnostics", cx);
        });
        let tools = ui.view.read_with(cx, |view, _| view.tools.clone());
        tools.read_with(cx, |tools, _| tools.diagnostics.clone())
    }

    fn load(view: &Entity<DiagnosticsView>, cx: &mut TestAppContext) {
        view.update(cx, |view, cx| {
            let reading = Reading { at: 1, monobox: MonoBox::default(), system: System::default() };
            let sections = Section::pending().into_iter().map(|section| Section { text: format!("{} text", section.file), ..section }).collect();
            let model = view.model.read(cx);
            let diagnosis = model.read_network(Diagnosis { reading: Some(reading), ..Default::default() });
            let details = model.network_details(Details { os: "test".into(), sections });
            view.diagnosis = Some(Followed::new(diagnosis, cx));
            view.details = Some(Followed::new(details, cx));
            cx.notify();
        });
    }

    fn click(ui: &Ui, id: &'static str, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
    }

    #[gpui_kit::test]
    async fn copying_and_exporting_wait_for_everything_they_include(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        click(&ui, COPY_REPORT, cx);
        click(&ui, "diagnostics-export", cx);
        assert!(!ui.has_dialog(cx));
        assert!(cx.read_from_clipboard().is_none());

        load(&view, cx);
        click(&ui, COPY_REPORT, cx);
        let report = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
        assert!(report.contains("公网出口: 无") && report.contains("===== 路由表 =====\nroutes text"), "{report}");
        click(&ui, "diagnostics-export", cx);
        assert!(ui.has_dialog(cx));
    }

    #[gpui_kit::test]
    async fn the_core_log_is_offered_again_on_each_export(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        load(&view, cx);
        let included = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.include_core_log);
        click(&ui, "diagnostics-export", cx);
        ui.has_dialog(cx);
        click(&ui, "export-core-log", cx);
        assert!(!included(cx));
        click(&ui, "export-cancel", cx);
        assert!(!ui.has_dialog(cx));
        click(&ui, "diagnostics-export", cx);
        assert!(ui.has_dialog(cx) && included(cx));
    }

    #[gpui_kit::test]
    async fn reopening_keeps_the_running_check_and_the_open_sections(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        load(&view, cx);
        view.update(cx, |view, _| view.expanded.push("routes"));
        click(&ui, "diagnostics-run", cx);
        let checking = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.diagnosis().checking);
        assert!(checking(cx));
        ui.act(cx, |window, cx| window.close_sheet(cx));
        assert_eq!(open(&ui, cx), view);
        assert!(checking(cx));
        assert_eq!(view.read_with(cx, |view, _| view.expanded.clone()), ["routes"]);
        click(&ui, "diagnostics-run", cx);
        assert!(!checking(cx));
        assert!(view.read_with(cx, |view, _| view.diagnosis().reading.is_some()));
    }
}

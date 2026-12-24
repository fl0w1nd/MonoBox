use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use app_state::format;
use app_state::profiles::{self, DEFAULT_INTERVAL_MINUTES, Edit, MIN_INTERVAL_MINUTES, Profile, ProfileId, RemoteSettings};
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Editor, EditorState, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render,
    Role, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px,
};

use super::details::{self, Details};
use super::widgets::RaisedButton as _;
use super::widgets::{
    ALERT_HEIGHT, DIALOG_CHROME, Segmented, TactileSwitch, action_button, centered_top, measure, primary_button,
    text_input, tooltip,
};
use crate::assets::AppIcon;
use crate::model::{Model, NewKind, NewProfile};

const LABEL_WIDTH: f32 = 76.;

pub fn open_new(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ProfileForm::new(model, None, window, cx));
    open_form(form, "新建配置", window, cx);
}

pub fn open_edit(model: Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut App) {
    let Some(profile) = model.read(cx).profile(id).cloned() else { return };
    let form = cx.new(|cx| ProfileForm::new(model, Some(profile), window, cx));
    open_form(form, "编辑配置", window, cx);
}

fn open_form(form: Entity<ProfileForm>, title: &'static str, window: &mut Window, cx: &mut App) {
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let name = form.read(cx).name.clone();
            name.focus_handle(cx).focus(window, cx);
        }
        let submit = form.clone();
        let top = centered_top(window, form.read(cx).height.get() + DIALOG_CHROME);
        dialog
            .title(title)
            .w(px(480.))
            .margin_top(top)
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(false)
            .child(form.clone())
            .on_ok(move |_, window, cx| {
                submit.update(cx, |form, cx| form.submit(window, cx));
                false
            })
    });
}

pub fn open_content(model: Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut App) {
    let content = match model.read(cx).read_profile(id) {
        Ok(content) => content,
        Err(error) => {
            model.update(cx, |m, cx| m.show_error(if m.profile(id).is_some_and(|p| p.editable()) { "编辑内容" } else { "查看内容" }, error, cx));
            return;
        }
    };
    let Some(profile) = model.read(cx).profile(id).cloned() else { return };
    let readonly = !profile.editable();
    let editor = cx.new(|cx| ContentEditor::new(model, id, content, readonly, window, cx));
    let viewport = window.viewport_size();
    let width = (viewport.width - px(120.)).min(px(980.));
    let height = (viewport.height - px(260.)).max(px(240.));
    editor.update(cx, |e, _| {
        e.height = height;
        e.measured.set(f32::from(height) + 44.);
    });
    let title = profile.name.clone();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let state = editor.read(cx).editor.clone();
            state.focus_handle(cx).focus(window, cx);
        }
        let top = centered_top(window, editor.read(cx).measured.get() + DIALOG_CHROME);
        dialog
            .title(title.clone())
            .w(width)
            .margin_top(top)
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(false)
            .child(editor.clone())
            .on_ok(|_, _, _| false)
            .on_cancel({
                let editor = editor.clone();
                move |_, window, cx| {
                    editor.update(cx, |e, cx| e.close(window, cx));
                    false
                }
            })
    });
}

fn confirm_discard(window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, |alert, window, _| {
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title("放弃未保存的修改？")
            .ok_text("放弃修改")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("继续编辑")
            .on_ok(|_, window, cx| {
                window.close_dialog(cx);
                true
            })
    });
}

pub fn confirm_remove(model: Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut App) {
    let Some(name) = model.read(cx).profile(id).map(|p| p.name.clone()) else { return };
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title(format!("删除“{name}”？"))
            .description("配置文件会一起删除，不能撤销")
            .ok_text("删除")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| {
                    if let Err(error) = m.remove(id, cx) {
                        m.show_error("删除", error, cx);
                    }
                });
                true
            })
    });
}

fn field(label: &'static str, control: impl IntoElement, cx: &App) -> impl IntoElement {
    h_flex()
        .min_h(px(32.))
        .gap_3()
        .child(div().w(px(LABEL_WIDTH)).flex_shrink_0().text_sm().text_color(cx.theme().muted_foreground).child(label))
        .child(div().flex_1().min_w_0().child(control))
}

pub struct ProfileForm {
    model: Entity<Model>,
    editing: Option<Profile>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    interval: Entity<InputState>,
    remote: bool,
    from_file: bool,
    file: Option<PathBuf>,
    auto_update: bool,
    error: Option<SharedString>,
    missing_url: bool,
    missing_file: bool,
    busy: bool,
    task: Option<Task<()>>,
    height: Rc<Cell<f32>>,
// gpui-component occludes the dialog focus target with the panel's hitbox.
    blank_focus: FocusHandle,
}

impl ProfileForm {
    fn new(model: Entity<Model>, editing: Option<Profile>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let remote = editing.as_ref().and_then(|p| p.remote().cloned());
        let name_value = editing.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        let placeholder = if editing.is_some() { "必填" } else { "名称（可选）" };
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(name_value));
        let url_value = remote.as_ref().map(|r| r.url.clone()).unwrap_or_default();
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://…").default_value(url_value));
        let interval_value = remote.as_ref().map_or(DEFAULT_INTERVAL_MINUTES, |r| r.interval()).to_string();
        let interval = cx.new(|cx| InputState::new(window, cx).default_value(interval_value));
        for input in [&name, &url, &interval] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.error.is_some() {
                    this.error = None;
                    cx.notify();
                }
            })
            .detach();
        }
        cx.subscribe(&url, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.missing_url = false;
                cx.notify();
            }
        })
        .detach();
        let initial_height = match (editing.is_some(), remote.is_some()) {
            (false, _) => 172.,
            (true, false) => 128.,
            (true, true) => 304.,
        };
        Self {
            model,
            editing,
            name,
            url,
            interval,
            remote: remote.is_some(),
            from_file: false,
            file: None,
            auto_update: remote.as_ref().is_none_or(|r| r.auto_update),
            error: None,
            missing_url: false,
            missing_file: false,
            busy: false,
            task: None,
            height: Rc::new(Cell::new(initial_height)),
            blank_focus: cx.focus_handle(),
        }
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("选择".into()) });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut paths = match crate::model::dialog_answer(paths, cx).await {
                Ok(Some(paths)) => paths,
                Ok(None) => return,
                Err(error) => {
                    tracing::warn!(%error, "choosing a profile file");
                    this.update(cx, |this, cx| this.show_error(format!("选择文件失败：{}", error.text()).into(), cx)).ok();
                    return;
                }
            };
            let Some(path) = paths.pop() else { return };
            this.update(cx, |this, cx| {
                this.file = Some(path);
                this.missing_file = false;
                this.error = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn interval_minutes(&self, cx: &App) -> Result<u32, SharedString> {
        let text = self.interval.read(cx).value();
        if text.trim().is_empty() {
            return Ok(0);
        }
        text.trim().parse().map_err(|_| SharedString::from("更新间隔无效"))
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name.read(cx).value().to_string();
        let url = self.url.read(cx).value().trim().to_owned();
        let interval = match self.interval_minutes(cx) {
            Ok(minutes) => minutes,
            Err(error) if self.remote => return self.show_error(error, cx),
            Err(_) => DEFAULT_INTERVAL_MINUTES,
        };
        if self.remote && url.is_empty() {
            self.missing_url = true;
            cx.notify();
            return;
        }

        let settings = RemoteSettings { url, auto_update: self.auto_update, interval_minutes: interval };
        let task = if let Some(opened) = &self.editing {
            let (id, edit) = (opened.id, Edit::changes(opened, name, Some(settings)));
            let task = self.model.update(cx, |m, cx| m.edit(id, edit, cx));
            cx.spawn(async move |_, _| task.await.map(drop))
        } else {
            let kind = match (self.remote, self.from_file, self.file.clone()) {
                (true, _, _) => NewKind::Remote(settings),
                (false, true, Some(path)) => NewKind::File(path),
                (false, true, None) => {
                    self.missing_file = true;
                    cx.notify();
                    return;
                }
                (false, false, _) => NewKind::Default,
            };
            let task = self.model.update(cx, |m, cx| m.create(NewProfile { name, kind }, cx));
            cx.spawn(async move |_, _| task.await.map(drop))
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => window.close_dialog(cx),
                    Err(error) => this.show_error(error.text().into(), cx),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn show_error(&mut self, error: SharedString, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    fn type_field(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.editing.is_some() {
            let text = if self.remote { "远程" } else { "本地" };
            return field("类型", div().text_sm().child(text), cx).into_any_element();
        }
        let this = cx.entity();
        let control = Segmented::new("profile-type", ["本地", "远程"], usize::from(self.remote), move |index, _, cx| {
            this.update(cx, |form, cx| {
                form.remote = *index == 1;
                form.error = None;
                cx.notify();
            })
        });
        field("类型", h_flex().child(control), cx).into_any_element()
    }

    fn local_fields(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.editing.is_some() {
            return Vec::new();
        }
        let this = cx.entity();
        let content = Segmented::new("profile-content", ["新建", "从文件导入"], usize::from(self.from_file), move |index, _, cx| {
            this.update(cx, |form, cx| {
                form.from_file = *index == 1;
                form.error = None;
                cx.notify();
            })
        });
        let mut fields = vec![field("内容", h_flex().child(content), cx).into_any_element()];
        if self.from_file {
            let this = cx.entity();
            let file_name = self.file.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            let choose = action_button("choose-file", cx)
                .icon(Icon::new(AppIcon::ChooseFile))
                .label(if file_name.is_some() { "更换…" } else { "选择文件…" })
                .on_click(move |_, window, cx| this.update(cx, |form, cx| form.choose_file(window, cx)));
            let mono = cx.theme().mono_font_family.clone();
            let control = h_flex()
                .gap_2()
                .child(choose)
                .children(file_name.map(|n| div().flex_1().min_w_0().truncate().text_sm().font_family(mono).child(n)));
            let control = v_flex().gap_1().child(control).children(self.missing_file.then(|| {
                div().text_xs().text_color(cx.theme().danger).child("缺少文件")
            }));
            fields.push(field("文件", control, cx).into_any_element());
        }
        fields
    }

    fn remote_fields(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let this = cx.entity();
        let switch = TactileSwitch::new("auto-update")
            .checked(self.auto_update)
            .accessibility_label("自动更新")
            .on_click(move |on, _, cx| {
                this.update(cx, |form, cx| {
                    form.auto_update = *on;
                    cx.notify();
                })
            });
        let muted = cx.theme().muted_foreground;
        let interval = h_flex()
            .gap_2()
            .child(div().w(px(84.)).child(text_input(&self.interval, cx).aria_label("更新间隔").disabled(!self.auto_update)))
            .child(div().text_sm().text_color(muted).child(format!("分钟（最少 {MIN_INTERVAL_MINUTES}）")));
        let mut fields = vec![
            field("URL", v_flex().gap_1().child(text_input(&self.url, cx).aria_label("URL")).children(self.missing_url.then(|| {
                div().text_xs().text_color(cx.theme().danger).child("缺少 URL")
            })), cx).into_any_element(),
            field("自动更新", h_flex().child(switch), cx).into_any_element(),
            field("更新间隔", interval, cx).into_any_element(),
        ];
        let status = self.editing.as_ref().and_then(|opened| {
            let m = self.model.read(cx);
            let at = m.profile(opened.id)?.remote()?.last_updated;
            Some((at, m.updates.error(opened.id).cloned()))
        });
        if let Some((at, failure)) = status {
            let text = format!("{}（{}）", format::ago(format::now_ms() - at), format::date_time(at));
            fields.push(field("上次更新", div().text_sm().child(text), cx).into_any_element());
            if let Some(failure) = failure {
                let text = format!("{} 更新失败：{}", format::date_time(failure.at), failure.error.text());
                fields.push(field("", div().text_xs().text_color(cx.theme().danger).child(text), cx).into_any_element());
            }
        }
        fields
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let save = primary_button("profile-save")
            .label(match (&self.editing, self.busy) {
                (Some(_), _) => "保存",
                (None, true) if self.remote => "下载中…",
                (None, _) => "创建",
            })
            .loading(self.busy)
            .disabled_raised(self.busy)
            .on_click(move |_, window, cx| this.update(cx, |form, cx| form.submit(window, cx)));
        let cancel = action_button("profile-cancel", cx).label("取消").on_click(|_, window, cx| window.close_dialog(cx));
        let content = self.editing.as_ref().map(|opened| {
            let (model, id) = (self.model.clone(), opened.id);
            action_button("profile-content", cx)
                .icon(Icon::new(AppIcon::Braces))
                .label(if self.remote { "查看内容…" } else { "编辑内容…" })
                .on_click(move |_, window, cx| open_content(model.clone(), id, window, cx))
        });
        h_flex().pt_2().gap_2().children(content).child(div().flex_1()).child(cancel).child(save)
    }
}

impl Render for ProfileForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let specific = if self.remote { self.remote_fields(cx) } else { self.local_fields(cx) };
        let error = self.error.clone().map(|error| {
            h_flex()
                .gap_2()
                .items_start()
                .p_2()
                .rounded(px(super::widgets::CONTROL_RADIUS))
                .bg(super::widgets::alert_fill(cx.theme().danger))
                .text_xs()
                .text_color(cx.theme().danger)
                .child(Icon::new(AppIcon::XCircle).size(px(14.)))
                .child(div().flex_1().min_w_0().child(error))
        });
        v_flex()
            .track_focus(&self.blank_focus)
            .relative()
            .py(px(super::widgets::FOCUS_RING_ROOM))
            .gap_3()
            .child(measure(self.height.clone()))
            .child(field("名称", text_input(&self.name, cx).aria_label("名称"), cx))
            .child(self.type_field(cx))
            .children(specific)
            .children(error)
            .child(self.footer(cx))
    }
}

pub struct ContentEditor {
    model: Entity<Model>,
    id: ProfileId,
    editor: Entity<EditorState>,
    readonly: bool,
    original: String,
    problem: Option<SharedString>,
    validation: Option<Task<()>>,
    validating: bool,
    busy: bool,
    height: gpui_kit::Pixels,
    measured: Rc<Cell<f32>>,
    task: Option<Task<()>>,
}

impl ContentEditor {
    fn new(model: Entity<Model>, id: ProfileId, content: String, readonly: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| EditorState::new(window, cx).language("json").default_value(content.clone()));
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.validate(cx);
                cx.notify();
            }
        })
        .detach();
        let mut this = Self { model, id, editor, readonly, original: content, problem: None, validation: None, validating: true, busy: false, height: px(400.), measured: Rc::new(Cell::new(440.)), task: None };
        this.validate(cx);
        this
    }

    fn validate(&mut self, cx: &mut Context<Self>) {
        self.validating = true;
        let text = self.editor.read(cx).value();
        self.validation = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            let problem = cx.background_executor().spawn(async move { profiles::problem(&text) }).await;
            this.update(cx, |this, cx| {
                this.problem = problem.map(Into::into);
                this.validating = false;
                cx.notify();
            }).ok();
        }));
    }

    fn changed(&self, cx: &App) -> bool {
        self.editor.read(cx).value().as_ref() != self.original
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.readonly || !self.changed(cx) {
            window.close_dialog(cx);
        } else {
            confirm_discard(window, cx);
        }
    }

    fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.readonly {
            return;
        }
        let text = self.editor.read(cx).value();
        match profiles::pretty(&text) {
            Ok(pretty) => self.editor.update(cx, |e, cx| e.set_value(pretty, window, cx)),
            Err(error) => self.problem = Some(error.to_string().into()),
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.readonly {
            return;
        }
        let content = self.editor.read(cx).value().to_string();
        let task = self.model.update(cx, |m, cx| m.save_content(self.id, content, cx));
        self.busy = true;
        cx.notify();
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => window.close_dialog(cx),
                    Err(error) => show_save_failure(error, window, cx),
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

fn show_save_failure(error: app_state::Error, window: &mut Window, cx: &mut App) {
    let error = [error.summary(), error.detail().map(str::to_owned)].into_iter().flatten().collect::<Vec<_>>().join("\n");
    window.open_alert_dialog(cx, move |alert, window, _| {
        alert
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title("保存失败")
            .child(error.clone())
            .ok_text("确定")
    });
}

impl Render for ContentEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let focused = self.editor.read(cx).focus_handle(cx).contains_focused(window, cx);
        let changed = self.changed(cx);
        let (status_icon, status_color, status): (AppIcon, _, SharedString) = match &self.problem {
            _ if self.validating => (AppIcon::Info, theme.muted_foreground, "解析中…".into()),
            Some(problem) => (AppIcon::Warning, theme.danger, problem.clone()),
            None if self.readonly => {
                let kind = self.model.read(cx).profile(self.id).map(format::profile_kind).unwrap_or_default();
                (AppIcon::Info, theme.muted_foreground, format!("{kind} · 只读").into())
            },
            None => (AppIcon::CheckCircle, theme.success, if changed { "格式正确，尚未保存".into() } else { "格式正确".into() }),
        };
        let this = cx.entity();
        let format_button = (!self.readonly).then(|| {
            let this = this.clone();
            action_button("content-format", cx)
                .label("格式化")
                .tooltip("格式化，不保留注释")
                .disabled_raised(self.busy || self.validating || self.problem.is_some())
                .on_click(move |_, window, cx| this.update(cx, |e, cx| e.format(window, cx)))
        });
        let save = (!self.readonly).then(|| {
            let this = this.clone();
            primary_button("content-save")
                .label("保存")
                .loading(self.busy)
                .disabled_raised(self.busy || self.validating || !changed || self.problem.is_some())
                .on_click(move |_, window, cx| this.update(cx, |e, cx| e.save(window, cx)))
        });
        let close = {
            let this = this.clone();
            action_button("content-close", cx)
                .label(if self.readonly { "关闭" } else { "取消" })
                .disabled_raised(self.busy)
                .on_click(move |_, window, cx| this.update(cx, |e, cx| e.close(window, cx)))
        };
        let full = self.problem.clone().filter(|_| !self.validating);
        let details = full.clone().map(|problem| {
            let details = Details { title: "解析失败".into(), reason: problem, log: None, logs: None };
            let model = self.model.clone();
            action_button("content-problem", cx).label("详情").on_click(move |_, window, cx| details::open(model.clone(), details.clone(), window, cx))
        });
        v_flex()
            .relative()
            .gap_3()
            .child(measure(self.measured.clone()))
            .child(
                div()
                    .h(self.height)
                    .rounded(px(super::widgets::TILE_RADIUS))
                    .border_1()
                    .border_color(if focused { theme.ring } else { super::widgets::frame_border(&theme) })
                    .overflow_hidden()
                    .child(Editor::new(&self.editor).h_full().bordered(false).readonly(self.readonly || self.busy).aria_label("配置内容")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_shrink_0().text_color(status_color).child(Icon::new(status_icon).size(px(14.))))
                    .child(
                        div()
                            .id("content-status")
                            .role(Role::Status)
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(status_color)
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .when_some(full, |el, problem| el.tooltip(tooltip(problem)))
                            .child(status),
                    )
                    .children(details)
                    .children(format_button)
                    .child(close)
                    .children(save),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::test_ui::Ui;

    async fn editor(cx: &mut TestAppContext) -> Ui {
        let ui = Ui::open(cx).await;
        let (model, profile) = (ui.fixture.model.clone(), ui.fixture.profile);
        ui.act(cx, |window, cx| open_content(model, profile, window, cx));
        assert!(ui.has_dialog(cx));
        ui
    }

    fn stored(ui: &Ui, cx: &TestAppContext) -> String {
        ui.fixture.model.read_with(cx, |model, _| model.read_profile(ui.fixture.profile).unwrap())
    }

    #[gpui_kit::test]
    async fn an_unchanged_editor_closes_on_escape(cx: &mut TestAppContext) {
        let ui = editor(cx).await;
        ui.press("escape", cx);
        assert!(!ui.has_dialog(cx));
    }

    #[gpui_kit::test]
    async fn a_changed_editor_closes_only_after_the_changes_are_discarded(cx: &mut TestAppContext) {
        let ui = editor(cx).await;
        let saved = stored(&ui, cx);
        ui.input("x", cx);
        for leave in ["escape", "enter"] {
            ui.press("escape", cx);
            ui.press(leave, cx);
            assert!(ui.has_dialog(cx));
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                assert!(window.find("content-close").visible() && window.try_find("ok").is_none());
            });
        }
        ui.press("escape", cx);
        assert!(ui.has_dialog(cx));
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click("ok", cx);
        });
        assert!(!ui.has_dialog(cx));
        assert_eq!(stored(&ui, cx), saved);
    }
}

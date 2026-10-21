//! The profiles page's dialogs, after sing-box for Apple's: new / edit (`NewProfileView`,
//! `EditProfileView`), the content editor (`EditProfileContentView`) and the delete confirmation.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use app_state::format;
use app_state::profiles::{self, DEFAULT_INTERVAL_MINUTES, MIN_INTERVAL_MINUTES, ProfileId, Remote, Source};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, FontWeight, IntoElement, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Task, Window, div, px,
};

use super::widgets::{ALERT_HEIGHT, AnyIcon, DIALOG_CHROME, Segmented, centered_top, measure};
use crate::assets::AppIcon;
use crate::model::{Model, NewKind, NewProfile};

const LABEL_WIDTH: f32 = 76.;

/// Opens the new-profile dialog.
pub fn open_new(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ProfileForm::new(model, None, window, cx));
    open_form(form, "新建配置", window, cx);
}

/// Opens the edit dialog of a profile (not the built-in one).
pub fn open_edit(model: Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ProfileForm::new(model, Some(id), window, cx));
    open_form(form, "编辑配置", window, cx);
}

fn open_form(form: Entity<ProfileForm>, title: &'static str, window: &mut Window, cx: &mut App) {
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let name = form.read(cx).name.clone();
            name.focus_handle(cx).focus(window, cx);
        }
        // Return in a field confirms the dialog: submit, and stay open until that succeeds.
        let submit = form.clone();
        let top = centered_top(window, form.read(cx).height.get() + DIALOG_CHROME);
        dialog.title(title).w(px(480.)).margin_top(top).overlay_closable(false).child(form.clone()).on_ok(move |_, window, cx| {
            submit.update(cx, |form, cx| form.submit(window, cx));
            false
        })
    });
}

/// Opens a profile's content: editable for a local profile, read-only for a remote or the
/// built-in one.
pub fn open_content(model: Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut App) {
    let content = match model.read(cx).read_profile(id) {
        Ok(content) => content,
        Err(error) => {
            model.update(cx, |m, cx| m.show_error(error, cx));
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
        // The status line under the editor.
        e.measured.set(f32::from(height) + 44.);
    });
    let title: SharedString = format!("{}{}", profile.name, if readonly { "（只读）" } else { "" }).into();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let state = editor.read(cx).editor.clone();
            state.focus_handle(cx).focus(window, cx);
        }
        // Return is a new line here, never "OK".
        let top = centered_top(window, editor.read(cx).measured.get() + DIALOG_CHROME);
        dialog.title(title.clone()).w(width).margin_top(top).overlay_closable(false).child(editor.clone()).on_ok(|_, _, _| false)
    });
}

/// Asks before removing a profile and its file.
pub fn confirm_remove(model: Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut App) {
    let Some(name) = model.read(cx).profile(id).map(|p| p.name.clone()) else { return };
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .title(format!("删除“{name}”？"))
            .description("配置文件会一起删除，不能撤销。")
            .ok_text("删除")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.remove(id, cx));
                true
            })
    });
}

/// A label on the left, its control on the right.
fn field(label: &'static str, control: impl IntoElement, cx: &App) -> impl IntoElement {
    h_flex()
        .min_h(px(32.))
        .gap_3()
        .child(div().w(px(LABEL_WIDTH)).flex_shrink_0().text_sm().text_color(cx.theme().muted_foreground).child(label))
        .child(div().flex_1().min_w_0().child(control))
}

/// New or edit: name and type; a local one starts blank or from a file, a remote one has its
/// URL and automatic updates.
pub struct ProfileForm {
    model: Entity<Model>,
    /// `None` while creating.
    editing: Option<ProfileId>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    interval: Entity<InputState>,
    remote: bool,
    from_file: bool,
    file: Option<PathBuf>,
    auto_update: bool,
    error: Option<SharedString>,
    busy: bool,
    task: Option<Task<()>>,
    /// The body's height, for centering the dialog.
    height: Rc<Cell<f32>>,
}

impl ProfileForm {
    fn new(model: Entity<Model>, editing: Option<ProfileId>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let profile = editing.and_then(|id| model.read(cx).profile(id).cloned());
        let remote = profile.as_ref().and_then(|p| p.remote().cloned());
        let name_value = profile.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        let placeholder = if editing.is_some() { "必填" } else { "留空则用文件名或域名" };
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
            busy: false,
            task: None,
            height: Rc::new(Cell::new(220.)),
        }
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("选择".into()) });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else { return };
            let Some(path) = paths.pop() else { return };
            this.update(cx, |this, cx| {
                this.file = Some(path);
                this.error = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Minutes between updates: empty means the default; at least the minimum.
    fn interval_minutes(&self, cx: &App) -> Result<u32, SharedString> {
        let text = self.interval.read(cx).value();
        if text.trim().is_empty() {
            return Ok(DEFAULT_INTERVAL_MINUTES);
        }
        let minutes: u32 = text.trim().parse().map_err(|_| SharedString::from("更新间隔要填分钟数"))?;
        Ok(minutes.max(MIN_INTERVAL_MINUTES))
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
            return self.show_error("填写 URL".into(), cx);
        }

        if let Some(id) = self.editing {
            let source = if self.remote {
                Source::Remote(Remote::new(url, self.auto_update, interval))
            } else {
                Source::Local
            };
            match self.model.update(cx, |m, cx| m.edit(id, &name, source, cx)) {
                Ok(()) => window.close_dialog(cx),
                Err(error) => self.show_error(error.into(), cx),
            }
            return;
        }

        let kind = match (self.remote, self.from_file, self.file.clone()) {
            (true, _, _) => NewKind::Remote { url, auto_update: self.auto_update, interval_minutes: interval },
            (false, true, Some(path)) => NewKind::File(path),
            (false, true, None) => return self.show_error("选择一个 JSON 文件".into(), cx),
            (false, false, _) => NewKind::Blank,
        };
        let task = self.model.update(cx, |m, cx| m.create(NewProfile { name, kind }, cx));
        self.busy = true;
        self.error = None;
        cx.notify();
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => window.close_dialog(cx),
                    Err(error) => this.show_error(error.into(), cx),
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
            let choose = Button::new("choose-file")
                .small()
                .outline()
                .icon(Icon::new(AppIcon::ChooseFile))
                .label(if file_name.is_some() { "更换…" } else { "选择文件…" })
                .on_click(move |_, window, cx| this.update(cx, |form, cx| form.choose_file(window, cx)));
            let control = h_flex()
                .gap_2()
                .child(choose)
                .children(file_name.map(|n| div().flex_1().min_w_0().truncate().text_sm().font_family("Menlo").child(n)));
            fields.push(field("文件", control, cx).into_any_element());
        } else {
            fields.push(hint("从默认配置开始，创建后在“编辑内容”里修改", cx));
        }
        fields
    }

    fn remote_fields(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let this = cx.entity();
        let switch = Switch::new("auto-update")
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
            .child(div().w(px(84.)).child(Input::new(&self.interval).small().disabled(!self.auto_update)))
            .child(div().text_sm().text_color(muted).child(format!("分钟（最少 {MIN_INTERVAL_MINUTES}）")));
        let mut fields = vec![
            field("URL", Input::new(&self.url).small(), cx).into_any_element(),
            field("自动更新", h_flex().child(switch), cx).into_any_element(),
            field("更新间隔", interval, cx).into_any_element(),
        ];
        let status = self.editing.and_then(|id| {
            let m = self.model.read(cx);
            let last = m.profile(id)?.remote()?.last_updated;
            Some((last, m.update_errors.get(&id).cloned()))
        });
        if let Some((last, failure)) = status {
            let text = match last {
                Some(at) => format!("{}（{}）", format::ago(format::now_ms() - at), format::date_time(at)),
                None => "还没有下载过".into(),
            };
            fields.push(field("上次更新", div().text_sm().child(text), cx).into_any_element());
            if let Some(failure) = failure {
                let text = format!("{} 更新失败：{}", format::date_time(failure.at), failure.text);
                fields.push(field("", div().text_xs().text_color(cx.theme().danger).child(text), cx).into_any_element());
            }
        } else {
            fields.push(hint("创建时会立刻下载一次；下载失败或不是 sing-box 配置就不创建", cx));
        }
        fields
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let save = Button::new("profile-save")
            .small()
            .primary()
            .label(match (self.editing, self.busy) {
                (Some(_), _) => "保存",
                (None, true) => "下载中…",
                (None, false) => "创建",
            })
            .loading(self.busy)
            .disabled(self.busy)
            .on_click(move |_, window, cx| this.update(cx, |form, cx| form.submit(window, cx)));
        let cancel = Button::new("profile-cancel").small().outline().label("取消").on_click(|_, window, cx| window.close_dialog(cx));
        let content = self.editing.map(|id| {
            let model = self.model.clone();
            Button::new("profile-content")
                .small()
                .ghost()
                .icon(Icon::new(AnyIcon::Braces))
                .label(if self.remote { "查看内容…" } else { "编辑内容…" })
                .on_click(move |_, window, cx| open_content(model.clone(), id, window, cx))
        });
        h_flex().pt_2().gap_2().children(content).child(div().flex_1()).child(cancel).child(save)
    }
}

fn hint(text: &'static str, cx: &App) -> AnyElement {
    h_flex()
        .child(div().w(px(LABEL_WIDTH)).flex_shrink_0())
        .child(div().pl_3().flex_1().text_xs().text_color(cx.theme().muted_foreground).child(text))
        .into_any_element()
}

impl Render for ProfileForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let specific = if self.remote { self.remote_fields(cx) } else { self.local_fields(cx) };
        let error = self.error.clone().map(|error| {
            h_flex()
                .gap_2()
                .items_start()
                .p_2()
                .rounded_md()
                .bg(cx.theme().danger.opacity(0.08))
                .text_xs()
                .text_color(cx.theme().danger)
                .child(Icon::new(IconName::CircleX).size(px(14.)))
                .child(div().flex_1().min_w_0().child(error))
        });
        v_flex()
            .relative()
            .gap_3()
            .child(measure(self.height.clone()))
            .child(field("名称", Input::new(&self.name).small(), cx))
            .child(self.type_field(cx))
            .children(specific)
            .children(error)
            .child(self.footer(cx))
    }
}

/// A profile's JSON in a code editor, checked as it is typed.
pub struct ContentEditor {
    model: Entity<Model>,
    id: ProfileId,
    editor: Entity<EditorState>,
    readonly: bool,
    original: String,
    /// What is wrong with the text, live.
    problem: Option<SharedString>,
    /// What saving reported (the core's check).
    error: Option<SharedString>,
    busy: bool,
    height: gpui_kit::Pixels,
    /// The body's height, for centering the dialog.
    measured: Rc<Cell<f32>>,
    task: Option<Task<()>>,
}

impl ContentEditor {
    fn new(model: Entity<Model>, id: ProfileId, content: String, readonly: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| EditorState::new(window, cx).language("json").default_value(content.clone()));
        cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.problem = problem(&editor.read(cx).value());
                this.error = None;
                cx.notify();
            }
        })
        .detach();
        let initial = problem(&content);
        Self { model, id, editor, readonly, original: content, problem: initial, error: None, busy: false, height: px(400.), measured: Rc::new(Cell::new(440.)), task: None }
    }

    fn changed(&self, cx: &App) -> bool {
        self.editor.read(cx).value().as_ref() != self.original
    }

    fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some(error.into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

/// The parse error of `text`, if any: serde's message already ends in "line 3 column 5".
fn problem(text: &str) -> Option<SharedString> {
    profiles::validate(text).err().map(|e| e.to_string().into())
}

impl Render for ContentEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let changed = self.changed(cx);
        let (status_icon, status_color, status): (IconName, _, SharedString) = match (&self.error, &self.problem) {
            (Some(error), _) => (IconName::CircleX, theme.danger, error.clone()),
            (None, Some(problem)) => (IconName::TriangleAlert, theme.danger, problem.clone()),
            (None, None) if self.readonly => (IconName::Info, theme.muted_foreground, "远程配置的内容来自订阅链接，更新时会被覆盖".into()),
            (None, None) => (IconName::CircleCheck, theme.success, if changed { "格式正确，尚未保存".into() } else { "格式正确".into() }),
        };
        let this = cx.entity();
        let format_button = (!self.readonly).then(|| {
            let this = this.clone();
            Button::new("content-format")
                .small()
                .ghost()
                .label("格式化")
                .tooltip("重新缩进，会去掉注释")
                .disabled(self.problem.is_some())
                .on_click(move |_, window, cx| this.update(cx, |e, cx| e.format(window, cx)))
        });
        let save = (!self.readonly).then(|| {
            let this = this.clone();
            Button::new("content-save")
                .small()
                .primary()
                .label("保存")
                .loading(self.busy)
                .disabled(self.busy || !changed || self.problem.is_some())
                .on_click(move |_, window, cx| this.update(cx, |e, cx| e.save(window, cx)))
        });
        let close = Button::new("content-close")
            .small()
            .outline()
            .label(if self.readonly { "关闭" } else { "取消" })
            .on_click(|_, window, cx| window.close_dialog(cx));
        v_flex()
            .relative()
            .gap_3()
            .child(measure(self.measured.clone()))
            .child(
                div()
                    .h(self.height)
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(Editor::new(&self.editor).h_full().bordered(false).readonly(self.readonly).aria_label("配置内容")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_shrink_0().text_color(status_color).child(Icon::new(status_icon).size(px(14.))))
                    .child(div().flex_1().min_w_0().text_xs().text_color(status_color).font_weight(FontWeight::MEDIUM).truncate().child(status))
                    .children(format_button)
                    .child(close)
                    .children(save),
            )
    }
}

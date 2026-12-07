use std::collections::VecDeque;
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use app_state::core::{Logs, SessionId};
use app_state::core::logs::{Level, Line, Query};
use app_state::format;
use app_state::startup::StartupLog;
use gpui_kit::base::ScrollBounce;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, FollowMode, FontWeight, HighlightStyle,
    Hsla, InteractiveElement, IntoElement, KeyBinding, ListAlignment, ListState, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, Render, Rgba, Role, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, StyledText, Subscription, Task,
    WeakEntity, Window, div, list, px,
};
use tokio::sync::watch;

use super::picker::{Picker, PickerItem};
use super::widgets::{Pressable as _, RaisedButton as _};
use super::widgets;
use crate::assets::AppIcon;
use crate::model::Model;

gpui_kit::actions!(logs, [CopySelection, SelectAll, Deselect, FocusSearch]);

const LIST_CONTEXT: &str = "LogList";
const PAGE_CONTEXT: &str = "Logs";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-c", CopySelection, Some(LIST_CONTEXT)),
        KeyBinding::new("secondary-a", SelectAll, Some(LIST_CONTEXT)),
        KeyBinding::new("escape", Deselect, Some(LIST_CONTEXT)),
        KeyBinding::new("secondary-f", FocusSearch, Some(PAGE_CONTEXT)),
    ]);
}

const LEVELS: [(Option<Level>, &str, &str); 6] = [
    (None, "默认", ""),
    (Some(Level::Error), "错误", "仅错误"),
    (Some(Level::Warn), "警告", "警告和错误"),
    (Some(Level::Info), "信息", "信息及以上"),
    (Some(Level::Debug), "调试", "调试及以上"),
    (Some(Level::Trace), "跟踪", "全部级别"),
];

const FONT_SIZE: f32 = 12.;
const LINE_HEIGHT: f32 = 18.;
const ROW_PADDING: f32 = 1.;
const ROW_HEIGHT: f32 = LINE_HEIGHT + 2. * ROW_PADDING;
const TIME_WIDTH: f32 = 60.;
const LEVEL_WIDTH: f32 = 40.;
/// Redraws at most this often while lines pour in: smooth enough to read as a stream, and a
/// busy core does not keep the window redrawing every frame.
const REDRAW_EVERY: Duration = Duration::from_millis(33);

pub(super) struct Carry {
    level: Option<Level>,
    search: Entity<InputState>,
    wrap: bool,
}

pub struct LogsView {
    model: Entity<Model>,
    session: Option<SessionId>,
    logs: watch::Receiver<Logs>,
    startup_log: watch::Receiver<StartupLog>,
    /// What the session's process wrote while it started, shown ahead of its log.
    startup: Vec<Arc<Line>>,
    startup_synced: Option<(u64, u64)>,
    /// How many of `rows` come from `startup`.
    startup_rows: usize,
    /// How many of `startup`'s last lines the log repeats, left out of `rows`.
    startup_repeated: usize,
    level: Option<Level>,
    conn: Option<u32>,
    search: Entity<InputState>,
    paused: bool,
    wrap: bool,
    source: VecDeque<Arc<Line>>,
    synced: Option<(u64, u64)>,
    held: u64,
    filter: Option<(Level, Option<u32>, Query)>,
    rows: Rc<Vec<Arc<Line>>>,
    list: ListState,
    unseen: usize,
    selection: Option<(u64, u64)>,
    dragging: bool,
    focus: FocusHandle,
    _watch: Task<()>,
    _startup_watch: Task<()>,
    _search_changes: Subscription,
}

impl LogsView {
    pub fn new(model: Entity<Model>, session: Option<SessionId>, carry: Option<Carry>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let Carry { level, search, wrap } = carry.unwrap_or_else(|| Carry {
            level: None,
            search: cx.new(|cx| InputState::new(window, cx).placeholder("搜索日志").clean_on_escape()),
            wrap: true,
        });
        let search_changes = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });

        // The log does not go through the model: it would redraw every page on every line.
        let logs = model.read(cx).logs.clone();
        let watch = redraw_on_change(logs.clone(), cx);
        let startup_log = model.read(cx).startup.clone();
        let startup_watch = redraw_on_change(startup_log.clone(), cx);

        let list = ListState::new(0, ListAlignment::Top, px(240.));
        list.set_follow_mode(FollowMode::Tail);
        // The jump-to-latest pill comes and goes with the scroll position. The list is borrowed
        // while it calls this, so the redraw waits.
        let view = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            let view = view.clone();
            cx.defer(move |cx| {
                view.update(cx, |_, cx| cx.notify()).ok();
            });
        });

        Self {
            model,
            session,
            logs,
            startup_log,
            startup: Vec::new(),
            startup_synced: None,
            startup_rows: 0,
            startup_repeated: 0,
            level,
            conn: None,
            search,
            paused: false,
            wrap,
            source: VecDeque::new(),
            synced: None,
            held: 0,
            filter: None,
            rows: Rc::default(),
            list,
            unseen: 0,
            selection: None,
            dragging: false,
            focus: cx.focus_handle().tab_stop(true),
            _watch: watch,
            _startup_watch: startup_watch,
            _search_changes: search_changes,
        }
    }

    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    pub(super) fn carry(&self) -> Carry {
        Carry { level: self.level, search: self.search.clone(), wrap: self.wrap }
    }

    fn configured_level(&self) -> Option<Level> {
        let logs = self.logs.borrow();
        logs.configured_level.filter(|_| logs.session == self.session)
    }

    fn threshold(&self) -> Level {
        self.level.or(self.configured_level()).unwrap_or(Level::Trace)
    }

    fn sync(&mut self) -> Option<Vec<Arc<Line>>> {
        let logs = self.logs.borrow();
        if logs.session != self.session {
            drop(logs);
            let shown = self.synced.take().is_some() || !self.source.is_empty();
            self.source.clear();
            return if shown { None } else { Some(Vec::new()) };
        }
        let key = (logs.epoch, logs.version);
        if self.synced.is_none_or(|(epoch, _)| epoch != logs.epoch) {
            self.source = logs.lines().iter().cloned().collect();
            self.synced = Some(key);
            self.paused = false;
            self.held = 0;
            self.selection = None;
            return None;
        }
        let last = self.source.back().map(|l| l.seq);
        let start = logs.lines().partition_point(|l| last.is_some_and(|last| l.seq <= last));
        if self.paused {
            let newest = logs.lines().back().map(|l| l.seq);
            self.held = match (newest, last) {
                (Some(newest), Some(last)) => newest.saturating_sub(last),
                (Some(_), None) => logs.lines().len() as u64,
                _ => 0,
            };
            return Some(Vec::new());
        }
        if self.synced == Some(key) {
            return Some(Vec::new());
        }
        let front = logs.lines().front().map(|l| l.seq);
        let fresh: Vec<Arc<Line>> = logs.lines().range(start..).cloned().collect();
        self.synced = Some(key);
        drop(logs);
        while self.source.front().is_some_and(|l| front.is_none_or(|front| l.seq < front)) {
            self.source.pop_front();
        }
        self.source.extend(fresh.iter().cloned());
        Some(fresh)
    }

    /// The process whose startup output belongs on this page.
    fn startup_invocation(&self, cx: &App) -> Option<u64> {
        if self.session.is_none() {
            return self.model.read(cx).startup_invocation();
        }
        let logs = self.logs.borrow();
        logs.invocation_id.filter(|_| logs.session == self.session && !logs.cleared)
    }

    /// Like `sync`, for the startup output: `None` when the rows need rebuilding.
    fn sync_startup(&mut self, cx: &App) -> Option<Vec<Arc<Line>>> {
        let invocation = self.startup_invocation(cx);
        let log = self.startup_log.borrow();
        let key = invocation.filter(|id| *id == log.invocation_id).map(|id| (id, log.epoch));
        let front = log.lines().front().map(|l| l.seq);
        let last = self.startup.last().map(|l| l.seq);
        let kept = key.is_some() && key == self.startup_synced && self.startup.first().map(|l| l.seq) >= front.filter(|_| last.is_some());
        if !kept {
            let was_empty = self.startup.is_empty();
            self.startup = if key.is_some() { log.lines().iter().cloned().collect() } else { Vec::new() };
            self.startup_synced = key;
            return (was_empty && self.startup.is_empty()).then(Vec::new);
        }
        if self.paused {
            return Some(Vec::new());
        }
        let fresh: Vec<Arc<Line>> = log.lines().iter().filter(|l| last.is_none_or(|last| l.seq > last)).cloned().collect();
        drop(log);
        // Lines behind the log's rows would land after them.
        if !fresh.is_empty() && !self.source.is_empty() {
            self.startup.extend(fresh);
            return None;
        }
        self.startup.extend(fresh.iter().cloned());
        Some(fresh)
    }

    fn refresh(&mut self, cx: &App) {
        let query = Query::parse(&self.search.read(cx).value());
        let key = (self.threshold(), self.conn, query);
        let startup = self.sync_startup(cx);
        let fresh = self.sync();
        match (startup, fresh) {
            (Some(startup), Some(fresh)) if self.filter.as_ref() == Some(&key) => {
                self.append_startup(startup, &key);
                self.append(fresh, &key);
            }
            _ => self.rebuild(key),
        }
        if self.list.is_following_tail() {
            self.unseen = 0;
        }
    }

    fn rebuild(&mut self, key: (Level, Option<u32>, Query)) {
        self.startup_repeated = overlap(&self.startup, &self.source);
        let startup = &self.startup[..self.startup.len() - self.startup_repeated];
        let startup: Vec<Arc<Line>> = startup.iter().filter(|l| shows(l, &key)).cloned().collect();
        self.startup_rows = startup.len();
        self.rows = Rc::new(startup.into_iter().chain(self.source.iter().filter(|l| shows(l, &key)).cloned()).collect());
        self.filter = Some(key);
        self.list.reset(self.rows.len());
        self.estimate_heights();
        self.unseen = 0;
        let anchor = self.selection.and_then(|(_, head)| self.rows.iter().position(|l| l.seq == head));
        match anchor {
            Some(ix) => {
                self.list.set_follow_mode(FollowMode::Tail);
                self.list.pause_following_tail();
                self.list.scroll_to_reveal_item(ix);
            }
            None => self.list.set_follow_mode(FollowMode::Tail),
        }
    }

    /// Startup lines arrive only before the log's, so they go at the end.
    fn append_startup(&mut self, fresh: Vec<Arc<Line>>, key: &(Level, Option<u32>, Query)) {
        let rows = Rc::make_mut(&mut self.rows);
        let at = rows.len();
        rows.extend(fresh.into_iter().filter(|l| shows(l, key)));
        let added = rows.len() - at;
        self.startup_rows += added;
        if added > 0 {
            self.list.splice(at..at, added);
            self.estimate_heights();
            if !self.list.is_following_tail() {
                self.unseen += added;
            }
        }
    }

    fn append(&mut self, fresh: Vec<Arc<Line>>, key: &(Level, Option<u32>, Query)) {
        let front = self.source.front().map(|l| l.seq);
        let first = self.startup_rows;
        let rows = Rc::make_mut(&mut self.rows);
        let dropped = rows[first..].partition_point(|l| front.is_none_or(|front| l.seq < front));
        if dropped > 0 {
            rows.drain(first..first + dropped);
            self.list.splice(first..first + dropped, 0);
        }
        let at = rows.len();
        rows.extend(fresh.into_iter().filter(|l| shows(l, key)));
        let added = rows.len() - at;
        if added > 0 {
            self.list.splice(at..at, added);
            self.estimate_heights();
            if !self.list.is_following_tail() {
                self.unseen += added;
            }
        }
    }

    /// Gives the rows not laid out yet a one-line height. (`with_uniform_item_height` hints the
    /// shared state in place; rows already laid out keep their height as the hint.)
    fn estimate_heights(&self) {
        let _ = self.list.clone().with_uniform_item_height(px(ROW_HEIGHT));
    }

    fn selected_range(&self) -> Option<RangeInclusive<u64>> {
        self.selection.map(|(a, b)| a.min(b)..=a.max(b))
    }

    fn selected_rows(&self) -> Vec<Arc<Line>> {
        match self.selected_range() {
            Some(range) => self.rows.iter().filter(|l| range.contains(&l.seq)).cloned().collect(),
            None => Vec::new(),
        }
    }

    fn selected_conn(&self) -> Option<u32> {
        let (a, b) = self.selection?;
        if a != b {
            return None;
        }
        self.rows.iter().find(|l| l.seq == a)?.conn.as_ref().map(|c| c.id)
    }

    fn press(&mut self, seq: u64, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selection = match self.selection {
            Some((anchor, _)) if extend => Some((anchor, seq)),
            _ => Some((seq, seq)),
        };
        self.dragging = true;
        cx.notify();
    }

    fn press_secondary(&mut self, seq: u64, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.selected_range().is_some_and(|r| r.contains(&seq)) {
            self.selection = Some((seq, seq));
            cx.notify();
        }
    }

    fn drag_to(&mut self, seq: u64, cx: &mut Context<Self>) {
        if let Some((anchor, head)) = self.selection
            && self.dragging
            && head != seq
        {
            self.selection = Some((anchor, seq));
            cx.notify();
        }
    }

    fn spawn_time_ms(&self) -> Option<i64> {
        let logs = self.logs.borrow();
        logs.spawn_time_ms.filter(|_| logs.session == self.session)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let mut lines = self.selected_rows();
        if lines.is_empty() {
            lines = self.rows.to_vec();
        }
        if lines.is_empty() {
            return;
        }
        let text = plain(&lines, self.spawn_time_ms());
        widgets::copy("log-copy", text, cx);
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let lines: Vec<_> = {
            let logs = self.logs.borrow();
            if logs.session != self.session {
                return;
            }
            let startup = &self.startup[..self.startup.len() - overlap(&self.startup, logs.lines())];
            startup.iter().chain(logs.lines()).cloned().collect()
        };
        let text = plain(&lines, self.spawn_time_ms()) + "\n";
        let name = format!("sing-box-{}.log", format::file_stamp(format::now_ms()));
        let path = cx.prompt_for_new_path(&app_state::paths::downloads(), Some(&name));
        let model = self.model.clone();
        cx.spawn(async move |_, cx| {
            let path = match crate::model::dialog_answer(path, cx).await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    model.update(cx, |m, cx| m.show_error("导出", error, cx));
                    return;
                }
            };
            let written = cx.background_spawn(async move { std::fs::write(&path, text) });
            let result = written.await;
            if let Err(error) = result {
                model.update(cx, |m, cx| m.show_error("导出", error, cx));
            }
        })
        .detach();
    }

    fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        self.held = 0;
        if !paused {
            self.list.set_follow_mode(FollowMode::Tail);
            self.unseen = 0;
        }
        cx.notify();
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.unseen = 0;
        cx.notify();
    }

    fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.level = None;
        self.conn = None;
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn level_picker(&self, default: Option<Level>, cx: &mut Context<Self>) -> Picker {
        let label = match (self.level, default) {
            (None, Some(default)) => format!("默认 · {}", default.config_name()),
            (level, _) => LEVELS.iter().find(|(l, ..)| *l == level).map_or("默认", |(_, name, _)| *name).to_owned(),
        };
        let current = LEVELS.iter().find(|(l, ..)| *l == self.level).map(|(_, name, _)| *name);
        let default_detail = match default {
            Some(level) => format!("配置的级别：{}", level.config_name()),
            None => "配置的级别".into(),
        };
        let view = cx.entity().downgrade();
        Picker::new(
            "log-level",
            move |open, cx| widgets::menu_trigger("level-trigger", "级别", AppIcon::Filter, label, open, cx).into_any_element(),
            move |name, _, cx| {
                let Some(&(level, ..)) = LEVELS.iter().find(|(_, n, _)| *n == name.as_ref()) else { return };
                view.update(cx, |this, cx| {
                    this.level = level;
                    cx.notify();
                })
                .ok();
            },
        )
        .title("级别")
        .width(px(200.))
        .selected(current)
        .items(LEVELS.iter().map(|(level, name, detail)| {
            PickerItem::new(*name).detail(if level.is_none() { default_detail.clone() } else { (*detail).to_owned() })
        }))
    }

    fn toolbar(&self, running: bool, default: Option<Level>, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let has_rows = !self.rows.is_empty();
        let conn = self.conn.map(|id| {
            h_flex()
                .id("log-conn")
                .role(Role::Button)
                .aria_label(SharedString::from(format!("取消筛选连接 {id}")))
                .flex_shrink_0()
                .h(px(29.))
                .pl_2p5()
                .pr_1p5()
                .gap_1p5()
                .rounded_full()
                .bg(widgets::word_fill(theme.primary))
                .text_color(widgets::tint_ink(theme.primary, theme))
                .text_size(px(12.))
                .pressable(theme)
                .cursor_pointer()
                .hover(|s| s.bg(widgets::word_fill_hover(theme.primary)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.conn = None;
                    cx.notify();
                }))
                .child(Icon::new(AppIcon::Network).size(px(13.)))
                .child(format!("连接 {id}"))
                .child(div().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Close).size(px(12.))))
        });
        let pause = if self.paused {
            widgets::primary_button("log-pause").rounded_full().icon(AppIcon::Play).label("继续")
        } else {
            widgets::action_button("log-pause", cx).rounded_full().icon(AppIcon::Pause).label("暂停")
        }
        .tooltip(if self.paused { "继续跟随" } else { "暂停跟随" })
        .disabled_raised(!running)
        .on_click(cx.listener(|this, _, _, cx| this.set_paused(!this.paused, cx)));
        let wrap = widgets::quiet_button("log-wrap", cx)
            .accessibility_label("换行")
            .icon(Icon::new(AppIcon::Wrap))
            .selected(self.wrap)
            .toggled(self.wrap)
            .tooltip(if self.wrap { "自动换行：开" } else { "自动换行：关" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.wrap = !this.wrap;
                this.list.remeasure();
                cx.notify();
            }));
        let copy = widgets::quiet_button("log-copy", cx)
            .accessibility_label("复制")
            .icon(widgets::copy_icon("log-copy", cx))
            .tooltip(if self.selection.is_some() { "复制选中的行" } else { "复制显示的全部行" })
            .disabled(!has_rows)
            .on_click(cx.listener(|this, _, _, cx| this.copy(cx)));
        let export = widgets::quiet_button("log-export", cx)
            .accessibility_label("导出")
            .icon(Icon::new(AppIcon::Export))
            .tooltip("导出全部日志到文件")
            .disabled(self.source.is_empty() && self.startup.is_empty())
            .on_click(cx.listener(|this, _, _, cx| this.export(cx)));
        let model = self.model.clone();
        let clear = widgets::quiet_button("log-clear", cx)
            .accessibility_label("清空")
            .icon(Icon::new(AppIcon::Delete))
            .tooltip("清空日志")
            .disabled(!running || (self.source.is_empty() && self.startup.is_empty()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.paused = false;
                let session = this.session;
                model.update(cx, |m, cx| m.clear_logs(session, cx));
            }));

        h_flex()
            .gap_2()
            .child(self.level_picker(default, cx))
            .child(div().flex_1().min_w_0().child(widgets::toolbar_search(&self.search, cx).aria_label("搜索")))
            .children(conn)
            .child(pause)
            .child(h_flex().gap_0p5().child(wrap).child(copy).child(export).child(clear))
    }

    fn footer(&self, running: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = theme.muted_foreground;
        let following = self.list.is_following_tail();
        let state = running.then(|| {
            let (dot, text) = if self.paused {
                let text = if self.held > 0 { format!("已暂停 · 新增 {} 行", count(self.held as usize)) } else { "已暂停".into() };
                (widgets::dot(theme.warning), text)
            } else if following {
                (widgets::halo_dot(theme.success), "实时".to_owned())
            } else {
                (widgets::dot(theme.border), "已停止跟随".to_owned())
            };
            h_flex()
                .gap_2()
                .child(h_flex().w(px(12.)).flex_shrink_0().justify_center().child(dot))
                .child(div().text_color(theme.foreground).child(text))
        });
        let total = self.startup.len().saturating_sub(self.startup_repeated) + self.source.len();
        let mut counts = if self.rows.len() == total { format!("{} 行", count(total)) } else { format!("显示 {} / {} 行", count(self.rows.len()), count(total)) };
        let selected = self.selected_rows().len();
        if selected > 0 {
            counts.push_str(&format!(" · 已选 {} 行", count(selected)));
        }

        let (warnings, errors) = self.startup.iter().chain(&self.source).fold((0, 0), |(w, e), l| match l.level {
            Level::Warn => (w + 1, e),
            Level::Error | Level::Fatal => (w, e + 1),
            _ => (w, e),
        });
        let chip = |id: &'static str, icon: AppIcon, n: usize, level: Level, color: Hsla, cx: &mut Context<Self>| {
            let active = self.level == Some(level);
            let label = format!("{} {}", if level == Level::Warn { "警告" } else { "错误" }, count(n));
            h_flex()
                .id(id)
                .role(Role::Button)
                .aria_label(SharedString::from(label.clone()))
                .aria_selected(active)
                .h(px(20.))
                .px_1p5()
                .gap_1()
                .rounded(px(widgets::CHIP_RADIUS))
                .pressable(theme)
                .cursor_pointer()
                .text_color(color)
                .when(active, |el| el.bg(widgets::word_fill(color)))
                .when(!active, |el| el.hover(|s| s.bg(widgets::word_fill(color).opacity(0.6))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.level = if active { None } else { Some(level) };
                    cx.notify();
                }))
                .child(Icon::new(icon).size(px(12.)))
                .child(label)
        };
        let warn_chip = (warnings > 0).then(|| chip("log-warnings", AppIcon::Warning, warnings, Level::Warn, theme.warning, cx));
        let error_chip = (errors > 0).then(|| chip("log-errors", AppIcon::XCircle, errors, Level::Error, theme.danger, cx));

        h_flex()
            .h(px(32.))
            .px_3()
            .gap_3()
            .flex_shrink_0()
            .border_t_1()
            .border_color(super::widgets::hairline(theme))
            .text_xs()
            .text_color(muted)
            .font_features(widgets::tabular())
            .children(state)
            .child(div().flex_1().truncate().child(counts))
            .children(warn_chip)
            .children(error_chip)
    }

    fn rows_element(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let style = Rc::new(RowStyle::new(self, theme));
        let rows = self.rows.clone();
        let view = cx.entity().downgrade();
        let ready_at = (self.startup_rows > 0 && self.rows.len() > self.startup_rows).then_some(self.startup_rows);
        let rows = list(self.list.clone(), move |ix, _, _| match rows.get(ix) {
            Some(line) if Some(ix) == ready_at => v_flex().child(ready_divider(&style)).child(row(line, &style, &view)).into_any_element(),
            Some(line) => row(line, &style, &view),
            None => div().into_any_element(),
        })
        .size_full()
        .py_1();

        let view = cx.entity().downgrade();
        let focus = self.focus.clone();
        let viewport = div()
            .id("log-viewport")
            .role(Role::Log)
            .aria_label("日志")
            .size_full()
            .min_h_0()
            .child(ScrollBounce::new("log-bounce", &self.list, rows))
            .vertical_scrollbar(&self.list)
            .context_menu(move |menu, _, cx| {
                let Some(this) = view.upgrade() else { return menu };
                let (selected, conn, filtering) = {
                    let this = this.read(cx);
                    (this.selected_rows().len(), this.selected_conn(), this.conn.is_some())
                };
                let mut menu = menu.action_context(focus.clone());
                if selected > 0 {
                    menu = menu.menu_with_icon(
                        if selected == 1 { "复制".into() } else { format!("复制 {} 行", count(selected)) },
                        AppIcon::Copy,
                        Box::new(CopySelection),
                    );
                }
                if let Some(id) = conn.filter(|_| !filtering) {
                    let this = this.downgrade();
                    menu = menu.item(PopupMenuItem::new(format!("筛选连接 {id}")).icon(AppIcon::Network).on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            this.conn = Some(id);
                            cx.notify();
                        })
                        .ok();
                    }));
                }
                menu.separator().menu("全选", Box::new(SelectAll))
            });

        let away = !self.list.is_following_tail() && self.list.max_offset_for_scrollbar().y > px(0.);
        let label = if self.unseen > 0 { format!("{} 条新日志", count(self.unseen)) } else { "回到最新".into() };
        let jump = h_flex()
            .id("log-jump")
            .role(Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .h(px(30.))
            .px_3p5()
            .gap_1p5()
            .rounded_full()
            .bg(theme.popover)
            .shadow(widgets::popover_shadow(theme))
            .font_family(theme.font_family.clone())
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(away, |el| {
                el.pressable(theme)
                    .cursor_pointer()
                    .hover(|s| s.bg(widgets::menu_row_hover(theme)))
                    .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx)))
            })
            .child(div().text_color(theme.primary).child(Icon::new(AppIcon::ArrowDown).size(px(13.))))
            .child(label)
            .with_spring("log-jump", SpringAnimation::new(widgets::ui_spring()).to(if away { 1.0_f32 } else { 0. }), |el, v| {
                let v = v.clamp(0., 1.);
                el.opacity(v).top(px(6. * (1. - v))).when(v <= 0.01, |el| el.invisible())
            });

        div()
            .id("log-list")
            .key_context(LIST_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if let (Some(first), Some(last)) = (this.rows.first(), this.rows.last()) {
                    this.selection = Some((first.seq, last.seq));
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Deselect, _, cx| {
                if this.selection.take().is_some() {
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .relative()
            .flex_1()
            .min_h_0()
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .font_family(theme.mono_font_family.clone())
            .child(viewport)
            .child(div().absolute().left_0().right_0().bottom_3().flex().justify_center().child(jump))
            .into_any_element()
    }
}

fn redraw_on_change<T: Send + Sync + 'static>(mut changes: watch::Receiver<T>, cx: &mut Context<LogsView>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        while changes.changed().await.is_ok() {
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
            cx.background_executor().timer(REDRAW_EVERY).await;
        }
    })
}

fn time(line: &Line, spawn_time_ms: Option<i64>) -> String {
    match (line.time_ms(spawn_time_ms), line.elapsed) {
        (Some(ms), _) => format::clock(ms),
        (None, Some(s)) => format!("+{s}s"),
        (None, None) => String::new(),
    }
}

fn plain(lines: &[Arc<Line>], spawn_time_ms: Option<i64>) -> String {
    lines.iter().map(|l| l.to_plain(spawn_time_ms)).collect::<Vec<_>>().join("\n")
}

/// How many of the startup output's last lines the log repeats at its start: the core's log keeps
/// the lines written from just before its API listened.
fn overlap(startup: &[Arc<Line>], log: &VecDeque<Arc<Line>>) -> usize {
    let same = |a: &Line, b: &Line| (a.level, a.elapsed, &a.text) == (b.level, b.elapsed, &b.text);
    (startup.len().saturating_sub(log.len())..startup.len())
        .find(|&from| startup[from..].iter().zip(log).all(|(a, b)| same(a, b)))
        .map_or(0, |from| startup.len() - from)
}

fn ready_divider(style: &RowStyle) -> impl IntoElement {
    h_flex()
        .px_3()
        .py_1()
        .gap_2()
        .text_color(style.muted)
        .child(div().h(px(1.)).w(px(TIME_WIDTH - 8.)).bg(style.rule))
        .child("核心就绪")
        .child(div().h(px(1.)).flex_1().bg(style.rule))
}

fn shows(line: &Line, (level, conn, query): &(Level, Option<u32>, Query)) -> bool {
    line.level >= *level && conn.is_none_or(|id| line.conn.as_ref().is_some_and(|c| c.id == id)) && query.matches(&line.text)
}

struct RowStyle {
    query: Query,
    selected: Option<RangeInclusive<u64>>,
    spawn_time_ms: Option<i64>,
    wrap: bool,
    foreground: Hsla,
    tag: Hsla,
    muted: Hsla,
    hover: Hsla,
    selection: Hsla,
    mark: Hsla,
    info: Hsla,
    warning: Hsla,
    danger: Hsla,
    background: Hsla,
    rule: Hsla,
}

impl RowStyle {
    fn new(view: &LogsView, theme: &Theme) -> Self {
        let dark = theme.is_dark();
        Self {
            query: view.filter.as_ref().map(|(.., q)| q.clone()).unwrap_or_default(),
            selected: view.selected_range(),
            spawn_time_ms: view.spawn_time_ms(),
            wrap: view.wrap,
            foreground: theme.foreground,
            tag: mix(theme.foreground, theme.background, 0.36),
            muted: theme.muted_foreground,
            hover: theme.list_hover,
            selection: widgets::row_selection(theme),
            mark: theme.warning.opacity(if dark { 0.38 } else { 0.32 }),
            info: theme.primary,
            warning: theme.warning,
            danger: theme.danger,
            background: theme.background,
            rule: widgets::hairline(theme),
        }
    }

    fn level_color(&self, level: Level) -> Hsla {
        match level {
            Level::Trace | Level::Debug => self.muted,
            Level::Info => self.info,
            Level::Warn => self.warning,
            Level::Error | Level::Fatal => self.danger,
        }
    }
}

fn row(line: &Arc<Line>, style: &RowStyle, view: &WeakEntity<LogsView>) -> AnyElement {
    let seq = line.seq;
    let selected = style.selected.as_ref().is_some_and(|r| r.contains(&seq));
    let alert = match line.level {
        Level::Warn => Some(style.warning),
        Level::Error | Level::Fatal => Some(style.danger),
        _ => None,
    };
    let quiet = line.level <= Level::Debug;
    let time = time(line, style.spawn_time_ms);
    let text = StyledText::new(SharedString::from(line.text.clone())).with_highlights(highlights(line, style, quiet));

    let (press, drag, secondary) = (view.clone(), view.clone(), view.clone());
    h_flex()
        .id(("log", seq as usize))
        .role(Role::ListItem)
        .aria_label(SharedString::from(line.text.clone()))
        .aria_selected(selected)
        .relative()
        .w_full()
        .items_start()
        .px_3()
        .py(px(ROW_PADDING))
        .gap_3()
        .when_some(alert.filter(|_| !selected), |el, color| el.bg(widgets::alert_fill(color)))
        .when(selected, |el| el.bg(style.selection))
        .when(!selected, |el| el.hover(|s| s.bg(style.hover)))
        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, cx| {
            press.update(cx, |this, cx| this.press(seq, e.modifiers.shift, window, cx)).ok();
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            secondary.update(cx, |this, cx| this.press_secondary(seq, window, cx)).ok();
        })
        .on_mouse_move(move |e: &MouseMoveEvent, _, cx| {
            if e.pressed_button == Some(MouseButton::Left) {
                drag.update(cx, |this, cx| this.drag_to(seq, cx)).ok();
            }
        })
        .children(alert.map(|color| div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(color)))
        .child(div().w(px(TIME_WIDTH)).flex_shrink_0().text_color(style.muted).child(time))
        .child(
            div()
                .w(px(LEVEL_WIDTH))
                .flex_shrink_0()
                .font_weight(FontWeight::MEDIUM)
                .text_color(style.level_color(line.level))
                .child(line.level.name()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(if quiet { style.muted } else { style.foreground })
                .when(!style.wrap, |el| el.truncate())
                .child(text),
        )
        .into_any_element()
}

fn highlights(line: &Line, style: &RowStyle, quiet: bool) -> Vec<(Range<usize>, HighlightStyle)> {
    let quieter = HighlightStyle { color: Some(style.muted), ..Default::default() };
    let mut base: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    if let Some(conn) = &line.conn {
        let color = line.color_at(conn.id_range.start).map(|c| readable(xterm(c), style.background)).unwrap_or(style.foreground);
        base.push((conn.range.start..conn.id_range.start, quieter));
        base.push((conn.id_range.clone(), HighlightStyle { color: Some(color), font_weight: Some(FontWeight::MEDIUM), ..Default::default() }));
        base.push((conn.id_range.end..conn.range.end, quieter));
    }
    if let Some(tag) = &line.tag {
        let color = if quiet { style.muted } else { style.tag };
        base.push((tag.clone(), HighlightStyle { color: Some(color), ..Default::default() }));
    }
    let marks = style.query.ranges(&line.text);
    if marks.is_empty() {
        return base;
    }
    let mut edges: Vec<usize> = base.iter().map(|(r, _)| r).chain(&marks).flat_map(|r| [r.start, r.end]).collect();
    edges.sort_unstable();
    edges.dedup();
    let mark = HighlightStyle { background_color: Some(style.mark), ..Default::default() };
    edges
        .windows(2)
        .filter_map(|w| {
            let piece = w[0]..w[1];
            let base = base.iter().find(|(r, _)| r.start <= piece.start && piece.end <= r.end).map(|(_, s)| *s);
            let marked = marks.iter().any(|r| r.start <= piece.start && piece.end <= r.end);
            match (base, marked) {
                (None, false) => None,
                (Some(s), false) => Some((piece, s)),
                (None, true) => Some((piece, mark)),
                (Some(mut s), true) => {
                    s.background_color = mark.background_color;
                    Some((piece, s))
                }
            }
        })
        .collect()
}

fn xterm(index: u8) -> Rgba {
    const BASIC: [u32; 16] = [
        0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b, 0xf5f543,
        0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
    ];
    let rgb = match index {
        0..=15 => BASIC[index as usize],
        16..=231 => {
            let i = u32::from(index - 16);
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            (level(i / 36) << 16) | (level(i / 6 % 6) << 8) | level(i % 6)
        }
        _ => {
            let v = 8 + u32::from(index - 232) * 10;
            (v << 16) | (v << 8) | v
        }
    };
    gpui_kit::rgb(rgb)
}

fn readable(color: Rgba, background: Hsla) -> Hsla {
    let background = Rgba::from(background);
    let luminance = |c: Rgba| {
        let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
    };
    let contrast = |c: Rgba| {
        let (a, b) = (luminance(c), luminance(background));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    if contrast(color) >= 4.5 {
        return color.into();
    }
    let darken = luminance(background) > 0.5;
    let mix = |t: f32| {
        let to = if darken { 0. } else { 1. };
        Rgba { r: color.r + (to - color.r) * t, g: color.g + (to - color.g) * t, b: color.b + (to - color.b) * t, a: 1. }
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..10 {
        let mid = (low + high) / 2.;
        if contrast(mix(mid)) >= 4.5 { high = mid } else { low = mid }
    }
    mix(high).into()
}

/// `a` moved `t` of the way toward `b`, opaque: text runs drop a highlight's alpha.
fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: 1. }.into()
}

fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Focusable for LogsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LogsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let focus_visible = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let m = self.model.read(cx);
        let running = (m.runtime.session == self.session && m.runtime.sampled) || !self.source.is_empty() || !self.startup.is_empty();
        let default = self.configured_level();
        let theme = cx.theme().clone();

        let body = if self.rows.is_empty() {
            let filtered = !self.source.is_empty() || !self.startup.is_empty();
            let text = if !running {
                m.awaiting_core()
            } else if !filtered {
                "暂无日志"
            } else {
                "没有符合条件的日志"
            };
            let on_clear = filtered.then(|| cx.listener(|this, _, window, cx| this.reset_filters(window, cx)));
            widgets::empty_list(text, on_clear, cx).into_any_element()
        } else {
            self.rows_element(&theme, cx)
        };

        v_flex()
            .key_context(PAGE_CONTEXT)
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let focus = this.search.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }))
            .size_full()
            .gap_3()
            .child(self.toolbar(running, default, &theme, cx))
            .child(
                widgets::card(&theme)
                    .id("logs-card")
                    .role(Role::Group)
                    .aria_label("日志")
                    .when(focus_visible, |el| el.border_color(theme.ring))
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(body)
                    .child(self.footer(running, &theme, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(seq: u64, raw: &[&str]) -> Vec<Arc<Line>> {
        raw.iter().enumerate().map(|(i, raw)| Arc::new(Line::parse_output(seq + i as u64, raw, None))).collect()
    }

    #[test]
    fn the_startup_output_drops_only_the_lines_the_log_starts_with() {
        let startup = lines(0, &["INFO[0003] router: updated", "INFO[0018] api started", "INFO[0018] sing-box started (18.01s)"]);
        let log: VecDeque<_> = lines(1 << 32, &["INFO[0018] api started", "INFO[0018] sing-box started (18.01s)", "INFO[0019] later"]).into();
        assert_eq!(overlap(&startup, &log), 2);
        assert_eq!(overlap(&startup, &log.iter().skip(1).cloned().collect()), 1);
        // A log that no longer starts with them, or a line at another second, is no repeat.
        assert_eq!(overlap(&startup, &log.iter().skip(2).cloned().collect()), 0);
        assert_eq!(overlap(&startup, &lines(1 << 32, &["INFO[0019] api started"]).into()), 0);
        assert_eq!(overlap(&startup, &VecDeque::new()), 0);
        assert_eq!(overlap(&[], &log), 0);
    }
}

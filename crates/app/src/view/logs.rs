//! The log tab: the core's log, filtered by level and text; follows new lines while scrolled to
//! the end. Clicking a line copies it.

use std::rc::Rc;

use app_state::core::logs::{Level, Line};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, Context, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, Render, Role,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div, px,
    uniform_list,
};

use super::widgets;
use crate::model::Model;

/// Minimum level shown.
const LEVELS: [(Level, &str); 4] =
    [(Level::Trace, "全部"), (Level::Info, "信息"), (Level::Warn, "警告"), (Level::Error, "错误")];

pub struct LogsView {
    model: Entity<Model>,
    level: Level,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// The filtered lines and what they were built from: (log version, level, query).
    rows: Rc<Vec<Line>>,
    rows_key: Option<(u64, Level, SharedString)>,
}

impl LogsView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索日志").clean_on_escape());
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self { model, level: Level::Trace, search, scroll: UniformListScrollHandle::new(), rows: Rc::default(), rows_key: None }
    }

    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let logs = self.model.read(cx).logs.borrow();
        let key = (logs.version, self.level, query.clone());
        if self.rows_key.as_ref() == Some(&key) {
            return;
        }
        let query = query.trim().to_lowercase();
        let rows: Vec<Line> = logs
            .lines()
            .iter()
            .filter(|l| l.level >= self.level && (query.is_empty() || l.message.to_lowercase().contains(&query)))
            .cloned()
            .collect();
        drop(logs);
        // Keep following the end if the list was there (or could not scroll yet).
        let at_end = self.scroll.is_scrolled_to_end() != Some(false);
        let grew = rows.len() != self.rows.len() || rows.last().map(|l| l.seq) != self.rows.last().map(|l| l.seq);
        self.rows = Rc::new(rows);
        self.rows_key = Some(key);
        if at_end && grew && !self.rows.is_empty() {
            self.scroll.scroll_to_item(self.rows.len() - 1, ScrollStrategy::Bottom);
        }
    }
}

fn level_color(level: Level, theme: &Theme) -> Hsla {
    match level {
        Level::Trace | Level::Debug => theme.muted_foreground,
        Level::Info => theme.foreground,
        Level::Warn => theme.warning,
        Level::Error | Level::Fatal => theme.danger,
    }
}

fn row(ix: usize, line: &Line, theme: &Theme) -> AnyElement {
    let text = line.message.clone();
    h_flex()
        .id(("log", ix))
        .role(Role::ListItem)
        .aria_label(SharedString::from(line.message.clone()))
        .w_full()
        .h(px(20.))
        .px_2()
        .gap_2()
        .text_xs()
        .font_family("Menlo")
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .child(div().w(px(40.)).flex_shrink_0().text_color(level_color(line.level, theme)).child(line.level.name()))
        .child(div().flex_1().min_w_0().truncate().text_color(level_color(line.level.max(Level::Info), theme)).child(line.message.clone()))
        .into_any_element()
}

impl Render for LogsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_rows(cx);
        let m = self.model.read(cx);
        let running = m.runtime.traffic.is_some();
        let total = m.logs.borrow().lines().len();
        let theme = cx.theme().clone();

        let model = self.model.clone();
        let toolbar = h_flex()
            .gap_2()
            .child(
                TabBar::new("log-level")
                    .segmented()
                    .small()
                    .selected_index(LEVELS.iter().position(|(l, _)| *l == self.level).unwrap_or(0))
                    .children(LEVELS.map(|(_, label)| Tab::new().label(label)))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.level = LEVELS[*index].0;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&self.search).small().cleanable(true)))
            .child(
                Button::new("clear-logs")
                    .small()
                    .label("清空")
                    .disabled(!running || total == 0)
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.clear_logs(cx))),
            );
        let summary = div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("共 {total} 行 · 显示 {} 行 · 点击一行复制", self.rows.len()));

        let list = if self.rows.is_empty() {
            let text = if !running { "核心运行后显示日志。" } else { "没有日志。" };
            div().flex_1().p_3().text_sm().text_color(theme.muted_foreground).child(text).into_any_element()
        } else {
            let list = uniform_list(
                "logs",
                self.rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let theme = cx.theme();
                    range.filter_map(|ix| this.rows.get(ix).map(|l| row(ix, l, theme))).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full();
            div()
                .id("log-list")
                .role(Role::List)
                .aria_label("日志")
                .relative()
                .flex_1()
                .min_h_0()
                .py_1()
                .child(list)
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };

        v_flex().size_full().gap_3().child(toolbar).child(
            widgets::card(&theme)
                .p_0()
                .gap_0()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(list)
                .child(div().px_3().py_1p5().flex_shrink_0().border_t_1().border_color(theme.border).child(summary)),
        )
    }
}

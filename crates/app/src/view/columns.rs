use std::rc::Rc;

use app_state::columns::{Columns, Table};
use gpui_kit::base::{InteractiveElementExt as _, ResizeHandleState, resize_handle};
use gpui_kit::component::{Theme, h_flex};
use gpui_kit::{AppContext as _, Axis, Context, Div, DragMoveEvent, EmptyView, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Stateful, Styled, div, px};

use super::widgets::{accent_color, hairline};
use crate::model::Model;

pub(super) trait ResizesColumns: Sized + 'static {
    fn model(&self) -> &Entity<Model>;
    fn dragged_columns(&mut self) -> &mut Option<Columns>;
}

#[derive(Clone, Copy)]
struct Divider(Table, usize);

#[derive(Clone)]
pub(super) struct Layout {
    table: Table,
    shown: Rc<[usize]>,
    widths: Rc<[f32]>,
    start: f32,
    gap: f32,
    space: f32,
}

impl Layout {
    pub(super) fn new(columns: &Columns, table: Table, shown: impl IntoIterator<Item = usize>, start: f32, gap: f32, room: f32) -> Self {
        let shown: Rc<[usize]> = shown.into_iter().collect();
        let space = room - gap * (shown.len() - 1) as f32;
        let widths = columns.widths(table, &shown, space).into();
        Self { table, shown, widths, start, gap, space }
    }

    pub(super) fn shown(&self) -> &[usize] {
        &self.shown
    }

    pub(super) fn shows(&self, column: usize) -> bool {
        self.shown.contains(&column)
    }

    pub(super) fn width(&self, column: usize) -> f32 {
        self.shown.iter().position(|&shown| shown == column).map_or(0., |at| self.widths[at])
    }

    pub(super) fn cell(&self, column: usize) -> Div {
        div().flex_shrink_0().w(px(self.width(column))).truncate()
    }

    fn left(&self, at: usize) -> f32 {
        self.start + self.widths[..at].iter().map(|width| width + self.gap).sum::<f32>()
    }

    pub(super) fn resizable<V: ResizesColumns>(&self, head: Stateful<Div>, theme: &Theme, cx: &Context<V>) -> Stateful<Div> {
        let layout = self.clone();
        head.relative().children((0..self.widths.len() - 1).map(|at| self.handle(at, theme, cx))).on_drag_move(cx.listener(move |view: &mut V, event: &DragMoveEvent<Divider>, _, cx| {
            let Divider(table, at) = *event.drag(cx);
            if table != layout.table {
                return;
            }
            let width = f32::from(event.event.position.x - event.bounds.left()) - layout.left(at) - layout.gap / 2.;
            let saved = view.model().read(cx).settings.columns.clone();
            view.dragged_columns().get_or_insert(saved).resize(table, &layout.shown, layout.space, at, width);
            cx.notify();
        }))
    }

    fn handle<V: ResizesColumns>(&self, at: usize, theme: &Theme, cx: &Context<V>) -> Div {
        let (table, line, active) = (self.table, hairline(theme), accent_color());
        div().absolute().top_0().h_full().left(px(self.left(at) + self.widths[at] + self.gap / 2.)).child(
            resize_handle(("column-divider", at), Axis::Horizontal)
                .on_drag(Divider(table, at), |_, _, _, cx| cx.new(|_| EmptyView))
                .with_appearance(Rc::new(move |handle, _, _| {
                    let engaged = handle.state() != ResizeHandleState::Idle;
                    Some(h_flex().flex_none().h_full().child(div().w(px(1.)).h(px(12.)).bg(if engaged { active } else { line })).into_any_element())
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| save(view, cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _, _, cx| save(view, cx)))
                .on_double_click(cx.listener(move |view: &mut V, _, _, cx| {
                    view.model().clone().update(cx, |m, cx| {
                        let mut columns = m.settings.columns.clone();
                        columns.reset(table);
                        m.set_columns(columns, cx);
                    });
                })),
        )
    }
}

fn save<V: ResizesColumns>(view: &mut V, cx: &mut Context<V>) {
    if let Some(columns) = view.dragged_columns().take() {
        view.model().clone().update(cx, |m, cx| m.set_columns(columns, cx));
        cx.notify();
    }
}

pub(super) fn head(id: &'static str, height: f32, padding: f32, gap: f32, theme: &Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(height))
        .px(px(padding))
        .gap(px(gap))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(hairline(theme))
}

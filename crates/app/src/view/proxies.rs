//! The proxy groups page: each group is a section with its
//! name, kind, member count, a speed test and a disclosure arrow; expanded, its members are a grid
//! of cards, collapsed a row of dots colored by delay.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use app_state::core::{Group, Item, Snapshot};
use app_state::format;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, AppContext, Context, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels,
    Background, Render, Role, ScrollHandle, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, Window, canvas, div, px, radians,
};

use super::widgets::RaisedButton as _;
use super::widgets::{
    DIALOG_CHROME, FOCUS_RING_ROOM, Pressable, action_button, card, card_border, card_shadow, centered_top, control_border, control_border_hover,
    delay_color, measure, quiet_button, raised_background, raised_hover, raised_shadow, sky_color, tint, tint_ink, ui_spring,
    word_fill,
};
use crate::assets::AppIcon;
use crate::model::Model;

/// The narrowest a node card gets before the grid drops a column.
const CARD_MIN_WIDTH: f32 = 176.;
const CARD_GAP: f32 = 10.;

/// The natural heights of a group's two bodies, measured as they are laid out, for the fold to
/// spring between.
#[derive(Clone, Copy, Default)]
pub struct Measured {
    dots: f32,
    grid: f32,
}

/// Per group tag; kept by the main view across frames.
pub type Heights = Rc<RefCell<HashMap<String, Measured>>>;

/// `width` is the content width the page gets, for the number of columns.
pub fn groups(model: &Entity<Model>, runtime: &Snapshot, heights: &Heights, width: Pixels, theme: &Theme, cx: &App) -> AnyElement {
    if runtime.groups.is_empty() {
        let text = if runtime.traffic.is_some() { "当前配置无代理组" } else { "核心未运行" };
        return card(theme).child(div().text_sm().text_color(theme.muted_foreground).child(text)).into_any_element();
    }
    let columns = ((f32::from(width) + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor().max(1.) as u16;
    v_flex()
        .gap_6()
        .child(toolbar(model, runtime, theme, cx))
        .child(
            v_flex()
                .id("groups")
                .role(Role::List)
                .aria_label("代理组")
                .gap_6()
                .children(runtime.groups.iter().enumerate().map(|(i, g)| group(model, i, g, runtime, heights, columns, cx))),
        )
        .into_any_element()
}

/// How many groups and nodes there are, and expanding or collapsing them all at once.
fn toolbar(model: &Entity<Model>, runtime: &Snapshot, theme: &Theme, cx: &App) -> impl IntoElement {
    let nodes: usize = runtime.groups.iter().map(|g| g.items.len()).sum();
    let all_expanded = runtime.groups.iter().all(|g| g.expanded);
    let all_collapsed = runtime.groups.iter().all(|g| !g.expanded);
    let (expand_model, collapse_model) = (model.clone(), model.clone());
    h_flex()
        .gap_1()
        .child(
            div()
                .flex_1()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("{} 个策略组 · {nodes} 个节点", runtime.groups.len())),
        )
        .child(
            quiet_button("expand-all", cx)
                .icon(Icon::new(AppIcon::ExpandAll))
                .label("全部展开")
                .disabled(all_expanded)
                .on_click(move |_, _, cx| expand_model.update(cx, |m, cx| m.set_all_expanded(true, cx))),
        )
        .child(
            quiet_button("collapse-all", cx)
                .icon(Icon::new(AppIcon::CollapseAll))
                .label("全部收起")
                .disabled(all_collapsed)
                .on_click(move |_, _, cx| collapse_model.update(cx, |m, cx| m.set_all_expanded(false, cx))),
        )
}

fn group(
    model: &Entity<Model>,
    i: usize,
    g: &Group,
    runtime: &Snapshot,
    heights: &Heights,
    columns: u16,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    // 0 folded, 1 unfolded; the header and the body share one motion.
    let fold = || SpringAnimation::new(ui_spring()).to(if g.expanded { 1.0_f32 } else { 0. });
    let spring_id = |part: &str| SharedString::from(format!("{part}-{}", g.tag));
    let testing = runtime.testing.contains(&g.tag);
    let (toggle_model, test_model) = (model.clone(), model.clone());
    let (toggle_tag, test_tag) = (g.tag.clone(), g.tag.clone());

    let test = quiet_button(("url-test", i), cx)
        .accessibility_label(SharedString::from(format!("测速 {}", g.tag)))
        .icon(Icon::new(AppIcon::Lightning))
        .loading(testing)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            test_model.update(cx, |m, cx| m.url_test(&test_tag, cx))
        });

    let header = h_flex()
        .id(("group-header", i))
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{} {}", if g.expanded { "收起" } else { "展开" }, g.tag)))
        .aria_expanded(g.expanded)
        .gap_2()
        .rounded(px(super::widgets::CHIP_RADIUS))
        .pressable(theme)
        .cursor_pointer()
        .on_click(move |_, _, cx| toggle_model.update(cx, |m, cx| m.toggle_group(&toggle_tag, cx)))
        .child(div().min_w_0().truncate().text_base().font_weight(FontWeight::SEMIBOLD).child(g.tag.clone()))
        .child(div().flex_shrink_0().text_sm().text_color(muted).child(format::outbound_kind(&g.kind)))
        .child(div().flex_1())
        // Collapsed, the dots alone do not say which node is in use.
        .child(
            div()
                .max_w(px(220.))
                .truncate()
                .text_sm()
                .text_color(muted)
                .child(g.selected.clone())
                .with_spring(spring_id("fold-selected"), fold(), |el, v| {
                    let shown = (1. - v).clamp(0., 1.);
                    el.opacity(shown).when(shown <= 0.001, |el| el.invisible())
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .min_w(px(24.))
                .px_2()
                .rounded_full()
                .bg(theme.foreground.opacity(0.06))
                .text_xs()
                .text_center()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(g.items.len().to_string()),
        )
        .child(test)
        .child(div().flex_shrink_0().p_1().text_color(muted).with_spring(spring_id("fold-chevron"), fold(), |el, v| {
            el.child(Icon::new(AppIcon::CaretDown).size(px(15.)).rotate(radians(std::f32::consts::PI * v.clamp(0., 1.))))
        }));

    // Both bodies stay laid out, stacked, so each keeps a measured height; the box between them
    // springs from one height to the other and clips, the grid fading in as the dots fade out.
    let grid = div()
        .id(("nodes", i))
        .role(Role::RadioGroup)
        .aria_label(SharedString::from(g.tag.clone()))
        .grid()
        .grid_cols(columns)
        .gap(px(CARD_GAP))
        .children(
            g.items
                .iter()
                .enumerate()
                .map(|(j, item)| node(model, SharedString::from(format!("node-{i}-{j}")), g, item, false, theme)),
        );
    let dots = h_flex()
        .flex_wrap()
        .gap(px(5.))
        .children(g.items.iter().map(|item| node_dot(item, item.tag == g.selected, theme)));
    let measured = heights.borrow().get(&g.tag).copied().unwrap_or_default();
    let (grid_heights, dots_heights) = (heights.clone(), heights.clone());
    let (grid_tag, dots_tag) = (g.tag.clone(), g.tag.clone());
    // The bodies sit inside the clip's ring room: absolute, they take it as an inset.
    let body = div().relative().m(px(-FOCUS_RING_ROOM)).overflow_hidden().with_spring(spring_id("fold"), fold(), move |el, v| {
        // No overshoot past the content: a box that bulges and snaps back reads as a glitch.
        let open: f32 = v.clamp(0., 1.);
        // The dots are gone by the first third of the unfold and back in the last third of the fold.
        let dots_shown = (1. - open * 3.).max(0.);
        el.h(px(measured.dots + (measured.grid - measured.dots) * open + 2. * FOCUS_RING_ROOM))
            .child(layer(grid, open, move |h| &mut h.grid, grid_heights, grid_tag))
            .child(layer(dots, dots_shown, move |h| &mut h.dots, dots_heights, dots_tag))
    });

    v_flex()
        .id(("group", i))
        .role(Role::ListItem)
        .aria_label(SharedString::from(g.tag.clone()))
        .gap_3()
        .child(header)
        .child(body)
}

/// One of a group's bodies at the top of the folding box, inside its room, faded to `shown`, its
/// natural height written to `slot` of the group's [`Measured`]. A body faded out is hidden, so
/// its cards take no clicks; it stays laid out and measured.
fn layer(
    body: impl IntoElement,
    shown: f32,
    slot: impl Fn(&mut Measured) -> &mut f32 + 'static,
    heights: Heights,
    tag: String,
) -> impl IntoElement {
    div()
        .absolute()
        .top(px(FOCUS_RING_ROOM))
        .left(px(FOCUS_RING_ROOM))
        .right(px(FOCUS_RING_ROOM))
        .child(div().opacity(shown).when(shown <= 0.001, |el| el.invisible()).child(body))
        .child(
            canvas(
                move |bounds, window, _| {
                    let height = f32::from(bounds.size.height);
                    let mut heights = heights.borrow_mut();
                    let value = slot(heights.entry(tag).or_default());
                    if (*value - height).abs() > 0.5 {
                        *value = height;
                        window.refresh();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
}

fn delay_text(delay: u32) -> impl IntoElement {
    div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD).text_color(delay_color(delay)).child(format!("{delay}ms"))
}

/// A member of an expanded group: its name, then its kind and delay.
fn node(model: &Entity<Model>, id: impl Into<ElementId>, g: &Group, item: &Item, in_dialog: bool, theme: &Theme) -> impl IntoElement {
    let selected = item.tag == g.selected;
    let clickable = g.selectable && !selected;
    // In the dialog a node is a raised control on the white surface; on the page, a small card.
    let (base_bg, base_border, hover_bg, active_bg): (Background, _, _, _) = if in_dialog {
        let hover = raised_hover(theme);
        (raised_background(theme), control_border(theme), hover, hover.blend(theme.foreground.opacity(0.04)))
    } else {
        (theme.background.into(), card_border(theme), theme.list_hover, theme.background.blend(theme.foreground.opacity(0.06)))
    };
    let hover_border = control_border_hover(theme);
    let shadow = if in_dialog { raised_shadow(theme) } else { card_shadow(theme) };
    let sky = sky_color();
    let selected_bg = if in_dialog { word_fill(sky) } else { tint(sky, theme) };
    let (model, group_tag, item_tag) = (model.clone(), g.tag.clone(), item.tag.clone());
    v_flex()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(SharedString::from(item.tag.clone()))
        .aria_selected(selected)
        .min_w_0()
        .px_3()
        .py_2p5()
        .gap_1()
        .rounded(px(super::widgets::TILE_RADIUS))
        .border_1()
        .border_color(if selected { sky.opacity(0.42) } else { base_border })
        .bg(if selected { selected_bg.into() } else { base_bg })
        .when(!selected, |el| el.shadow(shadow))
        .when(clickable, |el| {
            el.pressable(theme)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg).border_color(hover_border))
                .active(move |s| s.bg(active_bg))
                .on_click(move |_, _, cx: &mut App| model.update(cx, |m, cx| m.select_outbound(&group_tag, &item_tag, cx)))
        })
        .child(
            h_flex()
                .gap_1p5()
                .child(div().flex_1().min_w_0().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).truncate().child(item.tag.clone()))
                .when(in_dialog && selected, |el| {
                    el.child(div().flex_shrink_0().text_color(tint_ink(sky, theme)).child(Icon::new(AppIcon::Check).size(px(13.))))
                }),
        )
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(format::outbound_kind(&item.kind)))
                .children(item.delay.map(delay_text)),
        )
}

/// Opens a centered dialog showing `tag`'s members and its speed test.
pub fn open_dialog(model: Entity<Model>, tag: String, window: &mut Window, cx: &mut App) {
    let title = SharedString::from(tag.clone());
    let view = cx.new(|cx| GroupDialog::new(model, tag, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let top = centered_top(window, view.read(cx).height.get() + DIALOG_CHROME);
        dialog.title(title.clone()).w(px(580.)).margin_top(top).entrance(DialogEntrance::FadeSlide).child(view.clone())
    });
}

struct GroupDialog {
    model: Entity<Model>,
    tag: String,
    scroll: ScrollHandle,
    /// The selected node, brought into view once the grid has been laid out.
    reveal: Option<usize>,
    height: Rc<Cell<f32>>,
}

impl GroupDialog {
    fn new(model: Entity<Model>, tag: String, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let group = model.read(cx).runtime.groups.iter().find(|g| g.tag == tag);
        let rows = group.map_or(1, |g| g.items.len().div_ceil(3).max(1));
        let grid = (rows as f32 * 58. + rows.saturating_sub(1) as f32 * CARD_GAP).min(380.);
        let reveal = group.and_then(|g| g.items.iter().position(|item| item.tag == g.selected));
        Self {
            model,
            tag,
            scroll: ScrollHandle::new(),
            reveal,
            height: Rc::new(Cell::new(41. + grid)),
        }
    }
}

impl Render for GroupDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The handle scrolls only a grid it has seen laid out as scrolling: the first frame lays
        // it out, the next one brings the selected node into view.
        if let Some(ix) = self.reveal.take() {
            cx.on_next_frame(window, move |this, _, cx| {
                this.scroll.scroll_to_item(ix);
                cx.notify();
            });
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let m = self.model.read(cx);
        let Some(g) = m.runtime.groups.iter().find(|g| g.tag == self.tag) else {
            window.defer(cx, |window, cx| window.close_dialog(cx));
            return div().into_any_element();
        };
        let testing = m.runtime.testing.contains(&g.tag);
        let test_model = self.model.clone();
        let test_tag = g.tag.clone();
        let test = action_button("dialog-url-test", cx)
            .icon(Icon::new(AppIcon::Lightning))
            .label("测速")
            .accessibility_label(SharedString::from(format!("测速 {}", g.tag)))
            .loading(testing)
            .disabled_raised(testing)
            .on_click(move |_, _, cx| test_model.update(cx, |m, cx| m.url_test(&test_tag, cx)));

        let header = h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(muted)
                    .child(format!("{} · {} 个节点", format::outbound_kind(&g.kind), g.items.len())),
            )
            .child(test);

        // The grid scrolls itself, so the handle can bring a node into view; the room around it
        // keeps the nodes' shadows inside the scroll area, its margin keeps it in line.
        let grid = div()
            .id("dialog-nodes")
            .role(Role::RadioGroup)
            .aria_label(SharedString::from(g.tag.clone()))
            .mx(px(-FOCUS_RING_ROOM))
            .p(px(FOCUS_RING_ROOM))
            .max_h(px(386.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .grid()
            .grid_cols(3)
            .gap(px(CARD_GAP))
            .children(
                g.items
                    .iter()
                    .enumerate()
                    .map(|(j, item)| node(&self.model, SharedString::from(format!("dialog-node-{j}")), g, item, true, theme)),
            );

        v_flex()
            .relative()
            .gap_3()
            .child(measure(self.height.clone()))
            .child(header)
            .child(grid)
            .into_any_element()
    }
}

/// A member of a collapsed group: a dot colored by its delay, grey untested; the selected one
/// has a white center.
fn node_dot(item: &Item, selected: bool, theme: &Theme) -> impl IntoElement {
    let color = item.delay.map_or(theme.muted_foreground.opacity(0.55), delay_color);
    div()
        .flex_shrink_0()
        .size(px(10.))
        .rounded(px(3.))
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |el| el.child(div().size(px(4.)).rounded_full().bg(gpui_kit::white())))
}

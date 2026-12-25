use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use app_state::core::groups::{self, ALL_GROUPS_TEST, DelayReadout, GroupOrder};
use app_state::core::{Group, Item, SessionId, Snapshot};
use app_state::format;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ScrollBounce;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    KeyBinding, KeyDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, anchored, deferred, div,
    point, px,
};

use super::widgets::{
    CARD_RADIUS, CONTROL_HEIGHT, CONTROL_RADIUS, TILE_RADIUS, choice_tile, master_background, master_row, Pressable, Segmented, TabFocus, card, control_hover, control_press, delay_color, delay_ink, flag_text, flagged, flagged_width, layer,
    focus_ring, hairline, icon_ink, inset_background, accent_color, accent_ink, quiet_button, secondary_ink, tab_key, tabular, text_input,
    middle_text, text_width, tooltip, untested_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

gpui_kit::actions!(proxies, [FocusSearch]);

const PAGE_CONTEXT: &str = "Proxies";

const MASTER_WIDTH: f32 = 260.;
const MASTER_HEADER: f32 = 46.;
const GROUP_ROW_HEIGHT: f32 = 58.;
const DETAIL_PADDING_X: f32 = 20.;
const SEARCH_WIDTH: f32 = 220.;
const CARD_MIN_WIDTH: f32 = 172.;
const CARD_GAP: f32 = 10.;
const NODE_HEIGHT: f32 = 59.;
const ROW_STEP: f32 = NODE_HEIGHT + CARD_GAP;
const BODY_TOP: f32 = 14.;
const BODY_BOTTOM: f32 = 16.;
const SECTION_GAP: f32 = 16.;
const SECTION_TITLE: f32 = 16.;
const SECTION_TITLE_GAP: f32 = 8.;
const NODE_PADDING_X: f32 = 13.;
const FLAG: f32 = 14.;

pub(super) const ORDERS: [(GroupOrder, &str); 2] = [(GroupOrder::Default, "默认"), (GroupOrder::Delay, "延迟")];

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(super::secondary!("f"), FocusSearch, Some(PAGE_CONTEXT))]);
}

fn group_icon(kind: &str) -> AppIcon {
    match kind {
        "urltest" => AppIcon::Lightning,
        "selector" => AppIcon::Send,
        _ => AppIcon::Proxies,
    }
}

pub(super) fn delay_text(ms: Option<u32>, theme: &Theme) -> Div {
    let el = div().flex_shrink_0().text_size(px(11.5)).font_features(tabular());
    match ms {
        Some(ms) => el.font_weight(FontWeight::SEMIBOLD).text_color(delay_ink(ms, theme)).child(format::delay(ms)),
        None => el.text_color(theme.muted_foreground.opacity(0.68)).child("—"),
    }
}

pub(super) fn search_field(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = cx.theme();
    text_input(state, cx).cleanable(true).prefix(Icon::new(AppIcon::Search).size(px(13.5)).text_color(theme.muted_foreground))
}

pub(super) fn match_count(shown: usize, total: usize, theme: &Theme) -> Div {
    div().flex_shrink_0().text_size(px(12.)).font_features(tabular()).text_color(theme.muted_foreground).child(format!("匹配 {shown} / {total}"))
}

fn group_size(g: &Group, shown: Option<usize>, theme: &Theme) -> Div {
    match shown {
        Some(shown) => match_count(shown, g.items.len(), theme),
        None => div()
            .flex_shrink_0()
            .text_size(px(12.))
            .font_features(tabular())
            .text_color(theme.muted_foreground)
            .child(format!("{} · {} 项", format::outbound_kind(&g.kind), g.items.len())),
    }
}

fn group_test_label(filtering: bool) -> &'static str {
    if filtering { "整组测速" } else { "测速" }
}

pub(super) fn test_button(
    id: &'static str, label: &'static str, aria: SharedString, busy: bool, filled: bool, theme: &Theme,
    on_click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let fill = inset_background(theme);
    let (hover, press) = if filled {
        (layer(fill, control_hover(theme)), layer(fill, control_press(theme)))
    } else {
        (control_hover(theme), control_press(theme))
    };
    let icon = if busy {
        Spinner::new().color(accent_color()).with_size(px(13.)).into_any_element()
    } else {
        div().text_color(accent_ink(theme)).child(Icon::new(AppIcon::Lightning).size(px(13.))).into_any_element()
    };
    let base = h_flex()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(aria)
        .flex_shrink_0()
        .h(px(if filled { CONTROL_HEIGHT } else { 26. }))
        .px(px(if filled { 11. } else { 8. }))
        .rounded(px(CONTROL_RADIUS))
        .when(filled, |el| el.bg(fill))
        .text_size(px(if filled { 12.5 } else { 12. }))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if filled { theme.foreground } else { secondary_ink(theme) })
        .when(!busy, |el| el.pressable(theme).cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(press)).on_click(move |_, _, cx| on_click(cx)));
    super::press::Surface::new(base, !busy, move |depth, _| {
        h_flex().relative().top(px(depth)).gap(px(5.)).child(icon).child(label)
    })
}

pub struct ProxiesView {
    model: Entity<Model>,
    selected: Option<String>,
    order: GroupOrder,
    search: Entity<InputState>,
    master_scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    master_focus: TabFocus,
    node_focus: RefCell<NodeFocus>,
}

impl ProxiesView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索组内节点").clean_on_escape());
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.detail_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        })
        .detach();
        Self {
            model,
            selected: None,
            order: GroupOrder::Default,
            search,
            master_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            master_focus: TabFocus::default(),
            node_focus: RefCell::default(),
        }
    }

    fn pick_group(&mut self, tag: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(tag.as_str()) {
            self.selected = Some(tag);
            self.node_focus.borrow_mut().current = None;
            self.detail_scroll.set_offset(point(px(0.), px(0.)));
            cx.notify();
        }
    }

    fn master(&self, runtime: &Snapshot, active_ix: usize, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let count = runtime.groups.len();
        let testing_all = runtime.testing.contains_key(ALL_GROUPS_TEST);
        let (model, session) = (self.model.clone(), runtime.session);
        let test_all = test_button("url-test-all", "全部测速", "全部测速".into(), testing_all, false, theme, move |cx| {
            model.update(cx, |m, cx| m.url_test_all_groups(session, cx))
        });

        let header = h_flex()
            .h(px(MASTER_HEADER))
            .pl(px(14.))
            .pr(px(10.))
            .flex_shrink_0()
            .justify_between()
            .gap_2()
            .border_b_1()
            .border_color(hairline(theme))
            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).font_features(tabular()).text_color(super::widgets::quiet_ink(theme)).child(format!("{count} 个策略组")))
            .child(test_all);

        let focus = self.master_focus.handles(count, active_ix, cx);
        let tags: Rc<[String]> = runtime.groups.iter().map(|g| g.tag.clone()).collect();
        let accent = accent_color();
        let ring = theme.ring;
        let muted = theme.muted_foreground;
        let rows = runtime.groups.iter().enumerate().map(|(index, g)| {
            let active = index == active_ix;
            let delay = groups::group_delay(runtime, g);
            let picked_is_group = runtime.groups.iter().any(|other| other.tag == g.selected);
            let dot = if active || picked_is_group { accent } else { delay.map_or(untested_color(theme), delay_color) };
            let (keys, all_tags) = (focus.clone(), tags.clone());
            let clicked_tag = g.tag.clone();

            let row = v_flex()
                .id(("group-tab", index))
                .test_support()
                .role(Role::Tab)
                .aria_label(SharedString::from(g.tag.clone()))
                .aria_selected(active)
                .track_focus(&focus[index])
                .focus_visible(move |s| s.shadow(focus_ring(ring)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let Some(next) = tab_key(&event.keystroke.key, index, count, true) else { return };
                    this.pick_group(all_tags[next].clone(), cx);
                    window.focus(&keys[next], cx);
                    cx.stop_propagation();
                }))
                .flex_shrink_0()
                .h(px(GROUP_ROW_HEIGHT))
                .px(px(12.))
                .py(px(9.))
                .justify_between()
                .rounded(px(TILE_RADIUS));
            master_row(row, active, GROUP_ROW_HEIGHT, theme)
                .on_click(cx.listener(move |this, _, _, cx| this.pick_group(clicked_tag.clone(), cx)))
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            flagged(&g.tag, 15.)
                                .flex_1()
                                .text_size(px(13.5))
                                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .font_features(tabular())
                                .text_color(muted)
                                .child(format!("{} · {}", format::outbound_kind(&g.kind), g.items.len())),
                        ),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1p5()
                                .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(dot))
                                .child(
                                    flagged(&g.selected, 13.)
                                        .text_size(px(12.))
                                        .map(|el| if active { el.font_weight(FontWeight::MEDIUM).text_color(secondary_ink(theme)) } else { el.text_color(muted) }),
                                ),
                        )
                        .child(delay_text(delay, theme)),
                )
        });

        v_flex()
            .id("groups-master")
            .w(px(MASTER_WIDTH))
            .h_full()
            .flex_shrink_0()
            .rounded_l(px(CARD_RADIUS))
            .bg(master_background(theme))
            .child(header)
            .child(
                v_flex()
                    .id("groups")
                    .role(Role::TabList)
                    .aria_label("策略组")
                    .flex_1()
                    .min_h_0()
                    .p(px(8.))
                    .gap(px(4.))
                    .overflow_y_scroll()
                    .track_scroll(&self.master_scroll)
                    .children(rows),
            )
    }

    fn detail(&self, runtime: &Snapshot, g: &Group, grid_width: f32, theme: &Theme, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let muted = theme.muted_foreground;
        let picked = self.model.read(cx).picks.node(g);
        let query = self.search.read(cx).value();
        let filtering = !query.trim().is_empty();
        let (policies, nodes) = groups::partition_items(runtime, g, &query, self.order);
        let empty = policies.is_empty() && nodes.is_empty();
        let testing = runtime.is_group_testing(&g.tag);
        let test_label = group_test_label(filtering);
        let (test_model, session) = (self.model.clone(), runtime.session);
        let test_tag = g.tag.clone();
        let test = test_button("group-url-test", test_label, SharedString::from(format!("{test_label} {}", g.tag)), testing, true, theme, move |cx| {
            test_model.update(cx, |m, cx| m.url_test(session, &test_tag, cx))
        });

        let order_ix = ORDERS.iter().position(|(o, _)| *o == self.order).unwrap_or(0);
        let sort = Segmented::new(
            "group-sort",
            ORDERS.map(|(_, label)| label),
            order_ix,
            cx.listener(|this, index: &usize, _, cx| {
                let next = ORDERS[*index].0;
                if this.order != next {
                    this.order = next;
                    this.detail_scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            }),
        );

        let header = v_flex()
            .px(px(DETAIL_PADDING_X))
            .pt(px(15.))
            .pb(px(13.))
            .gap(px(10.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(hairline(theme))
            .child(
                h_flex()
                    .h(px(28.))
                    .justify_between()
                    .gap_3()
                    .child(group_title(&g.tag, &g.kind, theme).flex_1())
                    .child(group_size(g, filtering.then_some(policies.len() + nodes.len()), theme))
                    .child(test),
            )
            .child(
                h_flex()
                    .h(px(30.))
                    .justify_between()
                    .gap_2p5()
                    .child(div().w(px(SEARCH_WIDTH)).child(search_field(&self.search, cx).aria_label("搜索组内节点")))
                    .child(sort),
            );

        let columns = columns_for(grid_width);
        let all: Vec<&Item> = policies.iter().chain(&nodes).copied().collect();
        let (focus, tab_stop) = self.node_focus.borrow_mut().handles(&all, picked, window, cx);
        let grid = Grid {
            model: &self.model,
            runtime,
            group: g,
            picked,
            focus,
            tab_stop,
            sections: [policies.len(), nodes.len()].into_iter().filter(|len| *len > 0).collect(),
            columns: usize::from(columns),
            tile_width: tile_width(grid_width, columns),
            keyboard: window.last_input_was_keyboard(),
            window,
            theme,
        };
        let first_node = policies.len();
        let heading = SECTION_TITLE + SECTION_TITLE_GAP;
        let policies_top = BODY_TOP + heading;
        let policies_height = grid_height(policies.len(), usize::from(columns));
        let nodes_top = if policies.is_empty() { policies_top } else { policies_top + policies_height + SECTION_GAP + heading };
        let content = nodes_top + grid_height(nodes.len(), usize::from(columns)) + BODY_BOTTOM;
        let shown = shown_range(&self.detail_scroll, content, window);
        let section = |id: &'static str, title: &'static str, label: SharedString, first: usize, top: f32, items: Vec<&Item>| {
            v_flex()
                .gap(px(SECTION_TITLE_GAP))
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(SECTION_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_features(tabular())
                        .text_color(muted)
                        .child(format!("{title} · {}", items.len())),
                )
                .child(
                    v_flex()
                        .id(id)
                        .role(Role::RadioGroup)
                        .aria_label(label)
                        .gap(px(CARD_GAP))
                        .children(rows(&grid, id, first, &items, top, &shown)),
                )
        };

        let body = v_flex()
            .id("group-detail-scroll")
            .flex_1()
            .min_h_0()
            .px(px(DETAIL_PADDING_X))
            .pt(px(BODY_TOP))
            .pb(px(BODY_BOTTOM))
            .gap(px(SECTION_GAP))
            .overflow_y_scroll()
            .track_scroll(&self.detail_scroll)
            .when(empty, |el| el.child(div().py_1().text_sm().text_color(muted).child("没有符合条件的节点")))
            .when(!policies.is_empty(), |el| el.child(section("group-policies", "内置策略", "内置策略".into(), 0, policies_top, policies)))
            .when(!nodes.is_empty(), |el| el.child(section("group-nodes", "节点", SharedString::from(g.tag.clone()), first_node, nodes_top, nodes)));

        v_flex().id("group-detail").flex_1().min_w_0().h_full().child(header).child(reveal_focus("group-detail-reveal", &self.detail_scroll, body))
    }
}

fn group_title(tag: &str, kind: &str, theme: &Theme) -> Div {
    h_flex()
        .min_w_0()
        .gap(px(8.))
        .child(div().flex_shrink_0().text_color(icon_ink(theme)).child(Icon::new(group_icon(kind)).size(px(16.))))
        .child(flagged(tag, 18.).text_size(px(16.)).font_weight(FontWeight::BOLD))
}

impl Render for ProxiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        if m.runtime.groups.is_empty() {
            let text = if m.runtime.sampled { "当前配置无策略组" } else { m.awaiting_core() };
            return v_flex()
                .w_full()
                .child(card(theme).child(div().text_sm().text_color(theme.muted_foreground).child(text)))
                .into_any_element();
        }

        let active_ix = self
            .selected
            .as_deref()
            .and_then(|tag| m.runtime.groups.iter().position(|g| g.tag == tag))
            .unwrap_or(0);
        let active_tag = m.runtime.groups[active_ix].tag.clone();
        if self.selected.as_deref() != Some(active_tag.as_str()) {
            self.selected = Some(active_tag);
        }

        let page_width = f32::from(super::content_width(window, cx));
        let grid_width = (page_width - MASTER_WIDTH - 1. - 2. * DETAIL_PADDING_X - 2.).max(CARD_MIN_WIDTH);

        let search = self.search.clone();
        let master = self.master(&m.runtime, active_ix, theme, cx);
        let detail = self.detail(&m.runtime, &m.runtime.groups[active_ix], grid_width, theme, window, cx);

        card(theme)
            .id("proxies")
            .key_context(PAGE_CONTEXT)
            .on_action(move |_: &FocusSearch, window, cx| search.focus_handle(cx).focus(window, cx))
            .flex_row()
            .size_full()
            .p_0()
            .gap_0()
            .overflow_hidden()
            .child(master)
            .child(div().w(px(1.)).h_full().flex_shrink_0().bg(hairline(theme)))
            .child(detail)
            .into_any_element()
    }
}

#[derive(Default)]
struct NodeFocus {
    handles: HashMap<String, FocusHandle>,
    current: Option<String>,
}

impl NodeFocus {
    fn handles(&mut self, items: &[&Item], selected: &str, window: &Window, cx: &App) -> (Rc<[FocusHandle]>, usize) {
        let mut previous = std::mem::take(&mut self.handles);
        let handles: Vec<FocusHandle> = items.iter().map(|item| previous.remove(&item.tag).unwrap_or_else(|| cx.focus_handle())).collect();
        self.handles.extend(items.iter().map(|item| item.tag.clone()).zip(handles.iter().cloned()));
        if let Some(focused) = handles.iter().position(|h| h.is_focused(window)) {
            self.current = Some(items[focused].tag.clone());
        }
        let at = |tag: &str| items.iter().position(|item| item.tag == tag);
        let stop = self.current.as_deref().and_then(at).or_else(|| at(selected)).unwrap_or(0);
        (handles.into_iter().enumerate().map(|(i, h)| h.tab_stop(i == stop)).collect(), stop)
    }
}

fn grid_key(key: &str, index: usize, sections: &[usize], columns: usize) -> Option<usize> {
    let count: usize = sections.iter().sum();
    let last = count.checked_sub(1)?;
    let vertical = |down: bool| {
        let mut rows = Vec::new();
        let mut start = 0;
        for &len in sections {
            rows.extend((0..len).step_by(columns.max(1)).map(|at| start + at..start + (at + columns.max(1)).min(len)));
            start += len;
        }
        let row = rows.iter().position(|row| row.contains(&index))?;
        let next = if down { rows.get(row + 1) } else { row.checked_sub(1).and_then(|row| rows.get(row)) };
        Some(next.map_or(index, |next| (next.start + index - rows[row].start).min(next.end - 1)))
    };
    match key {
        "left" => Some(index.saturating_sub(1)),
        "right" => Some((index + 1).min(last)),
        "home" => Some(0),
        "end" => Some(last),
        "up" => vertical(false),
        "down" => vertical(true),
        _ => None,
    }
}

struct Grid<'a> {
    model: &'a Entity<Model>,
    runtime: &'a Snapshot,
    group: &'a Group,
    picked: &'a str,
    focus: Rc<[FocusHandle]>,
    tab_stop: usize,
    sections: Rc<[usize]>,
    columns: usize,
    tile_width: f32,
    keyboard: bool,
    window: &'a Window,
    theme: &'a Theme,
}

fn grid_height(count: usize, columns: usize) -> f32 {
    (count.div_ceil(columns.max(1)) as f32 * ROW_STEP - CARD_GAP).max(0.)
}

fn shown_range(scroll: &ScrollHandle, content: f32, window: &Window) -> Range<f32> {
    let laid_out = f32::from(scroll.bounds().size.height);
    let height = if laid_out > 0. { laid_out } else { f32::from(window.viewport_size().height) };
    let top = (-f32::from(scroll.offset().y)).clamp(0., (content - height).max(0.));
    top - ROW_STEP..top + height + ROW_STEP
}

fn revealed(view: f32, height: f32, top: f32, bottom: f32) -> f32 {
    view.max((bottom - height).max(0.)).min(top)
}

// Keyboard focus moves only to rendered nodes, so the rows the keys can reach are rendered wherever the grid is scrolled.
fn within_keys(nodes: &Range<usize>, grid: &Grid) -> bool {
    let near = grid.tab_stop.saturating_sub(grid.columns)..=grid.tab_stop + grid.columns;
    nodes.contains(&0) || nodes.contains(&(grid.focus.len() - 1)) || (nodes.start <= *near.end() && nodes.end > *near.start())
}

fn rows(grid: &Grid, id: &'static str, first: usize, items: &[&Item], top: f32, shown: &Range<f32>) -> Vec<Div> {
    items
        .chunks(grid.columns)
        .enumerate()
        .map(|(row, chunk)| {
            let start = row * grid.columns;
            let y = top + row as f32 * ROW_STEP;
            let nodes = first + start..first + start + chunk.len();
            let line = div().flex_shrink_0().h(px(NODE_HEIGHT));
            if (y + NODE_HEIGHT < shown.start || y > shown.end) && !within_keys(&nodes, grid) {
                return line;
            }
            line.grid()
                .grid_cols(grid.columns as u16)
                .gap(px(CARD_GAP))
                .children(chunk.iter().enumerate().map(|(ix, item)| node(grid, SharedString::from(format!("{id}-{}", start + ix)), nodes.start + ix, item)))
        })
        .collect()
}

fn node(grid: &Grid, id: impl Into<ElementId>, index: usize, item: &Item) -> impl IntoElement {
    let Grid { model, runtime, group: g, theme, window, .. } = grid;
    let selected = item.tag == grid.picked;
    let clickable = g.selectable && !selected;
    let readout = groups::item_readout(runtime, item);
    let untested = matches!(readout, DelayReadout::Untested);
    let subtitle = groups::item_subtitle(runtime, item);
    let referenced = runtime.groups.iter().find(|rg| rg.tag == item.tag);
    let accent = accent_ink(theme);
    let (name_ink, name_weight) = if untested && !selected { (secondary_ink(theme), FontWeight::MEDIUM) } else { (theme.foreground, FontWeight::SEMIBOLD) };

    let mark = if selected {
        Some(div().flex_shrink_0().text_color(accent).child(Icon::new(AppIcon::Check).size(px(14.))))
    } else {
        referenced.map(|rg| div().flex_shrink_0().text_color(icon_ink(theme)).child(Icon::new(group_icon(&rg.kind)).size(px(13.))))
    };
    let delay = match readout {
        DelayReadout::Millis(ms) => Some(ms),
        DelayReadout::Dash | DelayReadout::Untested => None,
    };
    let subtitle_weight = if selected { FontWeight::MEDIUM } else { FontWeight::NORMAL };
    let inner = grid.tile_width - 2. * NODE_PADDING_X;
    let name_room = inner - if mark.is_some() { 20. } else { 0. };
    let delay_room = 8. + text_width(&delay.map_or("—".into(), format::delay), 11.5, FontWeight::SEMIBOLD, window);
    let cut = flagged_width(&item.tag, FLAG, 13., name_weight, window) > name_room || text_width(&subtitle, 11.5, subtitle_weight, window) > inner - delay_room;
    let full = cut.then(|| SharedString::from(format!("{}\n{subtitle}", item.tag)));
    let focused = grid.keyboard && grid.focus[index].is_focused(window);

    let (model, session, group_tag, item_tag) = ((*model).clone(), runtime.session, g.tag.clone(), item.tag.clone());
    let (keys, sections, columns) = (grid.focus.clone(), grid.sections.clone(), grid.columns);
    let ring = theme.ring;
    let focus_width = px(2.);
    let base = v_flex()
        .id(id)
        .test_support()
        .role(Role::RadioButton)
        .aria_label(SharedString::from(item.tag.clone()))
        .aria_description(subtitle.clone())
        .aria_selected(selected)
        .min_w_0()
        .h(px(NODE_HEIGHT))
        .border(focus_width)
        .border_color(gpui_kit::transparent_black())
        .rounded(px(TILE_RADIUS))
        .track_focus(&grid.focus[index])
        .focus_visible(move |s| s.border_color(ring))
        .on_key_down(move |event, window, cx| {
            let Some(next) = grid_key(&event.keystroke.key, index, &sections, columns) else { return };
            window.focus(&keys[next], cx);
            cx.stop_propagation();
        })
        .when_some(full.clone(), |el, full| el.tooltip(tooltip(full)))
        .when(clickable, |el| {
            el.cursor_pointer().on_click(move |_, _, cx: &mut App| model.update(cx, |m, cx| m.select_outbound(session, &group_tag, &item_tag, cx)))
        });
    let tile = v_flex().id("face").flex_1().min_w_0().justify_between().rounded(px(TILE_RADIUS));
    let face = choice_tile(tile, selected, clickable, theme)
        .child(
            h_flex()
                .gap_1p5()
                .child(flagged(&item.tag, FLAG).flex_1().text_size(px(13.)).font_weight(name_weight).text_color(name_ink))
                .children(mark),
        )
        .child(
            h_flex()
                .gap_2()
                .text_size(px(11.5))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(subtitle_weight)
                        .text_color(if selected { icon_ink(theme) } else { theme.muted_foreground })
                        .child(middle_text(subtitle)),
                )
                .child(delay_text(delay, theme)),
        )
        .children(full.filter(|_| focused).map(|full| focus_note(full, theme)));
    super::press::Surface::new(base, clickable, move |depth, _| {
        let inset = px(1.5 * depth);
        face.m(inset - focus_width)
            .px(px(NODE_PADDING_X) - inset)
            .pt(px(8.) - inset + px(depth))
            .pb(px(8.) - inset - px(depth))
    })
}

fn focus_note(text: SharedString, theme: &Theme) -> Div {
    let note = div()
        .mt(px(4.))
        .max_w(px(420.))
        .px_2()
        .py_0p5()
        .rounded(theme.radius)
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_md()
        .text_sm()
        .font_weight(FontWeight::NORMAL)
        .text_color(theme.popover_foreground)
        .whitespace_normal()
        .child(flag_text(&text));
    div().absolute().left_0().top_full().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(note)))
}

fn reveal_focus(id: &'static str, scroll: &ScrollHandle, area: impl IntoElement) -> ScrollBounce {
    ScrollBounce::new(id, scroll, area).enabled(false).scroll_wheel(false)
}

fn tile_width(content: f32, columns: u16) -> f32 {
    (content - CARD_GAP * f32::from(columns.saturating_sub(1))) / f32::from(columns.max(1))
}

pub fn open_drawer(model: Entity<Model>, session: Option<SessionId>, tag: Option<String>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| GroupDrawer::new(model, session, tag, window, cx));
    super::drawer::open("策略组", view, window, cx);
}

struct GroupDrawer {
    model: Entity<Model>,
    session: Option<SessionId>,
    tag: Option<String>,
    order: GroupOrder,
    search: Entity<InputState>,
    tabs: ScrollHandle,
    tabs_overflow: bool,
    scroll: ScrollHandle,
    node_focus: NodeFocus,
    reveal: bool,
}

impl GroupDrawer {
    fn new(model: Entity<Model>, session: Option<SessionId>, tag: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索组内节点").clean_on_escape());
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        })
        .detach();
        Self { model, session, tag, order: GroupOrder::Default, search, tabs: ScrollHandle::new(), tabs_overflow: false, scroll: ScrollHandle::new(), node_focus: NodeFocus::default(), reveal: true }
    }

    fn pick(&mut self, tag: String, cx: &mut Context<Self>) {
        if self.tag.as_deref() != Some(tag.as_str()) {
            self.tag = Some(tag);
            self.node_focus.current = None;
            self.reveal = true;
            self.scroll.set_offset(point(px(0.), px(0.)));
            cx.notify();
        }
    }
}

impl Render for GroupDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let m = self.model.read(cx);
        let groups = &m.runtime.groups;
        if m.runtime.session != self.session || groups.is_empty() {
            window.defer(cx, super::drawer::close);
            return div().into_any_element();
        }
        let active_ix = self.tag.as_ref().and_then(|tag| groups.iter().position(|g| &g.tag == tag)).unwrap_or(0);
        let g = &groups[active_ix];
        let picked = m.picks.node(g);
        let columns = usize::from(columns_for(super::drawer::content_width(window)).max(2));

        let query = self.search.read(cx).value();
        let items = groups::filter_items(&m.runtime, g, &query, self.order);

        let tabs_overflow = self.tabs.max_offset().x > px(0.);
        if tabs_overflow != self.tabs_overflow {
            self.tabs_overflow = tabs_overflow;
            self.reveal = true;
        }
        if std::mem::take(&mut self.reveal) {
            let selected_ix = items.iter().position(|item| item.tag == picked);
            cx.on_next_frame(window, move |this, _, cx| {
                super::widgets::center_tab(&this.tabs, active_ix);
                if let Some(ix) = selected_ix {
                    let top = (ix / columns) as f32 * ROW_STEP;
                    let view = revealed(-f32::from(this.scroll.offset().y), f32::from(this.scroll.bounds().size.height), top, top + NODE_HEIGHT + super::drawer::PADDING_X);
                    this.scroll.set_offset(point(px(0.), px(-view)));
                }
                cx.notify();
            });
        }

        let tags: Rc<[String]> = groups.iter().map(|g| g.tag.clone()).collect();
        let tab_tags = tags.clone();
        let strip = super::widgets::TabStrip::new(
            "drawer-group-tabs",
            groups.iter().map(|g| g.tag.clone()),
            active_ix,
            super::widgets::TabStyle::Text,
            cx.listener(move |this, index: &usize, _, cx| this.pick(tab_tags[*index].clone(), cx)),
        )
        .scroll(&self.tabs);
        let this = cx.entity().downgrade();
        let tabs = h_flex()
            .flex_shrink_0()
            .pl(px(super::drawer::PADDING_X - super::widgets::TEXT_TAB_PAD))
            .pr(px(super::drawer::PADDING_X))
            .gap_2()
            .child(v_flex().flex_1().min_w_0().child(strip))
            .when(self.tabs_overflow, |el| {
                el.child(
                    quiet_button("drawer-group-menu", cx)
                        .accessibility_label("全部策略组")
                        .xsmall()
                        .icon(AppIcon::CaretDown)
                        .tooltip("全部策略组")
                        .menu(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                            tags.iter().enumerate().fold(menu.scrollable(true), |menu, (ix, tag)| {
                                let (this, tag) = (this.clone(), tag.clone());
                                menu.item(PopupMenuItem::new(tag.clone()).checked(ix == active_ix).on_click(move |_, _, cx| {
                                    this.update(cx, |this, cx| this.pick(tag.clone(), cx)).ok();
                                }))
                            })
                        }),
                )
            });

        let testing = m.runtime.is_group_testing(&g.tag);
        let filtering = !query.trim().is_empty();
        let test_label = group_test_label(filtering);
        let (test_model, session, test_tag) = (self.model.clone(), m.runtime.session, g.tag.clone());
        let test = test_button("drawer-url-test", test_label, SharedString::from(format!("{test_label} {}", g.tag)), testing, true, theme, move |cx| {
            test_model.update(cx, |m, cx| m.url_test(session, &test_tag, cx))
        });

        let order_ix = ORDERS.iter().position(|(o, _)| *o == self.order).unwrap_or(0);
        let sort = Segmented::new(
            "drawer-group-sort",
            ORDERS.map(|(_, label)| label),
            order_ix,
            cx.listener(|this, index: &usize, _, cx| {
                let next = ORDERS[*index].0;
                if this.order != next {
                    this.order = next;
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            }),
        );

        let header = v_flex()
            .flex_shrink_0()
            .px(px(super::drawer::PADDING_X))
            .pt(px(14.))
            .pb(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .gap_2()
                    .child(group_title(&g.tag, &g.kind, theme).flex_1().min_w_0())
                    .child(group_size(g, filtering.then_some(items.len()), theme))
                    .child(test),
            )
            .child(h_flex().gap_2().child(div().flex_1().min_w_0().child(search_field(&self.search, cx).aria_label("搜索组内节点"))).child(sort));

        let (focus, tab_stop) = self.node_focus.handles(&items, picked, window, cx);
        let grid = Grid {
            model: &self.model,
            runtime: &m.runtime,
            group: g,
            picked,
            focus,
            tab_stop,
            sections: Rc::new([items.len()]),
            columns,
            tile_width: tile_width(super::drawer::content_width(window), columns as u16),
            keyboard: window.last_input_was_keyboard(),
            window,
            theme,
        };
        let body = if items.is_empty() {
            div()
                .px(px(super::drawer::PADDING_X))
                .py_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("没有符合条件的节点")
                .into_any_element()
        } else {
            let shown = shown_range(&self.scroll, grid_height(items.len(), columns) + super::drawer::PADDING_X, window);
            let nodes = v_flex()
                .id("drawer-nodes")
                .role(Role::RadioGroup)
                .aria_label(SharedString::from(g.tag.clone()))
                .flex_1()
                .min_h_0()
                .px(px(super::drawer::PADDING_X))
                .pb(px(super::drawer::PADDING_X))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .gap(px(CARD_GAP))
                .children(rows(&grid, "drawer-node", 0, &items, 0., &shown));
            reveal_focus("drawer-nodes-reveal", &self.scroll, nodes).into_any_element()
        };

        v_flex()
            .size_full()
            .child(tabs)
            .child(div().h(px(1.)).flex_shrink_0().bg(hairline(theme)))
            .child(header)
            .child(body)
            .into_any_element()
    }
}

fn columns_for(width: f32) -> u16 {
    ((width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor().max(1.) as u16
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    #[test]
    fn arrows_walk_the_grid_and_stop_at_its_edges() {
        let step = |key, index| grid_key(key, index, &[7], 3).unwrap();
        assert_eq!([step("right", 0), step("left", 0), step("right", 6), step("home", 5), step("end", 1)], [1, 0, 6, 0, 6]);
        assert_eq!([step("down", 1), step("up", 4), step("up", 1), step("down", 6)], [4, 1, 1, 6]);
        assert_eq!(step("down", 5), 6);
        assert_eq!(grid_key("enter", 0, &[7], 3), None);
        assert_eq!(grid_key("down", 0, &[], 3), None);
    }

    #[test]
    fn up_and_down_cross_sections_in_the_same_column() {
        let step = |key, index| grid_key(key, index, &[2, 5], 3).unwrap();
        assert_eq!([step("down", 0), step("down", 1), step("up", 3), step("up", 4)], [2, 3, 1, 1]);
        assert_eq!([step("down", 2), step("down", 4), step("right", 1), step("left", 2)], [5, 6, 2, 1]);
    }

    fn group_of(count: usize, selected: usize) -> Snapshot {
        let item = |n: usize| Item { tag: format!("node-{n}"), kind: "socks".into(), delay: None };
        let group = Group { tag: "group".into(), kind: "selector".into(), selectable: true, selected: format!("node-{selected}"), items: (0..count).map(item).collect() };
        Snapshot { groups: vec![group], ..Default::default() }
    }

    fn rendered(ui: &Ui, prefix: &str, cx: &mut TestAppContext) -> Vec<usize> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            (0..400).filter(|n| window.try_find(SharedString::from(format!("{prefix}-{n}"))).is_some()).collect()
        })
    }

    #[gpui_kit::test]
    async fn only_nodes_near_the_view_and_those_the_keys_reach_are_rendered(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.run_core(group_of(400, 0), cx);
        ui.show(Page::Proxies, cx);
        let top = rendered(&ui, "group-nodes", cx);
        assert!(top.contains(&0) && top.contains(&399) && top.len() < 100, "{top:?}");
        let scroll = ui.view.read_with(cx, |view, cx| view.proxies.read(cx).detail_scroll.clone());
        for part in [0.25, 0.5, 1.] {
            let y = scroll.max_offset().y * part;
            ui.act(cx, |window, _| {
                scroll.set_offset(point(px(0.), -y));
                window.refresh();
            });
            rendered(&ui, "group-nodes", cx);
            ui.act(cx, |window, _| {
                let (view, first) = (scroll.bounds(), window.find("group-nodes-0").bounds());
                let columns = ((f32::from(view.size.width) - 2. * DETAIL_PADDING_X + CARD_GAP) / (f32::from(first.size.width) + CARD_GAP)).round() as usize;
                for n in 0..400 {
                    let row = BODY_TOP + SECTION_TITLE + SECTION_TITLE_GAP + (n / columns) as f32 * ROW_STEP - f32::from(y);
                    if row + NODE_HEIGHT > 0. && row < f32::from(view.size.height) {
                        let node = window.try_find(SharedString::from(format!("group-nodes-{n}")));
                        assert!(node.is_some_and(|node| node.visible()), "{part}: {n}");
                    }
                }
            });
        }
    }

    #[gpui_kit::test]
    async fn the_drawer_renders_the_selected_node_and_those_near_the_view(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.run_core(group_of(400, 250), cx);
        let model = ui.fixture.model.clone();
        ui.act(cx, |window, cx| open_drawer(model, None, None, window, cx));
        let nodes = rendered(&ui, "drawer-node", cx);
        assert!(nodes.contains(&250) && nodes.len() < 100, "{nodes:?}");
    }

    #[test]
    fn a_hidden_row_is_scrolled_to_and_a_visible_one_is_left_where_it_is() {
        assert_eq!(revealed(0., 500., 100., 160.), 0.);
        assert_eq!(revealed(0., 500., 1000., 1060.), 560.);
        assert_eq!(revealed(900., 500., 1000., 1060.), 900.);
        assert_eq!(revealed(900., 500., 100., 160.), 100.);
        assert_eq!(revealed(300., 500., 0., 60.), 0.);
    }

    #[gpui_kit::test]
    async fn a_clicked_node_is_selected_at_once_and_goes_back_when_the_core_refuses(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.run_core(group_of(8, 0), cx);
        ui.show(Page::Proxies, cx);
        let selected = |cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                (0..8).filter(|n| window.find(SharedString::from(format!("group-nodes-{n}"))).selected() == Some(true)).collect::<Vec<_>>()
            })
        };
        assert_eq!(selected(cx), [0]);
        ui.fixture.model.update(cx, |m, cx| {
            m.select_outbound(None, "group", "node-3", cx);
        });
        assert_eq!(selected(cx), [3]);
        ui.fixture.poll(cx);
        assert_eq!(selected(cx), [0]);
        assert!(ui.fixture.model.read_with(cx, |m, _| m.message.is_some()));
    }

    #[gpui_kit::test]
    async fn the_grid_is_one_tab_stop_and_arrows_only_move_the_focus(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let item = |n: usize| Item { tag: format!("node-{n}"), kind: "socks".into(), delay: None };
        let group = Group { tag: "group".into(), kind: "selector".into(), selectable: true, selected: "node-38".into(), items: (0..40).map(item).collect() };
        ui.run_core(Snapshot { groups: vec![group], ..Default::default() }, cx);
        ui.show(Page::Proxies, cx);
        let proxies = ui.view.read_with(cx, |view, _| view.proxies.clone());
        let focused = |cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| {
                let focus = proxies.read(cx).node_focus.borrow();
                focus.handles.iter().find(|(_, handle)| handle.is_focused(window)).map(|(tag, _)| tag.clone())
            })
        };
        let tab_to_grid = |cx: &mut TestAppContext| {
            for _ in 0..30 {
                ui.press("tab", cx);
                if let Some(tag) = focused(cx) {
                    return tag;
                }
            }
            panic!("Tab never reached the grid");
        };
        assert_eq!(tab_to_grid(cx), "node-38");
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            assert!(window.find("group-nodes-38").visible());
        });
        ui.press("tab", cx);
        assert_eq!(focused(cx), None);

        tab_to_grid(cx);
        ui.press("left", cx);
        ui.press("left", cx);
        assert_eq!(focused(cx).as_deref(), Some("node-36"));
        ui.press("tab", cx);
        assert_eq!(focused(cx), None);
        ui.press("shift-tab", cx);
        assert_eq!(focused(cx).as_deref(), Some("node-36"));
        ui.press("home", cx);
        assert_eq!(focused(cx).as_deref(), Some("node-0"));
        ui.press("end", cx);
        assert_eq!(focused(cx).as_deref(), Some("node-39"));
        assert_eq!(ui.fixture.model.read_with(cx, |model, _| model.runtime.groups[0].selected.clone()), "node-38");
    }
}

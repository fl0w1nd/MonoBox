//! The proxy groups page and quick-switch dialog: a master-detail split view on the page (all
//! groups with their active target and delay on the left, the focused group's policies and server
//! nodes on the right), and a searchable, sortable modal dialog opened from the overview card.

use std::cell::Cell;
use std::rc::Rc;

use app_state::core::groups::{self, ALL_GROUPS_TEST, DelayReadout, GroupOrder};
use app_state::core::{Group, Item, SessionId, Snapshot};
use app_state::format;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Background, BoxShadow, Context, ElementId, Entity, Focusable,
    FontWeight, Hsla, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, ParentElement,
    Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div,
    point, px,
};

use super::widgets::RaisedButton as _;
use super::widgets::{
    CONTROL_RADIUS, DIALOG_CHROME, FOCUS_RING_ROOM, Pressable, Segmented, TILE_RADIUS, TabFocus,
    action_button, badge, card, control_border, control_border_hover, control_hover, control_press,
    centered_top, delay_color, focus_halo, good_color, hairline, measure, node_background,
    raised_background, raised_hover, raised_shadow, recessed_border, sky_color, sky_top, tab_key,
    tabular, tint, tint_ink, untested_color, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

gpui_kit::actions!(proxies, [FocusSearch]);

const PAGE_CONTEXT: &str = "Proxies";

const SPLIT_GAP: f32 = 14.;
const MASTER_WIDTH: f32 = 256.;
const DETAIL_PADDING_X: f32 = 18.;
/// The narrowest a node card gets before the detail grid drops a column.
const CARD_MIN_WIDTH: f32 = 158.;
const CARD_GAP: f32 = 8.;

const DIALOG_WIDTH: f32 = 620.;
const DIALOG_GAP: f32 = 9.;

const ORDERS: [(GroupOrder, &str); 2] = [(GroupOrder::Default, "默认"), (GroupOrder::Delay, "延迟")];

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("secondary-f", FocusSearch, Some(PAGE_CONTEXT))]);
}

/// Icon and tint color for an outbound group's kind, matching the tray menu's symbols.
fn group_badge(kind: &str) -> (AppIcon, Hsla) {
    match kind {
        "urltest" => (AppIcon::Overview, up_color()),
        "selector" => (AppIcon::Send, sky_color()),
        _ => (AppIcon::Proxies, sky_color()),
    }
}

fn search_field(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = cx.theme();
    let mut input = Input::new(state)
        .small()
        .cleanable(true)
        .prefix(Icon::new(AppIcon::Search).size(px(13.5)).text_color(theme.muted_foreground))
        .px_2p5()
        .rounded(px(CONTROL_RADIUS))
        .bg(node_background(theme))
        .border_color(recessed_border(theme));
    input.style().size.height = Some(px(29.).into());
    input
}

pub struct ProxiesView {
    model: Entity<Model>,
    selected: Option<String>,
    order: GroupOrder,
    search: Entity<InputState>,
    master_scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    master_focus: TabFocus,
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
        }
    }

    fn pick_group(&mut self, tag: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(tag.as_str()) {
            self.selected = Some(tag);
            self.detail_scroll.set_offset(point(px(0.), px(0.)));
            cx.notify();
        }
    }

    fn master_card(&self, runtime: &Snapshot, active_ix: usize, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let count = runtime.groups.len();
        let testing_all = runtime.testing.contains_key(ALL_GROUPS_TEST);
        let (model, session) = (self.model.clone(), runtime.session);
        let test_all = action_button("url-test-all", cx)
            .xsmall()
            .h(px(26.))
            .px_2()
            .rounded(px(7.))
            .icon(Icon::new(AppIcon::Lightning).text_color(sky_color()))
            .label("全部测速")
            .loading(testing_all)
            .disabled_raised(testing_all)
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.url_test_all_groups(session, cx)));

        let header = h_flex()
            .h(px(44.))
            .pl(px(14.))
            .pr(px(10.))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("策略组"))
                    .child(
                        div()
                            .h(px(18.))
                            .min_w(px(18.))
                            .px(px(6.))
                            .rounded_full()
                            .bg(theme.foreground.opacity(0.055))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_features(tabular())
                            .text_color(theme.muted_foreground)
                            .child(count.to_string()),
                    ),
            )
            .child(test_all);

        let focus = self.master_focus.handles(count, active_ix, cx);
        let tags: Rc<[String]> = runtime.groups.iter().map(|g| g.tag.clone()).collect();
        let sky = sky_color();
        let ring = theme.ring;
        let muted = theme.muted_foreground;

        let rows = runtime.groups.iter().enumerate().map(|(index, g)| {
            let active = index == active_ix;
            let delay = groups::group_delay(runtime, g);
            let picked_is_group = runtime.groups.iter().any(|other| other.tag == g.selected);
            let dot_color = if active || picked_is_group {
                sky
            } else if let Some(ms) = delay {
                delay_color(ms)
            } else {
                untested_color(theme)
            };
            let title_ink: Hsla = if active && !theme.is_dark() {
                gpui_kit::rgb(0x0c4a6e).into()
            } else {
                theme.foreground
            };
            let kind_ink: Hsla = if active {
                if theme.is_dark() { tint_ink(sky, theme) } else { sky }
            } else if g.kind == "urltest" {
                up_color()
            } else {
                muted
            };
            let picked_ink: Hsla = if active { tint_ink(sky, theme) } else { muted };
            let trailing = match delay {
                Some(ms) => delay_label(ms, active, theme),
                None => div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .font_features(tabular())
                    .text_color(muted.opacity(0.68))
                    .child("—"),
            };
            let (keys, all_tags) = (focus.clone(), tags.clone());
            let clicked_tag = g.tag.clone();

            v_flex()
                .id(("group-tab", index))
                .role(Role::Tab)
                .aria_label(SharedString::from(g.tag.clone()))
                .aria_selected(active)
                .track_focus(&focus[index])
                .focus_visible(move |s| s.shadow(focus_halo(ring)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let Some(next) = tab_key(&event.keystroke.key, index, count, true) else { return };
                    this.pick_group(all_tags[next].clone(), cx);
                    window.focus(&keys[next], cx);
                    cx.stop_propagation();
                }))
                .flex_shrink_0()
                .h(px(56.))
                .px(px(10.))
                .py_2()
                .justify_between()
                .rounded(px(TILE_RADIUS))
                .border_1()
                .border_color(if active {
                    sky.opacity(if theme.is_dark() { 0.38 } else { 0.30 })
                } else {
                    gpui_kit::transparent_black()
                })
                .when(active, |el| el.bg(tint(sky, theme)))
                .when(!active, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .active(|s| s.bg(control_press(theme)))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.pick_group(clicked_tag.clone(), cx)))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(title_ink)
                                .child(g.tag.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .font_features(tabular())
                                .text_color(kind_ink)
                                .child(format!("{} · {}", format::outbound_kind(&g.kind), g.items.len())),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_1p5()
                                .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(dot_color))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .when(active, |el| el.font_weight(FontWeight::MEDIUM))
                                        .text_color(picked_ink)
                                        .child(g.selected.clone()),
                                ),
                        )
                        .child(trailing),
                )
        });

        card(theme)
            .id("groups-master")
            .w(px(MASTER_WIDTH))
            .h_full()
            .flex_shrink_0()
            .p_0()
            .gap_0()
            .overflow_hidden()
            .child(header)
            .child(div().h(px(1.)).flex_shrink_0().bg(hairline(theme)))
            .child(
                v_flex()
                    .id("groups")
                    .role(Role::TabList)
                    .aria_label("策略组")
                    .flex_1()
                    .min_h_0()
                    .p(px(6.))
                    .gap(px(3.))
                    .overflow_y_scroll()
                    .track_scroll(&self.master_scroll)
                    .children(rows),
            )
    }

    fn detail_card(&self, runtime: &Snapshot, g: &Group, columns: u16, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let (icon, color) = group_badge(&g.kind);
        let testing = runtime.testing.contains_key(&g.tag) || runtime.testing.contains_key(ALL_GROUPS_TEST);
        let (test_model, session) = (self.model.clone(), runtime.session);
        let test_tag = g.tag.clone();
        let test = action_button("group-url-test", cx)
            .icon(Icon::new(AppIcon::Lightning).text_color(sky_color()))
            .label("测速")
            .accessibility_label(SharedString::from(format!("测速 {}", g.tag)))
            .loading(testing)
            .disabled_raised(testing)
            .on_click(move |_, _, cx| test_model.update(cx, |m, cx| m.url_test(session, &test_tag, cx)));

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
        )
        .squared();

        let header = v_flex()
            .px(px(DETAIL_PADDING_X))
            .pt(px(15.))
            .pb(px(13.))
            .gap_3()
            .flex_shrink_0()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2p5()
                            .child(badge(icon, color, 28.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child(g.tag.clone()),
                            ),
                    )
                    .child(test),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2p5()
                    .child(div().w(px(216.)).child(search_field(&self.search, cx).aria_label("搜索组内节点")))
                    .child(sort),
            );

        let query = self.search.read(cx).value();
        let (policies, nodes) = groups::partition_items(runtime, g, &query, self.order);
        let empty = policies.is_empty() && nodes.is_empty();

        let section_heading = |title: &str, len: usize| {
            div()
                .text_size(px(11.5))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(tabular())
                .text_color(theme.muted_foreground)
                .child(format!("{title} · {len}"))
        };

        let body = v_flex()
            .id("group-detail-scroll")
            .flex_1()
            .min_h_0()
            .px(px(DETAIL_PADDING_X))
            .pt(px(14.))
            .pb(px(16.))
            .gap_4()
            .overflow_y_scroll()
            .track_scroll(&self.detail_scroll)
            .when(empty, |el| {
                el.child(div().py_1().text_sm().text_color(theme.muted_foreground).child("没有符合条件的节点"))
            })
            .when(!policies.is_empty(), |el| {
                el.child(
                    v_flex()
                        .gap(px(7.))
                        .child(section_heading("内置策略", policies.len()))
                        .child(
                            div()
                                .id("group-policies")
                                .role(Role::RadioGroup)
                                .aria_label("内置策略")
                                .grid()
                                .grid_cols(columns)
                                .gap(px(CARD_GAP))
                                .children(policies.into_iter().enumerate().map(|(ix, item)| {
                                    node(&self.model, SharedString::from(format!("policy-{ix}")), runtime, g, item, false, theme)
                                })),
                        ),
                )
            })
            .when(!nodes.is_empty(), |el| {
                el.child(
                    v_flex()
                        .gap(px(7.))
                        .child(section_heading("节点", nodes.len()))
                        .child(
                            div()
                                .id("group-nodes")
                                .role(Role::RadioGroup)
                                .aria_label(SharedString::from(g.tag.clone()))
                                .grid()
                                .grid_cols(columns)
                                .gap(px(CARD_GAP))
                                .children(nodes.into_iter().enumerate().map(|(ix, item)| {
                                    node(&self.model, SharedString::from(format!("node-{ix}")), runtime, g, item, false, theme)
                                })),
                        ),
                )
            });

        card(theme)
            .id("group-detail")
            .flex_1()
            .min_w_0()
            .h_full()
            .p_0()
            .gap_0()
            .overflow_hidden()
            .child(header)
            .child(div().h(px(1.)).flex_shrink_0().bg(hairline(theme)))
            .child(body)
    }
}

impl Render for ProxiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        if m.runtime.groups.is_empty() {
            let text = if m.runtime.traffic.is_some() { "当前配置无代理组" } else { m.awaiting_core() };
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

        let page_width = f32::from(super::content_width(window));
        let grid_width = (page_width - MASTER_WIDTH - SPLIT_GAP - 2. * DETAIL_PADDING_X - 2.).max(CARD_MIN_WIDTH);
        let columns = ((grid_width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor().max(1.) as u16;

        let search = self.search.clone();
        let master = self.master_card(&m.runtime, active_ix, theme, cx);
        let detail = self.detail_card(&m.runtime, &m.runtime.groups[active_ix], columns, theme, cx);

        h_flex()
            .key_context(PAGE_CONTEXT)
            .on_action(move |_: &FocusSearch, window, cx| search.focus_handle(cx).focus(window, cx))
            .size_full()
            .gap(px(SPLIT_GAP))
            .child(master)
            .child(detail)
            .into_any_element()
    }
}

fn delay_label(delay: u32, on_sky: bool, theme: &Theme) -> gpui_kit::Div {
    let color = if on_sky && delay < 800 && !theme.is_dark() {
        tint_ink(good_color(), theme)
    } else {
        delay_color(delay)
    };
    div()
        .flex_shrink_0()
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular())
        .text_color(color)
        .child(format!("{delay}ms"))
}

/// A member card inside the focused group pane or the quick-switch dialog.
fn node(
    model: &Entity<Model>,
    id: impl Into<ElementId>,
    runtime: &Snapshot,
    g: &Group,
    item: &Item,
    in_dialog: bool,
    theme: &Theme,
) -> impl IntoElement {
    let selected = item.tag == g.selected;
    let clickable = g.selectable && !selected;
    let readout = groups::item_readout(runtime, item);
    let untested = matches!(readout, DelayReadout::Untested);
    let subtitle = groups::item_subtitle(runtime, item);
    let referenced = runtime.groups.iter().find(|rg| rg.tag == item.tag);

    let sky = sky_color();
    let (base_bg, base_border, hover_bg, active_bg): (Background, Hsla, Hsla, Hsla) = if in_dialog {
        if untested {
            let fill = node_background(theme);
            let hover = fill.blend(control_hover(theme));
            (fill.into(), recessed_border(theme), hover, fill.blend(control_press(theme)))
        } else {
            let hover = raised_hover(theme);
            (
                raised_background(theme),
                control_border(theme),
                hover,
                hover.blend(theme.foreground.opacity(0.04)),
            )
        }
    } else {
        let fill = node_background(theme);
        (
            fill.into(),
            recessed_border(theme),
            fill.blend(control_hover(theme)),
            fill.blend(control_press(theme)),
        )
    };
    let hover_border = control_border_hover(theme);
    let selected_border = sky_top().opacity(if theme.is_dark() { 0.55 } else { 0.72 });
    let shadow: Vec<BoxShadow> = if selected {
        vec![BoxShadow::new(px(0.), px(1.), sky.opacity(0.10)).blur_radius(px(3.))]
    } else if in_dialog && !untested {
        raised_shadow(theme)
    } else {
        Vec::new()
    };

    let name_ink: Hsla = if selected {
        if theme.is_dark() { theme.foreground } else { gpui_kit::rgb(0x0c4a6e).into() }
    } else if untested {
        theme.muted_foreground
    } else {
        theme.foreground
    };
    let subtitle_ink: Hsla = if selected {
        tint_ink(sky, theme)
    } else if untested {
        theme.muted_foreground.opacity(0.74)
    } else {
        theme.muted_foreground
    };

    let mark = if selected {
        Some(div().flex_shrink_0().text_color(sky).child(Icon::new(AppIcon::Check).size(px(13.))))
    } else {
        referenced.map(|rg| {
            let (icon, color) = group_badge(&rg.kind);
            div().flex_shrink_0().text_color(color).child(Icon::new(icon).size(px(13.)))
        })
    };

    let trailing = match readout {
        DelayReadout::Millis(ms) => delay_label(ms, selected, theme),
        DelayReadout::Dash | DelayReadout::Untested => div()
            .flex_shrink_0()
            .text_size(px(11.5))
            .font_features(tabular())
            .text_color(theme.muted_foreground.opacity(0.68))
            .child("—"),
    };

    let (model, session, group_tag, item_tag) = (model.clone(), runtime.session, g.tag.clone(), item.tag.clone());
    v_flex()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(SharedString::from(item.tag.clone()))
        .aria_selected(selected)
        .min_w_0()
        .h(px(54.))
        .px_3()
        .py_2()
        .justify_between()
        .rounded(px(TILE_RADIUS))
        .border_1()
        .border_color(if selected { selected_border } else { base_border })
        .bg(if selected { tint(sky, theme).into() } else { base_bg })
        .when(!shadow.is_empty(), |el| el.shadow(shadow))
        .when(clickable, |el| {
            el.pressable(theme)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg).border_color(hover_border))
                .active(move |s| s.bg(active_bg))
                .on_click(move |_, _, cx: &mut App| {
                    model.update(cx, |m, cx| m.select_outbound(session, &group_tag, &item_tag, cx))
                })
        })
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(if untested && !selected { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD })
                        .text_color(name_ink)
                        .child(item.tag.clone()),
                )
                .children(mark),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .text_size(px(11.5))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                        .text_color(subtitle_ink)
                        .child(subtitle),
                )
                .child(trailing),
        )
}

/// Opens a centered dialog showing `tag`'s members of core session `session` with search, sort
/// and speed test; it closes once that session no longer reports the group.
pub fn open_dialog(model: Entity<Model>, session: Option<SessionId>, tag: String, window: &mut Window, cx: &mut App) {
    let title = SharedString::from(tag.clone());
    let view = cx.new(|cx| GroupDialog::new(model.clone(), session, tag.clone(), window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let kind = model
            .read(cx)
            .runtime
            .groups
            .iter()
            .find(|g| g.tag == tag)
            .map(|g| g.kind.as_str())
            .unwrap_or("selector");
        let (icon, color) = group_badge(kind);
        let heading = h_flex()
            .min_w_0()
            .items_center()
            .gap_2p5()
            .child(badge(icon, color, 28.))
            .child(div().min_w_0().truncate().child(title.clone()));
        let top = centered_top(window, view.read(cx).height.get() + DIALOG_CHROME);
        dialog
            .title(heading)
            .w(px(DIALOG_WIDTH))
            .margin_top(top)
            .entrance(DialogEntrance::FadeSlide)
            .child(view.clone())
    });
}

struct GroupDialog {
    model: Entity<Model>,
    session: Option<SessionId>,
    tag: String,
    order: GroupOrder,
    search: Entity<InputState>,
    scroll: ScrollHandle,
    /// Brings the selected node into view once the grid has been laid out.
    reveal: bool,
    height: Rc<Cell<f32>>,
}

impl GroupDialog {
    fn new(model: Entity<Model>, session: Option<SessionId>, tag: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索节点").clean_on_escape());
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        })
        .detach();
        let group = model.read(cx).runtime.groups.iter().find(|g| g.tag == tag);
        let rows = group.map_or(1, |g| g.items.len().div_ceil(3).max(1));
        let grid = (rows as f32 * 54. + rows.saturating_sub(1) as f32 * DIALOG_GAP).min(386.);
        Self {
            model,
            session,
            tag,
            order: GroupOrder::Default,
            search,
            scroll: ScrollHandle::new(),
            reveal: true,
            height: Rc::new(Cell::new(41. + grid)),
        }
    }
}

impl Render for GroupDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let m = self.model.read(cx);
        let Some(g) = m.runtime.groups.iter().find(|g| g.tag == self.tag).filter(|_| m.runtime.session == self.session) else {
            window.defer(cx, |window, cx| window.close_dialog(cx));
            return div().into_any_element();
        };

        let query = self.search.read(cx).value();
        let items = groups::filter_items(&m.runtime, g, &query, self.order);

        if std::mem::take(&mut self.reveal)
            && let Some(ix) = items.iter().position(|item| item.tag == g.selected)
        {
            cx.on_next_frame(window, move |this, _, cx| {
                this.scroll.scroll_to_item(ix);
                cx.notify();
            });
        }

        let testing = m.runtime.testing.contains_key(&g.tag) || m.runtime.testing.contains_key(ALL_GROUPS_TEST);
        let (test_model, session) = (self.model.clone(), m.runtime.session);
        let test_tag = g.tag.clone();
        let test = action_button("dialog-url-test", cx)
            .icon(Icon::new(AppIcon::Lightning).text_color(sky_color()))
            .label("测速")
            .accessibility_label(SharedString::from(format!("测速 {}", g.tag)))
            .loading(testing)
            .disabled_raised(testing)
            .on_click(move |_, _, cx| test_model.update(cx, |m, cx| m.url_test(session, &test_tag, cx)));

        let order_ix = ORDERS.iter().position(|(o, _)| *o == self.order).unwrap_or(0);
        let sort = Segmented::new(
            "dialog-group-sort",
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
        )
        .squared();

        let controls = h_flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().w(px(220.)).child(search_field(&self.search, cx).aria_label("搜索节点")))
            .child(h_flex().items_center().gap_2().child(sort).child(test));

        let body = if items.is_empty() {
            div()
                .py_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("没有符合条件的节点")
                .into_any_element()
        } else {
            div()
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
                .gap(px(DIALOG_GAP))
                .children(items.into_iter().enumerate().map(|(j, item)| {
                    node(
                        &self.model,
                        SharedString::from(format!("dialog-node-{j}")),
                        &m.runtime,
                        g,
                        item,
                        true,
                        theme,
                    )
                }))
                .into_any_element()
        };

        v_flex()
            .relative()
            .gap_3()
            .child(measure(self.height.clone()))
            .child(controls)
            .child(body)
            .into_any_element()
    }
}

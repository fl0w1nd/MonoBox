use std::cell::Cell;
use std::rc::Rc;

use app_state::core::groups::{self, ALL_GROUPS_TEST, DelayReadout, GroupOrder};
use app_state::core::{Group, Item, SessionId, Snapshot};
use app_state::format;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, BoxShadow, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyBinding, KeyDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    point, px,
};

use super::widgets::{
    CARD_RADIUS, DIALOG_CHROME, FOCUS_RING_ROOM, Pressable, Segmented, TabFocus, card, centered_top, control_hover, control_press, delay_color,
    focus_halo, hairline, icon_ink, inset_background, measure, node_background, recessed_border, accent_color, secondary_ink, tab_key, tabular,
    tint_ink, untested_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

gpui_kit::actions!(proxies, [FocusSearch]);

const PAGE_CONTEXT: &str = "Proxies";

const MASTER_WIDTH: f32 = 260.;
const MASTER_HEADER: f32 = 46.;
const GROUP_ROW_HEIGHT: f32 = 58.;
const GROUP_ROW_RADIUS: f32 = 10.;
const INDICATOR: (f32, f32) = (3., 22.);
const DETAIL_PADDING_X: f32 = 20.;
const SEARCH_WIDTH: f32 = 220.;
const CARD_MIN_WIDTH: f32 = 172.;
const CARD_GAP: f32 = 10.;
const NODE_HEIGHT: f32 = 58.;
const NODE_RADIUS: f32 = 11.;
const NODE_RING: f32 = 1.5;

const DIALOG_WIDTH: f32 = 620.;
const DIALOG_COLUMNS: usize = 3;
const DIALOG_GRID_MAX: f32 = 386.;

const ORDERS: [(GroupOrder, &str); 2] = [(GroupOrder::Default, "默认"), (GroupOrder::Delay, "延迟")];

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("secondary-f", FocusSearch, Some(PAGE_CONTEXT))]);
}

fn group_icon(kind: &str) -> AppIcon {
    match kind {
        "urltest" => AppIcon::Lightning,
        "selector" => AppIcon::Send,
        _ => AppIcon::Proxies,
    }
}

fn delay_ink(ms: u32, theme: &Theme) -> Hsla {
    if theme.is_dark() { delay_color(ms) } else { tint_ink(delay_color(ms), theme) }
}

fn delay_text(ms: Option<u32>, theme: &Theme) -> Div {
    let el = div().flex_shrink_0().text_size(px(11.5)).font_features(tabular());
    match ms {
        Some(ms) => el.font_weight(FontWeight::SEMIBOLD).text_color(delay_ink(ms, theme)).child(format::delay(ms)),
        None => el.text_color(theme.muted_foreground.opacity(0.68)).child("—"),
    }
}

fn search_field(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = cx.theme();
    let mut input = Input::new(state)
        .small()
        .cleanable(true)
        .prefix(Icon::new(AppIcon::Search).size(px(13.5)).text_color(theme.muted_foreground))
        .px_2p5()
        .rounded(px(8.))
        .bg(node_background(theme))
        .border_color(if theme.is_dark() { recessed_border(theme) } else { gpui_kit::transparent_black() });
    input.style().size.height = Some(px(30.).into());
    input
}

fn test_button(id: &'static str, label: &'static str, aria: SharedString, busy: bool, filled: bool, theme: &Theme) -> Stateful<Div> {
    let fill = inset_background(theme);
    let (hover, press) = if filled {
        (fill.blend(control_hover(theme)), fill.blend(control_press(theme)))
    } else {
        (control_hover(theme), control_press(theme))
    };
    let icon = if busy {
        Spinner::new().color(accent_color()).with_size(px(13.)).into_any_element()
    } else {
        div().text_color(accent_color()).child(Icon::new(AppIcon::Lightning).size(px(13.))).into_any_element()
    };
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_label(aria)
        .flex_shrink_0()
        .h(px(if filled { 28. } else { 26. }))
        .px(px(if filled { 11. } else { 8. }))
        .gap(px(5.))
        .rounded(px(if filled { 8. } else { 7. }))
        .when(filled, |el| el.bg(fill))
        .text_size(px(if filled { 12.5 } else { 12. }))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if filled { theme.foreground } else { secondary_ink(theme) })
        .child(icon)
        .child(label)
        .when(!busy, |el| el.pressable(theme).cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(press)))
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

    fn master(&self, runtime: &Snapshot, active_ix: usize, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let count = runtime.groups.len();
        let testing_all = runtime.testing.contains_key(ALL_GROUPS_TEST);
        let (model, session) = (self.model.clone(), runtime.session);
        let test_all = test_button("url-test-all", "全部测速", "全部测速".into(), testing_all, false, theme)
            .when(!testing_all, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.url_test_all_groups(session, cx))));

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
        let dark = theme.is_dark();
        let (hover, press) = if dark { (control_hover(theme), control_press(theme)) } else { (gpui_kit::black().opacity(0.04), gpui_kit::black().opacity(0.075)) };
        let lifted: Vec<BoxShadow> = if dark {
            Vec::new()
        } else {
            vec![
                BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.05)).blur_radius(px(2.)),
                BoxShadow::new(px(0.), px(0.), gpui_kit::black().opacity(0.04)).spread_radius(px(0.5)),
            ]
        };

        let rows = runtime.groups.iter().enumerate().map(|(index, g)| {
            let active = index == active_ix;
            let delay = groups::group_delay(runtime, g);
            let picked_is_group = runtime.groups.iter().any(|other| other.tag == g.selected);
            let dot = if active || picked_is_group { accent } else { delay.map_or(untested_color(theme), delay_color) };
            let (keys, all_tags) = (focus.clone(), tags.clone());
            let clicked_tag = g.tag.clone();
            let lifted = lifted.clone();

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
                .relative()
                .flex_shrink_0()
                .h(px(GROUP_ROW_HEIGHT))
                .px(px(12.))
                .py(px(9.))
                .justify_between()
                .rounded(px(GROUP_ROW_RADIUS))
                .map(|el| {
                    if active {
                        el.bg(if dark { gpui_kit::white().opacity(0.08) } else { gpui_kit::white() })
                            .shadow(lifted)
                            .child(
                                div()
                                    .absolute()
                                    .left(px(3.))
                                    .top(px((GROUP_ROW_HEIGHT - INDICATOR.1) / 2.))
                                    .w(px(INDICATOR.0))
                                    .h(px(INDICATOR.1))
                                    .rounded_full()
                                    .bg(accent),
                            )
                    } else {
                        el.cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(press))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| this.pick_group(clicked_tag.clone(), cx)))
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.5))
                                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                .child(g.tag.clone()),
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
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .map(|el| if active { el.font_weight(FontWeight::MEDIUM).text_color(secondary_ink(theme)) } else { el.text_color(muted) })
                                        .child(g.selected.clone()),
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
            .bg(if dark { gpui_kit::white().opacity(0.02) } else { gpui_kit::rgb(0xf8f8fa).into() })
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

    fn detail(&self, runtime: &Snapshot, g: &Group, columns: u16, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let muted = theme.muted_foreground;
        let testing = runtime.is_group_testing(&g.tag);
        let (test_model, session) = (self.model.clone(), runtime.session);
        let test_tag = g.tag.clone();
        let test = test_button("group-url-test", "测速", SharedString::from(format!("测速 {}", g.tag)), testing, true, theme)
            .when(!testing, |el| el.on_click(move |_, _, cx| test_model.update(cx, |m, cx| m.url_test(session, &test_tag, cx))));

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
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .font_features(tabular())
                            .text_color(muted)
                            .child(format!("{} · {} 项", format::outbound_kind(&g.kind), g.items.len())),
                    )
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

        let query = self.search.read(cx).value();
        let (policies, nodes) = groups::partition_items(runtime, g, &query, self.order);
        let empty = policies.is_empty() && nodes.is_empty();

        let section = |id: &'static str, title: &'static str, label: SharedString, items: Vec<&Item>| {
            v_flex()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_features(tabular())
                        .text_color(muted)
                        .child(format!("{title} · {}", items.len())),
                )
                .child(
                    div()
                        .id(id)
                        .role(Role::RadioGroup)
                        .aria_label(label)
                        .grid()
                        .grid_cols(columns)
                        .gap(px(CARD_GAP))
                        .children(items.into_iter().enumerate().map(|(ix, item)| node(&self.model, SharedString::from(format!("{id}-{ix}")), runtime, g, item, theme))),
                )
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
            .when(empty, |el| el.child(div().py_1().text_sm().text_color(muted).child("没有符合条件的节点")))
            .when(!policies.is_empty(), |el| el.child(section("group-policies", "内置策略", "内置策略".into(), policies)))
            .when(!nodes.is_empty(), |el| el.child(section("group-nodes", "节点", SharedString::from(g.tag.clone()), nodes)));

        v_flex().id("group-detail").flex_1().min_w_0().h_full().child(header).child(body)
    }
}

fn group_title(tag: &str, kind: &str, theme: &Theme) -> Div {
    h_flex()
        .min_w_0()
        .gap(px(8.))
        .child(div().flex_shrink_0().text_color(icon_ink(theme)).child(Icon::new(group_icon(kind)).size(px(16.))))
        .child(div().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::BOLD).child(tag.to_owned()))
}

impl Render for ProxiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        if m.runtime.groups.is_empty() {
            let text = if m.runtime.sampled { "当前配置无代理组" } else { m.awaiting_core() };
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
        let grid_width = (page_width - MASTER_WIDTH - 1. - 2. * DETAIL_PADDING_X - 2.).max(CARD_MIN_WIDTH);
        let columns = ((grid_width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor().max(1.) as u16;

        let search = self.search.clone();
        let master = self.master(&m.runtime, active_ix, theme, cx);
        let detail = self.detail(&m.runtime, &m.runtime.groups[active_ix], columns, theme, cx);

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

fn node(model: &Entity<Model>, id: impl Into<ElementId>, runtime: &Snapshot, g: &Group, item: &Item, theme: &Theme) -> impl IntoElement {
    let selected = item.tag == g.selected;
    let clickable = g.selectable && !selected;
    let readout = groups::item_readout(runtime, item);
    let untested = matches!(readout, DelayReadout::Untested);
    let subtitle = groups::item_subtitle(runtime, item);
    let referenced = runtime.groups.iter().find(|rg| rg.tag == item.tag);
    let dark = theme.is_dark();

    let accent = accent_color();
    let fill = inset_background(theme);
    let (hover, press) = if dark {
        (fill.blend(control_hover(theme)), fill.blend(control_press(theme)))
    } else {
        (fill.blend(gpui_kit::black().opacity(0.035)), fill.blend(gpui_kit::black().opacity(0.07)))
    };
    let (bg, ring, shadow): (Hsla, Hsla, Vec<BoxShadow>) = match (selected, dark) {
        (true, true) => (accent.opacity(0.14), accent.opacity(0.65), Vec::new()),
        (true, false) => (gpui_kit::white(), accent, vec![BoxShadow::new(px(0.), px(2.), accent.opacity(0.12)).blur_radius(px(8.))]),
        (false, _) => (fill, gpui_kit::transparent_black(), Vec::new()),
    };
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

    let (model, session, group_tag, item_tag) = (model.clone(), runtime.session, g.tag.clone(), item.tag.clone());
    v_flex()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(SharedString::from(item.tag.clone()))
        .aria_selected(selected)
        .min_w_0()
        .h(px(NODE_HEIGHT))
        .px(px(13.))
        .py(px(10.))
        .justify_between()
        .rounded(px(NODE_RADIUS))
        .border(px(NODE_RING))
        .border_color(ring)
        .bg(bg)
        .when(!shadow.is_empty(), |el| el.shadow(shadow))
        .when(clickable, |el| {
            el.pressable(theme)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press))
                .on_click(move |_, _, cx: &mut App| model.update(cx, |m, cx| m.select_outbound(session, &group_tag, &item_tag, cx)))
        })
        .child(
            h_flex()
                .gap_1p5()
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(name_weight).text_color(name_ink).child(item.tag.clone()))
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
                        .truncate()
                        .map(|el| if selected { el.font_weight(FontWeight::MEDIUM).text_color(icon_ink(theme)) } else { el.text_color(theme.muted_foreground) })
                        .child(subtitle),
                )
                .child(delay_text(delay, theme)),
        )
}

pub fn open_dialog(model: Entity<Model>, session: Option<SessionId>, tag: String, window: &mut Window, cx: &mut App) {
    let title = SharedString::from(tag.clone());
    let view = cx.new(|cx| GroupDialog::new(model.clone(), session, tag.clone(), window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let theme = cx.theme();
        let kind = model
            .read(cx)
            .runtime
            .groups
            .iter()
            .find(|g| g.tag == tag)
            .map(|g| g.kind.as_str())
            .unwrap_or("selector");
        let heading = group_title(&title, kind, theme);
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
    reveal: bool,
    height: Rc<Cell<f32>>,
// gpui-component occludes the dialog focus target with the panel's hitbox.
    blank_focus: FocusHandle,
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
        let rows = group.map_or(1, |g| g.items.len().div_ceil(DIALOG_COLUMNS).max(1));
        let grid = (rows as f32 * NODE_HEIGHT + rows.saturating_sub(1) as f32 * CARD_GAP).min(DIALOG_GRID_MAX);
        Self {
            model,
            session,
            tag,
            order: GroupOrder::Default,
            search,
            scroll: ScrollHandle::new(),
            reveal: true,
            height: Rc::new(Cell::new(41. + grid)),
            blank_focus: cx.focus_handle(),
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

        let testing = m.runtime.is_group_testing(&g.tag);
        let (test_model, session) = (self.model.clone(), m.runtime.session);
        let test_tag = g.tag.clone();
        let test = test_button("dialog-url-test", "测速", SharedString::from(format!("测速 {}", g.tag)), testing, true, theme)
            .when(!testing, |el| el.on_click(move |_, _, cx| test_model.update(cx, |m, cx| m.url_test(session, &test_tag, cx))));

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
            .child(div().w(px(SEARCH_WIDTH)).child(search_field(&self.search, cx).aria_label("搜索节点")))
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
                .max_h(px(DIALOG_GRID_MAX))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .grid()
                .grid_cols(DIALOG_COLUMNS as u16)
                .gap(px(CARD_GAP))
                .children(items.into_iter().enumerate().map(|(j, item)| node(&self.model, SharedString::from(format!("dialog-node-{j}")), &m.runtime, g, item, theme)))
                .into_any_element()
        };

        v_flex()
            .track_focus(&self.blank_focus)
            .relative()
            .gap_3()
            .child(measure(self.height.clone()))
            .child(controls)
            .child(body)
            .into_any_element()
    }
}

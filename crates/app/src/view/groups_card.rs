use app_state::core::{Group, groups};
use app_state::dashboard::{CARD_HEADER, CARD_PAD, GROUP_SLOTS, slot_groups};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, Corners, Div, Entity, Font, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, TextStyle,
    Window, div, px,
};

use super::look::LOOK;
use super::MainView;
use super::dashboard::{panel, section};
use super::flap::{FlapPlate, Leaf, NAME, NODE};
use super::picker::{Picker, PickerItem};
use super::proxies::open_drawer;
use super::widgets::{FRAMED_BOARD, Pressable, accent_ink, board, board_seam, control_hover, marker_color, flap_plate, number_plate, plate_cover, plate_edge, plate_hover, plate_light, quiet_button, secondary_ink, shape_with, tile_corners, tooltip};
use crate::assets::{AppIcon, space_flags};
use crate::model::Model;

const NUMBER: f32 = 42.;
const MARKER: f32 = 6.;
const SEAM: f32 = if FRAMED_BOARD { 1. } else { 5. };
const HINGE: Pixels = px(if FRAMED_BOARD { 1. } else { 0.5 });
const TEXT_PAD: f32 = 12.;
const HINT: f32 = 48.;
const NEARBY: usize = 3;
const LIST: f32 = 340.;

fn slot_number(slot: usize) -> SharedString {
    format!("{:02}", slot + 1).into()
}

fn exit<'a>(groups: &'a [Group], group: &'a Group) -> Option<&'a str> {
    groups::route(groups, group).get(1..)?.last().copied()
}

fn fits(text: &str, font: Font, size: f32, room: f32, window: &Window) -> bool {
    let style = TextStyle { font_family: font.family, font_weight: font.weight, font_size: px(size).into(), ..window.text_style() };
    shape_with(&space_flags(text).0, &style, window).width <= px(room)
}

fn radii(slot: usize, left: bool) -> Corners<Pixels> {
    tile_corners([slot == 0, !left, slot == GROUP_SLOTS - 1, left])
}

fn rounded<E: Styled>(el: E, radii: Corners<Pixels>) -> E {
    el.rounded_tl(radii.top_left).rounded_tr(radii.top_right).rounded_bl(radii.bottom_left).rounded_br(radii.bottom_right)
}

fn hinge(theme: &Theme) -> Div {
    let pin = || div().w(px(3.)).h(px(7.)).rounded(px(1.)).bg(board_seam(theme));
    h_flex()
        .absolute()
        .left_0()
        .right_0()
        .top_1_2()
        .h(px(7.))
        .mt(px(-3.5))
        .child(pin())
        .child(div().flex_1().h(HINGE).bg(board_seam(theme).opacity(0.6)))
        .child(pin())
}

fn blank(slot: usize, theme: &Theme) -> Div {
    let [upper, lower] = flap_plate(theme);
    let radii = radii(slot, false);
    rounded(v_flex(), radii)
        .relative()
        .flex_1()
        .h_full()
        .shadow(plate_edge(theme))
        .child(div().flex_1().rounded_tl(radii.top_left).rounded_tr(radii.top_right).bg(upper))
        .child(div().flex_1().rounded_bl(radii.bottom_left).rounded_br(radii.bottom_right).bg(lower))
        .child(hinge(theme))
}

fn passing(group: &Group, node: &str) -> Vec<SharedString> {
    let at = group.items.iter().position(|item| item.tag == node).unwrap_or(0);
    let (before, after) = group.items.split_at(at);
    let around: Vec<_> = after.iter().skip(1).chain(before).collect();
    around[around.len().saturating_sub(NEARBY)..].iter().map(|item| item.tag.clone().into()).collect()
}

fn number(slot: usize, filled: bool, open: bool, theme: &Theme) -> Stateful<Div> {
    rounded(h_flex().id(("group-number", slot)), radii(slot, true))
        .relative()
        .size_full()
        .pl(px(MARKER + 10.))
        .bg(number_plate(theme))
        .shadow(plate_light(theme))
        .font_family(theme.mono_font_family.clone())
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if filled { secondary_ink(theme) } else { theme.muted_foreground.opacity(0.5) })
        .when(open, |el| el.child(rounded(div().absolute().inset_0(), radii(slot, true)).bg(control_hover(theme))))
        .when(filled, |el| el.child(div().absolute().left(px(MARKER)).top_0().bottom_0().flex().items_center().child(div().w(px(3.)).h(px(14.)).rounded(px(1.)).bg(marker_color()))))
        .child(slot_number(slot))
}

fn number_key(slot: usize, model: &Entity<Model>, m: &Model, group: &Group, theme: &Theme) -> impl IntoElement {
    let (own, target) = (theme.clone(), model.clone());
    let trigger = move |open: bool, _: &App| -> AnyElement {
        let hover = control_hover(&own);
        number(slot, true, open, &own)
            .test_support()
            .role(Role::ComboBox)
            .aria_label(SharedString::from(format!("展示位 {}", slot_number(slot))))
            .pressable(&own)
            .cursor(LOOK.control_cursor)
            .group("group-number")
            .child(rounded(div().absolute().inset_0(), radii(slot, true)).opacity(0.).bg(hover).group_hover("group-number", |s| s.opacity(1.)))
            .into_any_element()
    };
    let slots = slot_groups(&m.runtime.groups, &m.settings.group_slots);
    let items = m.runtime.groups.iter().map(|group| {
        let mut item = PickerItem::new(group.tag.clone());
        item.detail = exit(&m.runtime.groups, group).map(|exit| exit.to_owned().into());
        match slots.iter().position(|shown| shown.is_some_and(|shown| shown.tag == group.tag)) {
            Some(at) => item.trailing(slot_number(at), None),
            None => item,
        }
    });
    Picker::new(("group-slot-picker", slot), trigger, move |tag, _, cx| target.update(cx, |m, cx| m.assign_group_slot(slot, tag, cx)))
        .width(px(LIST))
        .whole_labels()
        .selected(Some(group.tag.clone()))
        .items(items)
        .size_full()
}

fn name(slot: usize, model: &Entity<Model>, m: &Model, group: &Group, room: f32, theme: &Theme, window: &Window) -> impl IntoElement {
    let session = m.runtime.session;
    let node = exit(&m.runtime.groups, group).unwrap_or("—");
    let mut title = window.text_style().font();
    title.weight = FontWeight::SEMIBOLD;
    let mut mono = window.text_style().font();
    mono.family = theme.mono_font_family.clone();
    let cut = !fits(&group.tag, title, NAME, room, window) || !fits(node, mono, NODE, room, window);
    let leaf = Leaf { name: group.tag.clone().into(), node: node.to_owned().into() };
    let (model, tag) = (model.clone(), group.tag.clone());
    rounded(h_flex().id(("group-slot", slot)), radii(slot, false))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{} {node}", group.tag)))
        .pressable(theme)
        .cursor(LOOK.control_cursor)
        .group("group-slot")
        .on_click(move |_, window, cx| open_drawer(model.clone(), session, Some(tag.clone()), window, cx))
        .when(cut, |el| el.tooltip(tooltip(format!("{}\n{node}", group.tag))))
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .shadow(plate_edge(theme))
        .child(FlapPlate::new(("group-slot-flap", slot), leaf, passing(group, node), TEXT_PAD, radii(slot, false)))
        .child(hinge(theme))
        .child(rounded(div().absolute().inset_0(), radii(slot, false)).opacity(0.).bg(plate_hover(theme)).group_hover("group-slot", |s| s.opacity(1.)))
        .child(
            rounded(h_flex(), Corners { top_left: px(0.), bottom_left: px(0.), ..radii(slot, false) })
                .absolute()
                .top(px(if FRAMED_BOARD { 1. } else { 0. }))
                .bottom_0()
                .right_0()
                .w(px(HINT))
                .pr(px(TEXT_PAD))
                .justify_end()
                .bg(plate_cover(theme))
                .opacity(0.)
                .group_hover("group-slot", |s| s.opacity(1.))
                .text_color(accent_ink(theme))
                .child(Icon::new(AppIcon::ListBullets).size(px(15.))),
        )
}

pub(super) fn card(model: &Entity<Model>, m: &Model, width: f32, theme: &Theme, window: &Window, cx: &Context<MainView>) -> Option<Stateful<Div>> {
    let (groups, session) = (&m.runtime.groups, m.runtime.session);
    if groups.is_empty() {
        return None;
    }
    let room = width - 2. * CARD_PAD - NUMBER - SEAM - 2. * TEXT_PAD;
    let rows = slot_groups(groups, &m.settings.group_slots).into_iter().enumerate().map(|(slot, group)| {
        let row = h_flex().flex_1().min_h_0().gap(px(SEAM));
        let cell = div().flex_shrink_0().w(px(NUMBER)).h_full();
        match group {
            Some(group) => row.child(cell.child(number_key(slot, model, m, group, theme))).child(name(slot, model, m, group, room, theme, window)),
            None => row
                .child(cell.child(number(slot, false, false, theme)))
                .child(blank(slot, theme)),
        }
    });
    let all_model = model.clone();
    let all = quiet_button("open-proxies", cx)
        .accessibility_label("打开策略组")
        .xsmall()
        .mr(px(-4.))
        .icon(AppIcon::CaretRight)
        .on_click(move |_, window, cx| open_drawer(all_model.clone(), session, None, window, cx));
    Some(
        panel("groups-card", "策略组", theme)
            .child(h_flex().h(px(CARD_HEADER)).flex_shrink_0().justify_between().child(section("策略组", theme)).child(all))
            .child(board(theme).gap(px(SEAM)).children(rows)),
    )
}

#[cfg(test)]
mod tests {
    use app_state::core::{Item, Snapshot};
    use app_state::helper::Connection;
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;
    use helper_api::proto::{ApiEndpoint, CoreState, Status};

    use super::*;
    use crate::view::drawer;
    use crate::view::test_ui::Ui;

    async fn open(count: usize, cx: &mut TestAppContext) -> Ui {
        let ui = Ui::open(cx).await;
        let item = |n: usize| Item { tag: format!("node-{n}"), kind: "socks".into(), delay: None };
        let group = |n: usize| Group { tag: format!("Group {n}"), kind: "selector".into(), selectable: true, selected: format!("node-{n}"), items: vec![item(n)] };
        ui.run_core(Snapshot { groups: (0..count).map(group).collect(), ..Default::default() }, cx);
        ui.fixture.model.update(cx, |model, cx| {
            let api = Some(ApiEndpoint { port: 1, ..Default::default() });
            model.connection = Connection::Connected { status: Box::new(Status { state: CoreState::Running.into(), api, ..Default::default() }) };
            cx.notify();
        });
        ui.act(cx, |window, cx| window.render_frame(cx));
        ui
    }

    fn click(ui: &Ui, id: (&'static str, usize), cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| window.click(id, cx));
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    fn labels(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            (0..3_usize).filter_map(|slot| window.try_find(("group-slot", slot))?.label().map(|label| label.to_string())).collect()
        })
    }

    #[gpui_kit::test]
    async fn a_number_changes_the_group_its_slot_shows(cx: &mut TestAppContext) {
        let ui = open(48, cx).await;
        assert_eq!(labels(&ui, cx), ["Group 0 node-0", "Group 1 node-1", "Group 2 node-2"]);
        click(&ui, ("group-number", 1), cx);
        click(&ui, ("pick", 4), cx);
        assert_eq!(labels(&ui, cx), ["Group 0 node-0", "Group 4 node-4", "Group 2 node-2"]);
        assert_eq!(ui.fixture.stored().group_slots, [None, Some("Group 4".into()), None]);
        click(&ui, ("group-number", 0), cx);
        click(&ui, ("pick", 4), cx);
        assert_eq!(labels(&ui, cx), ["Group 4 node-4", "Group 0 node-0", "Group 2 node-2"]);
        assert!(!cx.update(|cx| drawer::is_open(cx)));
    }

    #[gpui_kit::test]
    async fn a_name_opens_its_nodes_and_leaves_the_slots(cx: &mut TestAppContext) {
        let ui = open(5, cx).await;
        click(&ui, ("group-slot", 2), cx);
        assert!(cx.update(|cx| drawer::is_open(cx)));
        assert_eq!(ui.fixture.stored().group_slots, [None, None, None]);
    }

    #[gpui_kit::test]
    async fn a_slot_without_a_group_is_blank(cx: &mut TestAppContext) {
        let ui = open(1, cx).await;
        assert_eq!(labels(&ui, cx), ["Group 0 node-0"]);
        assert!(ui.act(cx, |window, _| window.try_find(("group-number", 1_usize)).is_none()));
    }
}

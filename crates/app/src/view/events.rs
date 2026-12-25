use app_state::events::Event;
use app_state::format;
use gpui_kit::base::{Popover, PopoverState};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, Entity, WeakEntity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::details::{self, Details};
use super::widgets::{CONTROL_RADIUS, Pressable, fair_color, flag_text, quiet_button, tabular};
use super::{NAV_ICON, NAV_ROW_GAP, NAV_ROW_HEIGHT, NAV_ROW_PADDING, NAV_TEXT, nav_colors, nav_hover, nav_press};
use crate::assets::AppIcon;
use crate::model::Model;

const WIDTH: f32 = 400.;

pub fn sidebar_entry(model: &Entity<Model>, events: Vec<Event>, unread: usize) -> impl IntoElement {
    let (opened, model) = (model.clone(), model.clone());
    Popover::new("events")
        .anchor(Anchor::BottomLeft)
        .offset(px(6.))
        .on_open_change(move |open, _, cx| {
            if *open {
                opened.update(cx, |m, cx| m.mark_events_seen(cx));
            }
        })
        .trigger_with(move |open, _, cx| trigger(unread, open, cx).into_any_element())
        .content(move |_, _, cx| {
            let popover = cx.entity().downgrade();
            list(&model, &popover, &events, cx)
        })
}

fn trigger(unread: usize, open: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (ink, icon_ink) = nav_colors(theme);
    let (hover, press) = (nav_hover(theme), nav_press(theme));
    h_flex()
        .id("events-entry")
        .test_support()
        .role(Role::Button)
        .aria_label("系统事件")
        .h(px(NAV_ROW_HEIGHT))
        .px(px(NAV_ROW_PADDING))
        .gap(px(NAV_ROW_GAP))
        .rounded(px(CONTROL_RADIUS))
        .text_size(px(NAV_TEXT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .when(open, |el| el.bg(hover))
        .pressable(theme)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .child(div().flex_shrink_0().text_color(icon_ink).child(Icon::new(AppIcon::Bell).size(px(NAV_ICON))))
        .child(div().flex_1().min_w_0().truncate().child("系统事件"))
        .when(unread > 0, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .h(px(17.))
                    .min_w(px(17.))
                    .px(px(5.))
                    .rounded_full()
                    .bg(fair_color())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_features(tabular())
                    .text_color(gpui_kit::white())
                    .child(unread.to_string()),
            )
        })
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::CaretRight).size(px(13.))))
}

fn list(model: &Entity<Model>, popover: &WeakEntity<PopoverState>, events: &[Event], cx: &App) -> AnyElement {
    let theme = cx.theme();
    let header = h_flex()
        .px_3()
        .pt_2p5()
        .pb_1p5()
        .child(div().flex_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("事件"));
    let now = format::now_ms();
    let rows = events.iter().enumerate().map(|(index, event)| row(model, popover, index, event, now, cx));
    let surface = v_flex()
        .id("events-surface")
        .relative()
        .role(Role::List)
        .aria_label("事件")
        .w(px(WIDTH))
        .max_h(px(420.))
        .overflow_y_scroll()
        .p_1p5()
        .rounded(px(super::widgets::POPOVER_RADIUS))
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .child(header)
        .when(events.is_empty(), |el| {
            el.child(div().px_3().py_6().flex().justify_center().text_sm().text_color(theme.muted_foreground).child("无事件"))
        })
        .children(rows);
    super::motion::pop_in(surface, "events-enter", 1., Some(super::widgets::hairline(theme))).into_any_element()
}

fn row(model: &Entity<Model>, popover: &WeakEntity<PopoverState>, index: usize, event: &Event, now: i64, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let when = event.when(now);
    let detail = event.detail();
    let details = Details {
        title: event.title().into(),
        reason: if detail.is_empty() { when.clone() } else { format!("{when}\n{detail}") }.into(),
        log: event.event.process_output_excerpt.clone().map(Into::into),
        logs: Some(event.log_source),
    };
    let close = {
        let (model, event) = (model.clone(), event.clone());
        quiet_button("close", cx).accessibility_label("关闭").xsmall().icon(AppIcon::Close).tooltip("关闭").on_click(move |_, _, cx| {
            cx.stop_propagation();
            model.update(cx, |m, cx| {
                m.events.close(event.clone());
                cx.notify();
            });
        })
    };
    let (model, popover) = (model.clone(), popover.clone());
    h_flex()
        .id(("event", index))
        .test_support()
        .role(Role::ListItem)
        .aria_label(SharedString::from(event.title()))
        .items_start()
        .px_3()
        .py_2p5()
        .gap_2p5()
        .rounded(px(super::widgets::TILE_RADIUS))
        .pressable_row(theme)
        .cursor_pointer()
        .hover(|s| s.bg(super::widgets::menu_row_hover(theme)))
        .on_click(move |_, window, cx| {
            let _ = popover.update(cx, |p, cx| p.dismiss(window, cx));
            details::open(model.clone(), details.clone(), window, cx);
        })
        .child(div().pt(px(2.)).flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Warning).size(px(14.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(flag_text(event.title())))
                .child(div().text_xs().text_color(theme.muted_foreground).child(when))
                .when(!detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(detail),
                    )
                }),
        )
        .child(close)
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;
    use helper_api::proto;

    use crate::view::test_ui::Ui;

    #[gpui_kit::test]
    async fn an_event_opens_its_details_and_closes_on_its_own(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let event = |end: i64| proto::Event {
            kind: proto::EventKind::CoreExitedUnexpectedly.into(),
            end_time_ms: Some(end),
            ..Default::default()
        };
        let events = proto::Events { items: (1..=3).map(event).collect() };
        ui.fixture.model.update(cx, |model, cx| {
            model.events.set_helper(Some(&events));
            cx.notify();
        });
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click("events-entry", cx);
        });
        assert_eq!(ui.fixture.stored().events_seen, 3);
        ui.act(cx, |window, cx| window.click(("event", 0usize), cx));
        assert!(ui.has_dialog(cx));
        ui.press("escape", cx);
        assert!(!ui.has_dialog(cx));
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("event", 0usize)).is_none());
        });
        ui.press("space", cx);
        ui.act(cx, |window, cx| window.within(("event", 0usize)).click("close", cx));
        assert!(!ui.has_dialog(cx));
        let shown = ui.fixture.model.read_with(cx, |model, _| model.events.list().iter().map(|e| e.end_time_ms()).collect::<Vec<_>>());
        assert_eq!(shown, [2, 1]);
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("event", 1usize)).is_some());
            assert!(window.try_find(("event", 2usize)).is_none());
        });
    }
}

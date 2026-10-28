//! The event capsule in the title bar: how many events there are, colored by the highest level,
//! and a click lists them, newest first. An event with a log opens its details.

use app_state::events::{Event, Level};
use app_state::format;
use gpui_kit::base::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, Entity, WeakEntity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::details::{self, Details};
use super::widgets::{AnyIcon, dot, halo_dot};
use crate::model::Model;

const WIDTH: f32 = 400.;

pub fn capsule(model: &Entity<Model>, events: &[Event]) -> impl IntoElement {
    let count = events.len();
    let level = events.iter().map(|e| e.level).max();
    let events = events.to_vec();
    let model = model.clone();
    Popover::new("events")
        .anchor(Anchor::TopLeft)
        .offset(px(6.))
        .trigger_with(move |open, _, cx| trigger(count, level, open, cx).into_any_element())
        .content(move |_, _, cx| {
            let popover = cx.entity().downgrade();
            list(&model, &popover, &events, cx.theme())
        })
}

fn level_color(level: Level, theme: &Theme) -> Hsla {
    match level {
        Level::Error => theme.danger,
        Level::Warning => theme.warning,
    }
}

fn trigger(count: usize, level: Option<Level>, open: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let color = level.map_or(theme.danger, |level| level_color(level, theme));
    let (label, indicator, bg, text_color): (SharedString, AnyElement, _, _) = match count {
        0 => (
            "无事件".into(),
            dot(theme.muted_foreground.opacity(0.55)).size(px(5.)).into_any_element(),
            theme.foreground.opacity(if open { 0.08 } else { 0.04 }),
            theme.muted_foreground.opacity(0.85),
        ),
        n => (
            format!("{n} 个事件").into(),
            halo_dot(color).into_any_element(),
            color.opacity(if open { 0.14 } else { 0.09 }),
            theme.foreground,
        ),
    };
    h_flex()
        .id("events-capsule")
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(22.))
        .pl_2()
        .pr_2p5()
        .gap_1p5()
        .rounded_full()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(text_color)
        .cursor_pointer()
        .hover(move |s| s.bg(if count == 0 { theme.foreground.opacity(0.08) } else { color.opacity(0.14) }))
        .child(indicator)
        .child(label)
}

fn list(model: &Entity<Model>, popover: &WeakEntity<PopoverState>, events: &[Event], theme: &Theme) -> AnyElement {
    let header = h_flex()
        .px_3()
        .pt_2p5()
        .pb_1p5()
        .child(div().flex_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("事件"))
        .when(!events.is_empty(), |el| {
            let model = model.clone();
            el.child(
                div()
                    .id("events-clear")
                    .role(Role::Button)
                    .aria_label("全部清除")
                    .px_1p5()
                    .rounded_sm()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.clear_events(cx)))
                    .child("全部清除"),
            )
        });
    let rows = events.iter().map(|event| row(model, popover, event, theme));
    v_flex()
        .id("events-surface")
        .role(Role::List)
        .aria_label("事件")
        .w(px(WIDTH))
        .max_h(px(420.))
        .overflow_y_scroll()
        .p_1()
        .rounded_lg()
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_lg()
        .child(header)
        .when(events.is_empty(), |el| {
            el.child(div().px_3().py_6().flex().justify_center().text_sm().text_color(theme.muted_foreground).child("无事件"))
        })
        .children(rows)
        .into_any_element()
}

fn row(model: &Entity<Model>, popover: &WeakEntity<PopoverState>, event: &Event, theme: &Theme) -> impl IntoElement {
    let (dismiss, id) = (model.clone(), event.id);
    let details = event.log.clone().map(|log| Details {
        title: event.title.clone().into(),
        reason: event.detail.clone().into(),
        log: Some(log.into()),
        logs: event.logs,
    });
    // A crash from an earlier run may be from another day.
    let today = format::date_time(event.at).get(..10) == format::date_time(format::now_ms()).get(..10);
    let at = if today { format::clock(event.at) } else { format::date_time(event.at) };
    h_flex()
        .id(("event", event.id as usize))
        .role(Role::ListItem)
        .aria_label(SharedString::from(event.title.clone()))
        .items_start()
        .px_3()
        .py_2p5()
        .gap_2p5()
        .rounded_md()
        .hover(|s| s.bg(theme.list_hover))
        .when_some(details, |el, details| {
            let (model, popover) = (model.clone(), popover.clone());
            el.cursor_pointer().on_click(move |_, window, cx| {
                // The list would stay over the dialog.
                let _ = popover.update(cx, |p, cx| p.dismiss(window, cx));
                details::open(model.clone(), details.clone(), window, cx);
            })
        })
        .child(div().pt(px(2.)).flex_shrink_0().text_color(level_color(event.level, theme)).child(Icon::new(AnyIcon::TriangleAlert).size(px(14.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .id(("event-title", event.id as usize))
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(event.title.clone())
                                .when_some(event.tooltip, |el, tip| el.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))),
                        )
                        .child(div().flex_shrink_0().text_xs().text_color(theme.muted_foreground).child(at)),
                )
                .when(!event.detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .child(event.detail.clone()),
                    )
                }),
        )
        .child(
            div()
                .id(("event-close", event.id as usize))
                .role(Role::Button)
                .aria_label("关闭")
                .flex_shrink_0()
                .p_0p5()
                .rounded_sm()
                .cursor_pointer()
                .text_color(theme.muted_foreground)
                .hover(|s| s.bg(theme.foreground.opacity(0.08)))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    dismiss.update(cx, |m, cx| m.dismiss_event(id, cx));
                })
                .child(Icon::new(IconName::Close).size(px(13.))),
        )
}

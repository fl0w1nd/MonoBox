//! The event capsule in the title bar, after Surge's: how many things went wrong, and a click
//! lists them, newest first.

use app_state::events::Event;
use app_state::format;
use gpui_kit::base::Popover;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::widgets::{AnyIcon, halo_dot};
use crate::model::Model;

const WIDTH: f32 = 400.;

pub fn capsule(model: &Entity<Model>, events: &[Event]) -> impl IntoElement {
    let count = events.len();
    let events = events.to_vec();
    let model = model.clone();
    Popover::new("events")
        .anchor(Anchor::TopLeft)
        .offset(px(6.))
        .trigger_with(move |open, _, cx| trigger(count, open, cx).into_any_element())
        .content(move |_, _, cx| list(&model, &events, cx.theme()))
}

fn trigger(count: usize, open: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (label, color): (SharedString, _) = match count {
        0 => ("无事件".into(), theme.muted_foreground),
        n => (format!("{n} 个事件").into(), theme.danger),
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
        .bg(theme.foreground.opacity(if open { 0.1 } else { 0.06 }))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if count == 0 { theme.muted_foreground } else { theme.foreground })
        .cursor_pointer()
        .hover(|s| s.bg(theme.foreground.opacity(0.1)))
        .child(halo_dot(color))
        .child(label)
}

fn list(model: &Entity<Model>, events: &[Event], theme: &Theme) -> AnyElement {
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
    let rows = events.iter().map(|event| row(model, event, theme));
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

fn row(model: &Entity<Model>, event: &Event, theme: &Theme) -> impl IntoElement {
    let (model, id) = (model.clone(), event.id);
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
        .child(div().pt(px(2.)).flex_shrink_0().text_color(theme.danger).child(Icon::new(AnyIcon::TriangleAlert).size(px(14.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(event.title.clone()))
                        .child(div().flex_shrink_0().text_xs().text_color(theme.muted_foreground).child(at)),
                )
                .when(!event.detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .font_family("Menlo")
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
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.dismiss_event(id, cx)))
                .child(Icon::new(IconName::Close).size(px(13.))),
        )
}

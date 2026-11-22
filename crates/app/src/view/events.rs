//! The event capsule in the title bar: how many events ended since the list was last opened, and
//! a click lists them, newest first. A row opens its details.

use app_state::events::Event;
use app_state::format;
use gpui_kit::base::{Popover, PopoverState};
use gpui_kit::component::{ActiveTheme, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, Entity, WeakEntity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::details::{self, Details};
use super::widgets::{Pressable, control_hover, dot, halo_dot, word_fill, word_fill_hover};
use crate::assets::AppIcon;
use crate::model::Model;

const WIDTH: f32 = 400.;

pub fn capsule(model: &Entity<Model>, events: Vec<Event>, unread: usize) -> impl IntoElement {
    let (opened, model) = (model.clone(), model.clone());
    let any = !events.is_empty();
    Popover::new("events")
        .anchor(Anchor::TopLeft)
        .offset(px(6.))
        .on_open_change(move |open, _, cx| {
            if *open {
                opened.update(cx, |m, cx| m.mark_events_seen(cx));
            }
        })
        .trigger_with(move |open, _, cx| trigger(any, unread, open, cx).into_any_element())
        .content(move |_, _, cx| {
            let popover = cx.entity().downgrade();
            list(&model, &popover, &events, cx.theme())
        })
}

fn trigger(any: bool, unread: usize, open: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let color = theme.warning;
    let (label, indicator, bg, border, text_color, weight): (SharedString, AnyElement, _, _, _, _) = match unread {
        0 => (
            if any { "事件" } else { "无事件" }.into(),
            dot(theme.muted_foreground.opacity(0.6)).size(px(5.)).into_any_element(),
            if open { control_hover(theme) } else { theme.foreground.opacity(0.042) },
            theme.transparent,
            theme.muted_foreground,
            FontWeight::MEDIUM,
        ),
        n => (
            format!("{n} 个新事件").into(),
            halo_dot(color).into_any_element(),
            if open { word_fill_hover(color) } else { word_fill(color) },
            color.opacity(0.24),
            if theme.is_dark() { theme.foreground } else { gpui_kit::rgb(0x92400e).into() },
            FontWeight::SEMIBOLD,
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
        .border_1()
        .border_color(border)
        .text_size(px(11.))
        .font_weight(weight)
        .text_color(text_color)
        .pressable(theme)
        .cursor_pointer()
        .hover(move |s| s.bg(if unread == 0 { control_hover(theme) } else { word_fill_hover(color) }))
        .child(indicator)
        .child(label)
}

fn list(model: &Entity<Model>, popover: &WeakEntity<PopoverState>, events: &[Event], theme: &Theme) -> AnyElement {
    let header = h_flex()
        .px_3()
        .pt_2p5()
        .pb_1p5()
        .child(div().flex_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("事件"));
    let now = format::now_ms();
    let rows = events.iter().enumerate().map(|(index, event)| row(model, popover, index, event, now, theme));
    v_flex()
        .id("events-surface")
        .role(Role::List)
        .aria_label("事件")
        .w(px(WIDTH))
        .max_h(px(420.))
        .overflow_y_scroll()
        .p_1p5()
        .rounded(px(super::widgets::POPOVER_RADIUS))
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow(super::widgets::popover_shadow(theme))
        .child(header)
        .when(events.is_empty(), |el| {
            el.child(div().px_3().py_6().flex().justify_center().text_sm().text_color(theme.muted_foreground).child("无事件"))
        })
        .children(rows)
        .into_any_element()
}

fn row(model: &Entity<Model>, popover: &WeakEntity<PopoverState>, index: usize, event: &Event, now: i64, theme: &Theme) -> impl IntoElement {
    let when = event.when(now);
    let detail = event.event.detail.clone();
    let details = Details {
        title: event.title().into(),
        reason: if detail.is_empty() { when.clone() } else { format!("{when}\n{detail}") }.into(),
        log: event.event.process_output_excerpt.clone().map(Into::into),
        logs: event.log_source,
    };
    let (model, popover) = (model.clone(), popover.clone());
    h_flex()
        .id(("event", index))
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
            // The list would stay over the dialog.
            let _ = popover.update(cx, |p, cx| p.dismiss(window, cx));
            details::open(model.clone(), details.clone(), window, cx);
        })
        .child(div().pt(px(2.)).flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Warning).size(px(14.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(event.title()))
                .child(div().text_xs().text_color(theme.muted_foreground).child(when))
                .when(!detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .child(detail),
                    )
                }),
        )
}

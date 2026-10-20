//! Building blocks shared by the pages: cards, status pills, sparklines.

use std::collections::VecDeque;

use app_state::core::{self as core_state, Rate};
use app_state::format;
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::{Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{Div, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Styled, div, px};

/// A rounded panel on the page background.
pub fn card(theme: &Theme) -> Div {
    v_flex().p_4().gap_3().rounded_xl().border_1().border_color(theme.border).bg(theme.background)
}

/// A card's small uppercase-ish heading.
pub fn card_title(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(text.into())
}

/// A small rounded label with a colored dot, like Surge's status indicators.
pub fn pill(label: impl Into<SharedString>, dot: Hsla, theme: &Theme) -> Div {
    h_flex()
        .gap_1p5()
        .px_2p5()
        .h(px(26.))
        .rounded_full()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(div().size(px(7.)).rounded_full().bg(dot))
        .child(label.into())
}

/// A colored dot for a legend or status.
pub fn dot(color: Hsla) -> Div {
    div().flex_shrink_0().size(px(8.)).rounded_full().bg(color)
}

/// `history` padded with zeros in front to `len` points, oldest first, so the newest point is
/// always on the right.
fn padded(history: &VecDeque<Rate>, len: usize) -> Vec<(usize, Rate)> {
    let skip = history.len().saturating_sub(len);
    let padding = len.saturating_sub(history.len());
    let rates = std::iter::repeat_n(Rate::default(), padding).chain(history.iter().skip(skip).copied());
    rates.enumerate().map(|(i, r)| (len - 1 - i, r)).collect()
}

/// A tiny chart of one direction, for the stat cards.
pub fn sparkline(history: &VecDeque<Rate>, pick: fn(&Rate) -> u64, color: Hsla) -> impl IntoElement {
    let chart = AreaChart::new(padded(history, 60))
        .appear(false)
        .interactive(false)
        .x(|(ago, _)| SharedString::from(ago.to_string()))
        .x_axis(false)
        .grid(false)
        .y(move |(_, r)| pick(r) as f64)
        .stroke(color)
        .fill(color.opacity(0.15))
        .linear();
    div().h(px(36.)).child(chart)
}

/// Upload and download over the last [`core_state::HISTORY`] seconds.
pub fn traffic_chart(history: &VecDeque<Rate>, up: Hsla, down: Hsla) -> impl IntoElement {
    let chart = AreaChart::new(padded(history, core_state::HISTORY))
        .id("traffic-chart")
        .appear(false)
        .x(|(ago, _)| SharedString::from(ago.to_string()))
        .x_axis(false)
        .y(|(_, r)| r.down as f64)
        .stroke(down)
        .fill(down.opacity(0.15))
        .name("下载")
        .y(|(_, r)| r.up as f64)
        .stroke(up)
        .fill(up.opacity(0.15))
        .name("上传")
        .linear()
        .y_axis(true)
        .y_tick_count(3)
        .y_tick_format(|v| format::rate(v.max(0.0) as u64))
        .tooltip_title(|(ago, _)| SharedString::from(if *ago == 0 { "现在".into() } else { format!("{ago} 秒前") }))
        .tooltip_value(|_, _, v| SharedString::from(format::rate(v.max(0.0) as u64)));
    div().h(px(160.)).child(chart)
}

/// A label over a value, for the header facts row.
pub fn fact(label: &'static str, value: impl IntoElement, theme: &Theme) -> Div {
    v_flex()
        .gap_0p5()
        .min_w_0()
        .child(div().text_xs().text_color(theme.muted_foreground).child(label))
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(value))
}

/// A horizontal bar `fraction` full.
pub fn bar(fraction: f32, color: Hsla, theme: &Theme) -> Div {
    div()
        .h(px(6.))
        .w_full()
        .rounded_full()
        .bg(theme.secondary)
        .child(div().h_full().rounded_full().bg(color).when(fraction > 0.0, |el| el.w(gpui_kit::relative(fraction.clamp(0.02, 1.0)))))
}

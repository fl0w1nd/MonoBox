//! Building blocks shared by the pages: cards, badges, metrics, status pills, charts.

use std::collections::VecDeque;

use app_state::core::{self as core_state, Rate};
use app_state::format;
use app_state::profiles::{ProxyInbound, ProxyKind};
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::plot::AxisLabelPlacement;
use gpui_kit::component::{Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Div, InteractiveElement, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Styled, div, hsla, linear_color_stop,
    linear_gradient, px,
};

/// Download everywhere: readouts, curves, bars.
pub fn down_color() -> Hsla {
    hsla(217. / 360., 0.91, 0.60, 1.)
}

/// Upload everywhere.
pub fn up_color() -> Hsla {
    hsla(262. / 360., 0.83, 0.66, 1.)
}

/// The outlet and starting the core.
pub fn sky_color() -> Hsla {
    hsla(199. / 360., 0.89, 0.48, 1.)
}

/// The accent under the pointer or pressed.
pub fn sky_pressed() -> Hsla {
    hsla(199. / 360., 0.89, 0.43, 1.)
}

/// Connection counts.
pub fn teal_color() -> Hsla {
    hsla(173. / 360., 0.80, 0.40, 1.)
}

/// The core's own resources.
pub fn amber_color() -> Hsla {
    hsla(32. / 360., 0.95, 0.50, 1.)
}

pub fn node_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.secondary.opacity(0.5) } else { gpui_kit::rgb(0xf3f2f8).into() }
}

/// A white panel on the grey page: low-contrast border, faint shadow.
pub fn card(theme: &Theme) -> Div {
    v_flex()
        .p_4()
        .gap_3()
        .rounded_xl()
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .bg(theme.background)
        .shadow_xs()
}

/// A card's heading.
pub fn card_title(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(text.into())
}

/// Any icon: the component set or the app's extra Lucide icons.
pub type AnyIcon = gpui_kit::assets::IconName;

/// An icon on a square tinted with its color: the color anchor of a card.
pub fn badge(icon: impl Into<AnyIcon>, color: Hsla, size: f32) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_lg()
        .bg(color.opacity(0.12))
        .text_color(color)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon.into()).size(px((size * 0.55).round())))
}

/// A number with its unit set smaller and quieter, on one baseline.
pub fn metric(text: &str, size: f32, color: Hsla, theme: &Theme) -> Div {
    let (value, unit) = text.split_once(' ').unwrap_or((text, ""));
    h_flex()
        .items_baseline()
        .gap_1()
        .child(div().text_size(px(size)).line_height(px(size * 1.15)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(value.to_owned()))
        .child(div().text_size(px((size * 0.46).max(11.))).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(unit.to_owned()))
}

/// A colored dot with a soft ring of the same color.
pub fn halo_dot(color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .size(px(12.))
        .rounded_full()
        .bg(color.opacity(0.2))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(6.)).rounded_full().bg(color))
}

/// A plain colored dot, for legends.
pub fn dot(color: Hsla) -> Div {
    div().flex_shrink_0().size(px(8.)).rounded_full().bg(color)
}

/// A small rounded label with a status dot, for the page header.
pub fn pill(label: impl Into<SharedString>, dot: Hsla, theme: &Theme) -> Div {
    h_flex()
        .gap_1p5()
        .pl_2()
        .pr_2p5()
        .h(px(28.))
        .rounded_full()
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .bg(theme.background)
        .shadow_xs()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(halo_dot(dot))
        .child(label.into())
}

/// A word on a tint of its color (`良好`, `较差`).
pub fn tag(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px_1p5()
        .py_0p5()
        .rounded_md()
        .bg(color.opacity(0.12))
        .text_color(color)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

/// A horizontal bar `fraction` full, on a rounded track.
pub fn bar(fraction: f32, color: Hsla, theme: &Theme) -> Div {
    let fill = div().h_full().rounded_full().bg(color);
    let fill = if fraction > 0.0 { fill.w(gpui_kit::relative(fraction.clamp(0.02, 1.0))) } else { fill };
    div().h(px(6.)).w_full().rounded_full().bg(theme.secondary).child(fill)
}

/// `history` padded with zeros in front to `len` points, oldest first, so the newest point is
/// always on the right.
fn padded(history: &VecDeque<Rate>, len: usize) -> Vec<(usize, Rate)> {
    let skip = history.len().saturating_sub(len);
    let padding = len.saturating_sub(history.len());
    let rates = std::iter::repeat_n(Rate::default(), padding).chain(history.iter().skip(skip).copied());
    rates.enumerate().map(|(i, r)| (len - 1 - i, r)).collect()
}

/// Fades `color` from a tint at the top to nothing at the bottom.
fn fade(color: Hsla) -> gpui_kit::Background {
    linear_gradient(180., linear_color_stop(color.opacity(0.35), 0.), linear_color_stop(color.opacity(0.), 1.))
}

/// The top of the chart's y axis: at least 10 KB/s, so an idle chart is a flat line instead of
/// noise, and otherwise a round number whose half (the middle tick) is round too.
fn chart_ceiling(peak: u64) -> u64 {
    const STEPS: [u64; 9] = [2, 4, 10, 20, 40, 100, 200, 400, 800];
    let peak = peak.max(10 * 1024);
    let mut unit = 1024;
    loop {
        if let Some(top) = STEPS.iter().map(|s| s * unit).find(|top| *top >= peak) {
            return top;
        }
        unit *= 1024;
    }
}

/// An axis label: `2 MB/s`, not `2.00 MB/s`.
fn axis_rate(v: f64) -> String {
    let text = format::rate(v as u64);
    let Some((number, unit)) = text.split_once(' ') else { return text };
    let number = if number.contains('.') { number.trim_end_matches('0').trim_end_matches('.') } else { number };
    format!("{number} {unit}")
}

/// Download and upload over the last [`core_state::HISTORY`] seconds.
pub fn traffic_chart(history: &VecDeque<Rate>) -> impl IntoElement {
    let (up, down) = (up_color(), down_color());
    let peak = history.iter().map(|r| r.up.max(r.down)).max().unwrap_or(0);
    let chart = AreaChart::new(padded(history, core_state::HISTORY))
        .id("traffic-chart")
        .appear(false)
        .x(|(ago, _)| SharedString::from(ago.to_string()))
        .x_axis(false)
        .y(|(_, r)| r.down as f64)
        .stroke(down)
        .fill(fade(down))
        .name("下载")
        .y(|(_, r)| r.up as f64)
        .stroke(up)
        .fill(fade(up))
        .name("上传")
        // A smoothed curve overshoots below zero around bursts; straight segments stay honest.
        .linear()
        .grid_dashed(true)
        .y_axis(true)
        .y_axis_label_placement(AxisLabelPlacement::Inside)
        .y_domain(0.0, chart_ceiling(peak) as f64)
        // The ceiling already leaves room above the peak; padding would knock the ticks off round values.
        .y_padding(0., 0.)
        .y_tick_count(3)
        .y_tick_format(|v| if v <= 0.0 { String::new() } else { axis_rate(v) })
        .tooltip_title(|(ago, _)| SharedString::from(if *ago == 0 { "现在".into() } else { format!("{ago} 秒前") }))
        .tooltip_value(|_, _, v| SharedString::from(format::rate(v.max(0.0) as u64)));
    div().size_full().child(chart)
}

/// A local proxy endpoint as a two-part capsule: the protocol in capitals on a tint, then the
/// address in a monospace face, then (unless `compact`) a copy glyph. The caller makes it clickable.
pub fn endpoint(inbound: &ProxyInbound, compact: bool, theme: &Theme) -> Div {
    let kind = match inbound.kind {
        ProxyKind::Mixed => "MIXED",
        ProxyKind::Http => "HTTP",
        ProxyKind::Socks => "SOCKS",
    };
    let accent = sky_color();
    h_flex()
        .h(px(24.))
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .overflow_hidden()
        .text_xs()
        .child(
            div()
                .h_full()
                .px_1p5()
                .flex()
                .items_center()
                .bg(accent.opacity(0.12))
                .text_color(accent)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .child(kind),
        )
        .child(div().pl_2().pr_1p5().font_family("Menlo").child(format!("{}:{}", inbound.host, inbound.port)))
        .when(compact, |el| el.pr_1())
        .when(!compact, |el| el.child(div().pr_1p5().text_color(theme.muted_foreground).child(Icon::new(IconName::Copy).size(px(11.)))))
}

/// The one big call to action of a screen: full width, in the accent color.
pub fn big_button(icon: impl Into<AnyIcon>, label: impl Into<SharedString>, enabled: bool) -> Div {
    let accent = sky_color();
    h_flex()
        .w_full()
        .h(px(40.))
        .gap_2()
        .justify_center()
        .rounded_lg()
        .bg(if enabled { accent } else { accent.opacity(0.4) })
        .text_color(gpui_kit::white())
        .font_weight(FontWeight::SEMIBOLD)
        .shadow_xs()
        .when(enabled, |el| el.cursor_pointer().hover(|s| s.bg(sky_pressed())))
        .child(Icon::new(icon.into()).size(px(15.)))
        .child(label.into())
}

/// A stable color for a name, for letter avatars.
pub fn name_color(name: &str) -> Hsla {
    let hash = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    hsla((hash % 360) as f32 / 360., 0.55, 0.55, 1.)
}

/// The first letter of `name` on a tinted circle.
pub fn avatar(name: &str, size: f32) -> Div {
    let color = name_color(name);
    let letter: String = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_full()
        .bg(color.opacity(0.15))
        .text_color(color)
        .text_size(px(size * 0.5))
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(letter)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_ceilings_are_round() {
        assert_eq!(chart_ceiling(0), 10 * 1024);
        assert_eq!(chart_ceiling(319 * 1024), 400 * 1024);
        assert_eq!(chart_ceiling(900 * 1024), 2 * 1024 * 1024);
        assert_eq!(chart_ceiling(1080 * 1024), 2 * 1024 * 1024);
        assert_eq!(chart_ceiling(30 * 1024 * 1024), 40 * 1024 * 1024);
        assert_eq!(axis_rate(2. * 1024. * 1024.), "2 MB/s");
        assert_eq!(axis_rate(1.5 * 1024. * 1024.), "1.5 MB/s");
        assert_eq!(axis_rate(200. * 1024.), "200 KB/s");
    }
}

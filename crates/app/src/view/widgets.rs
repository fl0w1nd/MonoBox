//! Building blocks shared by the pages: cards, badges, metrics, status pills, charts.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use app_state::core::{self as core_state, Rate};
use app_state::format;
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::plot::AxisLabelPlacement;
use gpui_kit::component::{Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Div, Entity, FontFeatures, InteractiveElement, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Styled, div, hsla, linear_color_stop,
    App, BoxShadow, ElementId, RenderOnce, Role, StatefulInteractiveElement, SpringAnimation, SpringConfig, TextRun, Window,
    AnimationExt, Pixels, canvas, linear_gradient, px,
};

/// A quick spring with a little give, shared by navigation and selection.
pub fn ui_spring() -> SpringConfig {
    let frequency = std::f32::consts::TAU / 0.32;
    SpringConfig::new(frequency * frequency, 2. * 0.86 * frequency, 1.)
}

/// Small secondary actions share the same ink and pointer feedback.
pub fn quiet_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    Button::new(id)
        .small()
        .rounded(px(7.))
        .custom(ButtonCustomVariant::new(cx)
            .foreground(theme.muted_foreground)
            .hover(theme.foreground.opacity(0.08))
            .active(theme.foreground.opacity(0.13)))
}

/// A raised, bordered push button for secondary actions in cards and dialogs.
pub fn action_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    Button::new(id)
        .small()
        .outline()
        .h(px(28.))
        .px_2p5()
        .rounded(px(7.))
        .border_color(theme.border.opacity(0.85))
        .shadow_xs()
}

/// A primary filled button with matching height, rounding, and subtle elevation.
pub fn primary_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .primary()
        .h(px(28.))
        .px_3()
        .rounded(px(7.))
        .shadow_xs()
}

/// A restrained destructive button for in-page actions: soft red fill, red border, red ink.
pub fn danger_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .danger()
        .outline()
        .h(px(28.))
        .px_2p5()
        .rounded(px(7.))
}

/// A recessed 28px text field for settings cards and dialogs.
///
/// Note: `Input::h()` in `gpui-component` only applies to multi-line inputs, so single-line
/// height must be set through `Styled::style().size.height`.
pub fn text_input(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    let mut input = Input::new(state)
        .small()
        .px_2p5()
        .rounded(px(7.))
        .bg(theme.foreground.opacity(0.035))
        .border_color(theme.border.opacity(0.75));
    input.style().size.height = Some(px(28.).into());
    input
}

/// A 28px search field that lines up with segmented controls and capsules in page toolbars.
pub fn toolbar_search(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    let mut input = Input::new(state)
        .small()
        .cleanable(true)
        .prefix(Icon::new(AnyIcon::Search).size(px(13.)).text_color(theme.muted_foreground))
        .px_2p5()
        .rounded_full()
        .bg(theme.background)
        .border_color(theme.border.opacity(0.7))
        .shadow_xs();
    input.style().size.height = Some(px(28.).into());
    input
}

type SegmentHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// A compact segmented picker with a shared sliding selection surface.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    labels: Vec<SharedString>,
    counts: Vec<Option<usize>>,
    selected: usize,
    on_select: SegmentHandler,
}

impl Segmented {
    pub fn new(
        id: impl Into<ElementId>,
        labels: impl IntoIterator<Item = impl Into<SharedString>>,
        selected: usize,
        on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            labels: labels.into_iter().map(Into::into).collect(),
            counts: Vec::new(),
            selected,
            on_select: Rc::new(on_select),
        }
    }

    pub fn counts(mut self, counts: impl IntoIterator<Item = Option<usize>>) -> Self {
        self.counts = counts.into_iter().collect();
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme;
        let theme = cx.theme().clone();
        let font = window.text_style().font();
        let mut medium_font = font.clone();
        medium_font.weight = FontWeight::MEDIUM;
        let widths = self.labels.iter().enumerate().map(|(i, label)| {
            let label_w = window.text_system().shape_line(label.clone(), px(12.), &[TextRun {
                len: label.len(), font: medium_font.clone(), color: theme.foreground,
                background_color: None, underline: None, strikethrough: None,
            }], None).width;
            let count_w = self.counts.get(i).copied().flatten().map_or(px(0.), |n| {
                let s = SharedString::from(n.to_string());
                px(5.) + window.text_system().shape_line(s.clone(), px(11.), &[TextRun {
                    len: s.len(), font: font.clone(), color: theme.muted_foreground,
                    background_color: None, underline: None, strikethrough: None,
                }], None).width
            });
            label_w + count_w + px(24.)
        }).collect::<Vec<_>>();
        let count = self.labels.len();
        let selected = self.selected.min(count.saturating_sub(1));
        let mut offset = px(0.);
        let positions = widths.iter().map(|&width| {
            let x = offset;
            offset += width;
            x
        }).collect::<Vec<_>>();
        let pill_widths = widths.clone();
        let focus_state = window.use_keyed_state(self.id.clone(), cx, |_, cx| {
            (0..count).map(|_| cx.focus_handle()).collect::<Vec<_>>()
        });
        let focus = focus_state.update(cx, |handles, cx| {
            handles.resize_with(count, || cx.focus_handle());
            handles.clone()
        });
        let counts = self.counts;
        h_flex()
            .id(self.id)
            .role(Role::TabList)
            .relative()
            .flex_shrink_0()
            .h(px(28.))
            .p(px(3.))
            .rounded_full()
            .bg(theme.foreground.opacity(0.055))
            .children((count > 0).then(|| {
                div().absolute().top(px(3.)).h(px(22.)).rounded_full()
                    .bg(theme.background)
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(0.), theme.foreground.opacity(0.06)).spread_radius(px(0.5)),
                        BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.08)).blur_radius(px(2.)),
                    ])
                    .with_spring("segment-pill", SpringAnimation::new(ui_spring()).to(selected as f32), move |el, value| {
                        let value = value.clamp(0., (count - 1) as f32);
                        let left = value.floor() as usize;
                        let right = value.ceil() as usize;
                        let phase = value.fract();
                        el.left(px(3.) + positions[left] + (positions[right] - positions[left]) * phase)
                            .w(pill_widths[left] + (pill_widths[right] - pill_widths[left]) * phase)
                    })
            }))
            .children(self.labels.into_iter().enumerate().map(|(index, label)| {
                let on_click = self.on_select.clone();
                let on_key = self.on_select.clone();
                let clicked_focus = focus[index].clone();
                let key_focus = focus.clone();
                let is_selected = index == selected;
                let item_count = counts.get(index).copied().flatten();
                let aria = match item_count {
                    Some(n) => SharedString::from(format!("{label} {n}")),
                    None => label.clone(),
                };
                h_flex()
                    .id(index)
                    .role(Role::Tab)
                    .aria_label(aria)
                    .aria_selected(is_selected)
                    .track_focus(&focus[index])
                    .w(widths[index]).h_full().justify_center().gap(px(5.)).rounded_full()
                    .text_size(px(12.))
                    .when(is_selected, |el| el.font_weight(FontWeight::MEDIUM).text_color(theme.foreground))
                    .when(!is_selected, |el| {
                        el.text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.foreground.opacity(0.04)).text_color(theme.foreground))
                    })
                    .active(|s| s.bg(theme.foreground.opacity(0.08)))
                    .focus_visible(|s| s.border_1().border_color(theme.ring))
                    .on_click(move |_, window, cx| {
                        window.focus(&clicked_focus, cx);
                        on_click(&index, window, cx);
                    })
                    .on_key_down(move |event, window, cx| {
                        let next = match event.keystroke.key.as_str() {
                            "left" => (index + count - 1) % count,
                            "right" => (index + 1) % count,
                            "home" => 0,
                            "end" => count - 1,
                            "enter" | "space" => index,
                            _ => return,
                        };
                        window.focus(&key_focus[next], cx);
                        on_key(&next, window, cx);
                        cx.stop_propagation();
                    })
                    .child(label)
                    .children(item_count.map(|n| {
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::NORMAL)
                            .font_features(tabular())
                            .text_color(if is_selected { theme.muted_foreground } else { theme.muted_foreground.opacity(0.7) })
                            .child(n.to_string())
                    }))
            }))
    }
}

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

/// The local proxy.
pub fn inbound_color() -> Hsla {
    hsla(145. / 360., 0.58, 0.42, 1.)
}

/// The window under the cards, sidebar included: one surface, so the sidebar is not a separate
/// panel. In light mode a cool grey drifting from blue at the top left to lavender at the bottom
/// right, with [`window_glow`] warming the top right corner.
pub fn window_background(theme: &Theme) -> gpui_kit::Background {
    if theme.is_dark() {
        theme.background.blend(theme.secondary.opacity(0.4)).into()
    } else {
        linear_gradient(135., linear_color_stop(gpui_kit::rgb(0xe9eff5), 0.), linear_color_stop(gpui_kit::rgb(0xe7e6f3), 1.))
    }
}

/// A warm wash fading out from the window's top right corner, over [`window_background`].
pub fn window_glow(theme: &Theme) -> Option<gpui_kit::Background> {
    let warm = Hsla::from(gpui_kit::rgb(0xf3efec));
    (!theme.is_dark()).then(|| linear_gradient(225., linear_color_stop(warm, 0.), linear_color_stop(warm.opacity(0.), 0.55)))
}

/// The current sidebar entry: a step darker than the window, in the same hue.
pub fn sidebar_selection(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.1) } else { gpui_kit::rgb(0xdce3ea).into() }
}

pub fn node_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.secondary.opacity(0.5) } else { gpui_kit::rgb(0xf6f7fa).into() }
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

/// The title row and paddings around a dialog's body.
pub const DIALOG_CHROME: f32 = 56.;
/// An alert: a title, a line or two and its buttons.
pub const ALERT_HEIGHT: f32 = 120.;

/// The top margin that centers a dialog `height` tall, as macOS centers its alerts;
/// gpui-component puts every dialog a tenth of the window down.
pub fn centered_top(window: &Window, height: f32) -> Pixels {
    ((window.viewport_size().height - px(height)) / 2.).max(px(16.))
}

/// Records the height of the element it is laid over (absolutely), so a dialog can center
/// itself on its body; a change redraws once more.
pub fn measure(height: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let measured = f32::from(bounds.size.height);
            if (height.get() - measured).abs() > 0.5 {
                height.set(measured);
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// A label on the left, its value on the right, over a hairline.
pub fn setting_row(label: &'static str, value: impl IntoElement, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(42.))
        .py_2()
        .gap_4()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
        .child(div().flex_1().text_sm().child(label))
        .child(value)
}

/// A settings card whose top and bottom padding balance its header and last `setting_row`.
pub fn setting_card(theme: &Theme) -> Div {
    card(theme).px_4().pt_3p5().pb_1p5().gap_0()
}

/// A card header with a lit `tile_icon`, title, and optional trailing status or action.
pub fn section_header(
    icon: impl Into<Icon>,
    color: Hsla,
    title: impl Into<SharedString>,
    trailing: Option<gpui_kit::AnyElement>,
) -> Div {
    h_flex()
        .gap_2p5()
        .pb_3()
        .child(tile_icon(icon, color, 26.))
        .child(div().flex_1().min_w_0().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .children(trailing)
}

/// A card's heading.
pub fn card_title(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(text.into())
}

/// Any icon: the component set or the app's extra Lucide icons.
pub type AnyIcon = gpui_kit::assets::IconName;

/// An icon on a square tinted with its color: the color anchor of a card.
pub fn badge(icon: impl Into<Icon>, color: Hsla, size: f32) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_lg()
        .bg(color.opacity(0.12))
        .text_color(color)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px((size * 0.55).round())))
}

/// A white glyph on a solid rounded square of its color, lit from above, like the rows of the
/// system's settings: the label of a setting rather than the color anchor of a card.
pub fn tile_icon(icon: impl Into<Icon>, color: Hsla, size: f32) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px((size * 0.26).round()))
        .bg(linear_gradient(180., linear_color_stop(color.blend(gpui_kit::white().opacity(0.14)), 0.), linear_color_stop(color, 1.)))
        .shadow(vec![
            BoxShadow::new(px(0.), px(0.5), gpui_kit::white().opacity(0.3)).inset(),
            BoxShadow::new(px(0.), px(0.5), gpui_kit::black().opacity(0.12)).blur_radius(px(1.)),
        ])
        .text_color(gpui_kit::white())
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px((size * 0.58).round())))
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

/// Figures of equal width, so counting numbers keep still.
pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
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

/// A compact primary action with a restrained highlight and shadow.
pub fn big_button(icon: impl Into<AnyIcon>, label: impl Into<SharedString>, enabled: bool) -> Div {
    let accent = sky_color().blend(gpui_kit::black().opacity(0.12));
    h_flex()
        .min_w(px(104.))
        .h(px(32.))
        .px_4()
        .gap_1p5()
        .justify_center()
        .rounded(px(7.))
        .bg(linear_gradient(180., linear_color_stop(accent.blend(gpui_kit::white().opacity(0.035)), 0.), linear_color_stop(accent, 1.)))
        .text_color(gpui_kit::white())
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), gpui_kit::white().opacity(0.18)).inset(),
            BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.1)).blur_radius(px(2.)),
        ])
        .when(!enabled, |el| el.opacity(0.45))
        .when(enabled, |el| el.cursor_pointer().hover(|s| s.bg(accent.blend(gpui_kit::black().opacity(0.06)))))
        .child(Icon::new(icon.into()).size(px(13.)))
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

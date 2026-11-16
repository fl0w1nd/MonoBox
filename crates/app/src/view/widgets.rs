//! Building blocks shared by the pages: cards, badges, metrics, status pills, charts.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use app_state::core::{self as core_state, Rate};
use app_state::format;
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName, Sizable, Theme, h_flex, v_flex};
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

/// The Windows caption uses native hit testing for dragging and window controls.
pub fn windows_title_bar(events: impl IntoElement, window: &Window, cx: &App) -> impl IntoElement {
    use gpui_kit::WindowControlArea;
    use gpui_kit::component::ActiveTheme;
    let theme = cx.theme();
    let maximized = window.is_maximized();
    let controls = [
        ("window-minimize", "最小化", IconName::WindowMinimize, WindowControlArea::Min),
        (
            "window-maximize",
            if maximized { "还原" } else { "最大化" },
            if maximized { IconName::WindowRestore } else { IconName::WindowMaximize },
            WindowControlArea::Max,
        ),
        ("window-close", "关闭", IconName::WindowClose, WindowControlArea::Close),
    ];
    h_flex()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(super::TITLE_BAR_HEIGHT))
        .child(div().w(px(super::SIDEBAR_WIDTH + super::PAGE_PADDING)).h_full().window_control_area(WindowControlArea::Drag))
        .child(events)
        .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
        .children(controls.into_iter().map(|(id, label, icon, area)| {
            let close = area == WindowControlArea::Close;
            h_flex()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .w(px(46.))
                .h_full()
                .flex_shrink_0()
                .justify_center()
                .text_color(theme.foreground)
                .hover(|s| s.bg(if close { theme.danger } else { theme.secondary_hover })
                    .text_color(if close { theme.danger_foreground } else { theme.foreground }))
                .active(|s| s.bg(if close { theme.danger_active } else { theme.secondary_active }))
                .window_control_area(area)
                .child(Icon::new(icon).size(px(16.)))
        }))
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
    selected: usize,
    on_select: SegmentHandler,
    compact: bool,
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
            selected,
            on_select: Rc::new(on_select),
            compact: false,
        }
    }

    /// 24px tall with squared corners and smaller labels, for a card's header.
    pub fn compact(mut self) -> Self {
        self.compact = true;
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
        // Height, inset, label size and side padding, outer and inner rounding.
        let (height, inset, text, padding, outer) =
            if self.compact { (24., 2., 11., 20., 8.) } else { (28., 3., 12., 24., 14.) };
        let inner = outer - inset;
        let widths = self.labels.iter().map(|label| {
            let label_w = window.text_system().shape_line(label.clone(), px(text), &[TextRun {
                len: label.len(), font: medium_font.clone(), color: theme.foreground,
                background_color: None, underline: None, strikethrough: None,
            }], None).width;
            label_w + px(padding)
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
        h_flex()
            .id(self.id)
            .role(Role::TabList)
            .relative()
            .flex_shrink_0()
            .h(px(height))
            .p(px(inset))
            .rounded(px(outer))
            .bg(theme.foreground.opacity(0.055))
            .when(self.compact, |el| el.shadow(vec![
                BoxShadow::new(px(0.), px(0.), theme.foreground.opacity(0.045)).spread_radius(px(1.)),
            ]))
            .children((count > 0).then(|| {
                div().absolute().top(px(inset)).h(px(height - 2. * inset)).rounded(px(inner))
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
                        el.left(px(inset) + positions[left] + (positions[right] - positions[left]) * phase)
                            .w(pill_widths[left] + (pill_widths[right] - pill_widths[left]) * phase)
                    })
            }))
            .children(self.labels.into_iter().enumerate().map(|(index, label)| {
                let on_click = self.on_select.clone();
                let on_key = self.on_select.clone();
                let clicked_focus = focus[index].clone();
                let key_focus = focus.clone();
                let is_selected = index == selected;
                h_flex()
                    .id(index)
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(is_selected)
                    .track_focus(&focus[index])
                    .w(widths[index]).h_full().justify_center().gap(px(5.)).rounded(px(inner))
                    .text_size(px(text))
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
            }))
    }
}

/// Download everywhere: readouts, curves, bars.
pub fn down_color() -> Hsla {
    gpui_kit::rgb(0x2f7cf6).into()
}

/// Upload everywhere.
pub fn up_color() -> Hsla {
    gpui_kit::rgb(0x6858f2).into()
}

/// The outlet and starting the core.
pub fn sky_color() -> Hsla {
    gpui_kit::rgb(0x0d9ddb).into()
}

/// The accent under the pointer or pressed.
pub fn sky_pressed() -> Hsla {
    sky_color().blend(gpui_kit::black().opacity(0.1))
}

/// Connection counts.
pub fn teal_color() -> Hsla {
    gpui_kit::rgb(0x14b8a6).into()
}

/// The core's own resources.
pub fn amber_color() -> Hsla {
    hsla(32. / 360., 0.95, 0.50, 1.)
}

/// The local proxy.
pub fn inbound_color() -> Hsla {
    hsla(145. / 360., 0.58, 0.42, 1.)
}

/// The window under the cards, sidebar included: one flat surface, so the sidebar is not a separate
/// panel.
pub fn window_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.background.blend(theme.secondary.opacity(0.4)) } else { gpui_kit::rgb(0xedeff3).into() }
}

/// The current sidebar entry: a step darker than the window, in the same hue.
pub fn sidebar_selection(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.1) } else { gpui_kit::rgb(0xdce3ea).into() }
}

/// The grey of a tile, a field or a node inside a white card.
pub fn node_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.secondary.opacity(0.5) } else { gpui_kit::rgb(0xf4f5f7).into() }
}

/// A one-pixel rule between rows and around controls that need an edge.
pub fn hairline(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.08) } else { Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.06) }
}

/// The shadow of a floating surface (menus, lists, toasts): a one-pixel ring and a soft drop.
pub fn popover_shadow(theme: &Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), hairline(theme)).spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(12.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.14)).blur_radius(px(32.)),
    ]
}

/// The rounding and padding of a floating surface.
pub const POPOVER_RADIUS: f32 = 14.;

/// A toolbar capsule that opens a menu: an icon, the current value and a chevron, white like the
/// toolbar search field. Open, its edge takes the focus ring.
pub fn menu_trigger(id: &'static str, name: &'static str, icon: impl Into<Icon>, label: impl Into<SharedString>, open: bool, cx: &App) -> gpui_kit::Stateful<Div> {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    h_flex()
        .id(id)
        .role(Role::ComboBox)
        .aria_label(name)
        .flex_shrink_0()
        .h(px(28.))
        .pl_2p5()
        .pr_2()
        .gap_1p5()
        .rounded_full()
        .border_1()
        .border_color(if open { theme.ring } else { theme.border.opacity(0.7) })
        .bg(theme.background)
        .shadow_xs()
        .text_size(px(12.))
        .cursor_pointer()
        .hover(|s| s.border_color(theme.border))
        .child(div().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(13.))))
        .child(label.into())
        .child(div().text_color(theme.muted_foreground).child(Icon::new(IconName::ChevronDown).size(px(12.))))
}

/// The rounding of a card, and of the tiles inside it.
pub const CARD_RADIUS: f32 = 15.;
pub const TILE_RADIUS: f32 = 10.;

/// Good, fair and bad, everywhere a state is told by color: switches, delays, quotas.
pub fn good_color() -> Hsla {
    gpui_kit::rgb(0x22a55a).into()
}

pub fn fair_color() -> Hsla {
    gpui_kit::rgb(0xf59e0b).into()
}

pub fn bad_color() -> Hsla {
    gpui_kit::rgb(0xe5484d).into()
}

/// A node that has not been tested.
pub fn untested_color(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.25) } else { gpui_kit::rgb(0xc9ced6).into() }
}

/// Under 800 ms good, under 1500 ms fair, otherwise bad.
pub fn delay_color(delay: u32) -> Hsla {
    match delay {
        0..800 => good_color(),
        800..1500 => fair_color(),
        _ => bad_color(),
    }
}

/// `tone` set on a light tint of itself, for a fill behind text of that tone.
pub fn tint(tone: Hsla, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone.opacity(0.2) } else { gpui_kit::white().blend(tone.opacity(0.17)) }
}

/// Text in `tone` on its [`tint`]: darker than the tone, to read on the light fill.
pub fn tint_ink(tone: Hsla, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone } else { tone.blend(gpui_kit::black().opacity(0.2)) }
}

/// A grey rounded square inside a card, holding one fact or control.
pub fn tile(theme: &Theme) -> Div {
    div().rounded(px(TILE_RADIUS)).bg(node_background(theme))
}

/// A white panel on the grey page: no border, no shadow.
pub fn card(theme: &Theme) -> Div {
    v_flex().p_4().gap_3().rounded(px(CARD_RADIUS)).bg(theme.background)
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
        .border_color(hairline(theme))
        .child(div().flex_1().text_sm().child(label))
        .child(value)
}

/// A switch that a mouse click does not focus, as buttons are not: focused, it keeps its focus
/// ring after the click. Tab still focuses it.
pub fn plain_switch(switch: gpui_kit::component::switch::Switch) -> Div {
    div().capture_any_mouse_down(|_, window, _| window.prevent_default()).child(switch)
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

/// A white glyph on a solid rounded square of its color, lit from above: the label of a setting
/// rather than the color anchor of a card.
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
        .child(div().text_size(px(size)).line_height(px(size * 1.15)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(color).child(value.to_owned()))
        .when(!unit.is_empty(), |el| {
            el.child(div().text_size(px((size * 0.46).max(11.))).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(unit.to_owned()))
        })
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

/// A switch in the page header, its state told by color and a crisp edge: on a tint of `tone`, or
/// a quiet raised surface while off (`None`).
pub fn pill(label: impl Into<SharedString>, tone: Option<Hsla>, theme: &Theme) -> Div {
    let (fill, border, dot, ink) = match tone {
        Some(tone) => (tint(tone, theme), tone.opacity(if theme.is_dark() { 0.32 } else { 0.24 }), tone, tint_ink(tone, theme)),
        None if theme.is_dark() => (
            theme.foreground.opacity(0.07),
            gpui_kit::white().opacity(0.09),
            theme.muted_foreground.opacity(0.65),
            theme.muted_foreground,
        ),
        None => (
            gpui_kit::white().opacity(0.78),
            hairline(theme),
            gpui_kit::rgb(0xa0a8b4).into(),
            gpui_kit::rgb(0x525866).into(),
        ),
    };
    h_flex()
        .flex_shrink_0()
        .gap(px(7.))
        .pl(px(10.))
        .pr_3()
        .h(px(28.))
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(border)
        .shadow(vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.03)).blur_radius(px(2.))])
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(dot))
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
    linear_gradient(180., linear_color_stop(color.opacity(0.18), 0.), linear_color_stop(color.opacity(0.), 1.))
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

/// One rate series over the last [`core_state::HISTORY`] seconds, filling its box, with dashed
/// lines across the plot.
pub fn rate_chart(
    id: &'static str,
    label: &'static str,
    color: Hsla,
    history: &VecDeque<Rate>,
    select: fn(Rate) -> u64,
) -> impl IntoElement {
    let peak = history.iter().copied().map(select).max().unwrap_or(0);
    let chart = AreaChart::new(padded(history, core_state::HISTORY))
        .id(id)
        .appear(false)
        .x(|(ago, _)| SharedString::from(ago.to_string()))
        .x_axis(false)
        .grid(true)
        .y_tick_count(2)
        .grid_dashed(true)
        .y(move |(_, r)| select(*r) as f64)
        .stroke(color)
        .fill(fade(color))
        .name(label)
        .natural()
        .y_domain(0.0, chart_ceiling(peak) as f64)
        // The zero baseline is the plot's clipping edge; the card leaves space below it.
        .y_padding(10., 0.)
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
    hsla((hash % 360) as f32 / 360., 0.42, 0.47, 1.)
}

/// The first letter of `name` on a tinted circle.
pub fn avatar(name: &str, size: f32) -> Div {
    let color = name_color(name);
    let letter: String = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_full()
        .bg(color.opacity(0.13))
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
    }
}

//! Building blocks shared by the pages: cards, badges, metrics, status pills, charts.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use app_state::core::{self as core_state, Rate};
use app_state::format;
use gpui_kit::base::motion::spring;
use gpui_kit::base::{Switch as BaseSwitch, SwitchThumb, SwitchTrack};
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, App, Background, BoxShadow, ClickEvent, ClipboardItem, Div, ElementId, Entity, FocusHandle, FontFeatures, FontWeight, Global, Hsla,
    InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, SpringAnimation, SpringConfig,
    StatefulInteractiveElement, Styled, TextRun, Window, canvas, div, hsla, linear_color_stop, linear_gradient, px,
};

use crate::assets::AppIcon;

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
        .rounded(px(CONTROL_RADIUS))
        .custom(ButtonCustomVariant::new(cx)
            .foreground(theme.muted_foreground)
            .hover(control_hover(theme))
            .active(control_press(theme)))
}

/// The Windows caption uses native hit testing for dragging and window controls.
pub fn windows_title_bar(events: Option<gpui_kit::AnyElement>, window: &Window, cx: &App) -> impl IntoElement {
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
        .children(events)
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
        .h(px(29.))
        .px_3()
        .rounded(px(CONTROL_RADIUS))
        .shadow(raised_shadow(theme))
}

/// An [`action_button`] for a card's or a section's title line: 26px high.
pub fn compact_button(id: impl Into<ElementId>, cx: &App) -> Button {
    action_button(id, cx).xsmall().h(px(26.)).px_2()
}

/// The copy button pressed last, until [`COPIED_FOR`] has passed since the press.
#[derive(Default)]
struct Copied {
    key: Option<SharedString>,
    serial: u64,
}

impl Global for Copied {}

/// How long a copy button shows a check after its press.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1200);

/// Puts `text` on the clipboard and marks the copy button `key` as just pressed: [`copy_icon`]
/// gives it a check for [`COPIED_FOR`], or until another copy.
pub fn copy(key: impl Into<SharedString>, text: impl Into<String>, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    let copied = cx.default_global::<Copied>();
    copied.key = Some(key.into());
    copied.serial += 1;
    let serial = copied.serial;
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(COPIED_FOR).await;
        cx.update(|cx| {
            let copied = cx.default_global::<Copied>();
            if copied.serial == serial {
                copied.key = None;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// A check in the success color while `key` is marked by [`copy`], else the copy icon.
pub fn copy_icon(key: &str, cx: &App) -> Icon {
    if cx.try_global::<Copied>().and_then(|copied| copied.key.as_deref()) == Some(key) {
        let theme = gpui_kit::component::ActiveTheme::theme(cx);
        Icon::new(AppIcon::Check).text_color(tint_ink(good_color(), theme))
    } else {
        Icon::new(AppIcon::Copy)
    }
}

/// A small [`quiet_button`] that [`copy`]s `text`. `key` is its element id and its mark, so it is
/// unique among the copy buttons on screen. The click stops at the button.
pub fn copy_button(key: impl Into<SharedString>, text: impl Into<SharedString>, cx: &App) -> Button {
    let (key, text) = (key.into(), text.into());
    quiet_button(key.clone(), cx).xsmall().icon(copy_icon(&key, cx)).on_click(move |_, _, cx| {
        cx.stop_propagation();
        copy(key.clone(), text.to_string(), cx);
    })
}

/// Disabling for [`action_button`] and [`primary_button`]: the shadow they are given is the
/// caller's, which the component keeps when it disables them.
pub trait RaisedButton {
    /// Disabled, the button lies flat: no shadow under the component's disabled colors.
    fn disabled_raised(self, disabled: bool) -> Self;
}

impl RaisedButton for Button {
    fn disabled_raised(self, disabled: bool) -> Self {
        use gpui_kit::component::Disableable;
        let button = self.disabled(disabled);
        if disabled { button.shadow(Vec::new()) } else { button }
    }
}

/// A primary filled button with matching height, rounding, and subtle elevation.
pub fn primary_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .primary()
        .h(px(29.))
        .px_3()
        .rounded(px(CONTROL_RADIUS))
        .shadow(vec![BoxShadow::new(px(0.), px(1.), sky_color().opacity(0.22)).blur_radius(px(2.))])
}

/// A restrained destructive button for in-page actions: soft red fill, red border, red ink.
pub fn danger_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .danger()
        .outline()
        .h(px(29.))
        .px_2p5()
        .rounded(px(CONTROL_RADIUS))
}

/// A recessed 29px text field for settings cards and dialogs.
///
/// Note: `Input::h()` in `gpui-component` only applies to multi-line inputs, so single-line
/// height must be set through `Styled::style().size.height`.
pub fn text_input(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    let mut input = Input::new(state)
        .small()
        .px_2p5()
        .rounded(px(CONTROL_RADIUS))
        .bg(node_background(theme))
        .border_color(recessed_border(theme));
    input.style().size.height = Some(px(29.).into());
    input
}

/// A 29px search field that lines up with segmented controls and capsules in page toolbars.
pub fn toolbar_search(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    let mut input = Input::new(state)
        .small()
        .cleanable(true)
        .prefix(Icon::new(AppIcon::Search).size(px(13.5)).text_color(theme.muted_foreground))
        .px_2p5()
        .rounded_full()
        .bg(theme.background)
        .border_color(control_border(theme))
        .shadow(raised_shadow(theme));
    input.style().size.height = Some(px(29.).into());
    input
}

type SegmentHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// A segmented picker: a recessed track and a raised selection that slides between the labels.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    labels: Vec<SharedString>,
    selected: usize,
    on_select: SegmentHandler,
    compact: bool,
    squared: bool,
    disabled: bool,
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
            squared: false,
            disabled: false,
        }
    }

    /// 24px tall with squared corners and smaller labels, for a card's header.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// 29px tall with [`CONTROL_RADIUS`] corners, matching adjacent fields and push buttons.
    pub fn squared(mut self) -> Self {
        self.squared = true;
        self
    }

    /// Dimmed, out of the tab order, and deaf to the pointer and the keys.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme;
        let (track_bg, track_edge, pill_bg, pill_edge, pill_shadow, ink, muted, ring, press) = {
            let theme = cx.theme();
            (
                node_background(theme),
                recessed_border(theme),
                raised_background(theme),
                control_border(theme),
                raised_shadow(theme),
                theme.foreground,
                theme.muted_foreground,
                theme.ring,
                control_press(theme),
            )
        };
        let font = window.text_style().font();
        let mut medium_font = font.clone();
        medium_font.weight = FontWeight::MEDIUM;
        // Height, inset inside the 1px edge, label size and side padding, outer rounding.
        let (height, inset, text, padding, outer) = if self.compact {
            (24., 1., 11., 20., CONTROL_RADIUS)
        } else if self.squared {
            (29., 2., 11.5, 20., CONTROL_RADIUS)
        } else {
            (29., 2., 12., 24., 14.5)
        };
        let edge = 1.;
        let inner = outer - edge - inset;
        let widths = self.labels.iter().map(|label| {
            let label_w = window.text_system().shape_line(label.clone(), px(text), &[TextRun {
                len: label.len(), font: medium_font.clone(), color: ink,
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
        let disabled = self.disabled;
        let focus_state = window.use_keyed_state(self.id.clone(), cx, |_, cx| {
            (0..count).map(|_| cx.focus_handle()).collect::<Vec<_>>()
        });
        let focus = focus_state.update(cx, |handles, cx| {
            handles.resize_with(count, || cx.focus_handle());
            handles.iter().enumerate().map(|(i, h)| h.clone().tab_stop(i == selected)).collect::<Vec<_>>()
        });
        h_flex()
            .id(self.id)
            .role(Role::TabList)
            .relative()
            .flex_shrink_0()
            .h(px(height))
            .p(px(inset))
            .rounded(px(outer))
            .bg(track_bg)
            .border_1()
            .border_color(track_edge)
            .when(disabled, |el| el.opacity(0.5))
            .children((count > 0).then(|| {
                div().absolute().top(px(inset)).h(px(height - 2. * (edge + inset))).rounded(px(inner))
                    .bg(pill_bg)
                    .border_1()
                    .border_color(pill_edge)
                    .shadow(pill_shadow)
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
                    .w(widths[index]).h_full().justify_center().gap(px(5.)).rounded(px(inner))
                    .text_size(px(text))
                    .when(is_selected, |el| el.font_weight(FontWeight::MEDIUM).text_color(ink))
                    .when(!is_selected, |el| el.text_color(muted))
                    .when(!disabled, |el| {
                        el.track_focus(&focus[index])
                            .when(!is_selected, |el| el.hover(move |s| s.text_color(ink)))
                            .active(move |s| s.bg(press))
                            .focus_visible(move |s| s.shadow(focus_halo(ring)))
                            .on_click(move |_, window, cx| {
                                window.focus(&clicked_focus, cx);
                                on_click(&index, window, cx);
                            })
                            .on_key_down(move |event, window, cx| {
                                let Some(next) = tab_key(&event.keystroke.key, index, count, false) else { return };
                                window.focus(&key_focus[next], cx);
                                on_key(&next, window, cx);
                                cx.stop_propagation();
                            })
                    })
                    .child(label)
            }))
    }
}

/// Download everywhere: readouts, curves, bars.
pub fn down_color() -> Hsla {
    gpui_kit::rgb(0x2563eb).into()
}

/// Upload everywhere.
pub fn up_color() -> Hsla {
    gpui_kit::rgb(0x4f46e5).into()
}

/// The outlet and starting the core.
pub fn sky_color() -> Hsla {
    gpui_kit::rgb(0x0284c7).into()
}

/// The lit top of the accent's gradients, and an on switch.
pub fn sky_top() -> Hsla {
    gpui_kit::rgb(0x0ea5e9).into()
}

/// The accent under the pointer or pressed.
pub fn sky_pressed() -> Hsla {
    gpui_kit::rgb(0x0369a1).into()
}

/// Connection counts.
pub fn teal_color() -> Hsla {
    gpui_kit::rgb(0x0d9488).into()
}

/// The core's own resources.
pub fn amber_color() -> Hsla {
    gpui_kit::rgb(0xd97706).into()
}

/// The local proxy.
pub fn inbound_color() -> Hsla {
    gpui_kit::rgb(0x059669).into()
}

/// The window under the cards, sidebar included: one flat surface, so the sidebar is not a separate
/// panel.
pub fn window_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::rgb(0x121418).into() } else { gpui_kit::rgb(0xeff1f5).into() }
}

/// The current sidebar entry: a step darker than the window, in the same hue.
pub fn sidebar_selection(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.09) } else { gpui_kit::rgb(0xdfe4ec).into() }
}

/// The grey of a recessed slot, a field or a tile inside a white card.
pub fn node_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.045) } else { gpui_kit::rgb(0xf4f6f9).into() }
}

/// A one-pixel rule between rows.
pub fn hairline(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.07) } else { Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.055) }
}

/// The crisp 1px outer edge of a card on the window surface.
pub fn card_border(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.075) } else { gpui_kit::rgb(0xe2e7ef).into() }
}

/// The soft ambient shadow of a card.
pub fn card_shadow(theme: &Theme) -> Vec<BoxShadow> {
    if theme.is_dark() {
        vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.22)).blur_radius(px(4.))]
    } else {
        vec![BoxShadow::new(px(0.), px(1.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.03)).blur_radius(px(3.))]
    }
}

/// The outer edge of a raised push button or picker trigger.
pub fn control_border(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.13) } else { gpui_kit::rgb(0xd5dce6).into() }
}

/// The outer edge of a raised control under the pointer.
pub fn control_border_hover(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.20) } else { gpui_kit::rgb(0xc3ccd9).into() }
}

/// The subtle edge of a recessed input or readout slot.
pub fn recessed_border(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.085) } else { gpui_kit::rgb(0xe2e7ee).into() }
}

/// Top-lit gradient surface for raised push buttons and picker triggers.
pub fn raised_background(theme: &Theme) -> Background {
    if theme.is_dark() {
        linear_gradient(180., linear_color_stop(gpui_kit::rgb(0x252932), 0.), linear_color_stop(gpui_kit::rgb(0x20242c), 1.))
    } else {
        linear_gradient(180., linear_color_stop(gpui_kit::white(), 0.), linear_color_stop(gpui_kit::rgb(0xf9fafb), 1.))
    }
}

/// Hover fill for raised controls.
pub fn raised_hover(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::rgb(0x2a2f3a).into() } else { gpui_kit::rgb(0xf4f6f9).into() }
}

/// Subtle 1px drop shadow under raised controls.
pub fn raised_shadow(theme: &Theme) -> Vec<BoxShadow> {
    if theme.is_dark() {
        vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.22)).blur_radius(px(2.))]
    } else {
        vec![BoxShadow::new(px(0.), px(1.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.04)).blur_radius(px(2.))]
    }
}

/// The shadow of a floating surface (menus, lists, toasts): a one-pixel ring and a soft drop.
pub fn popover_shadow(theme: &Theme) -> Vec<BoxShadow> {
    fading_popover_shadow(hairline(theme), 1.)
}

/// [`popover_shadow`] at `strength` of its full ink, with the ring taken as a color, for a surface
/// fading in where no theme is at hand.
pub fn fading_popover_shadow(ring: Hsla, strength: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), ring.opacity(strength)).spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(12.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.14 * strength)).blur_radius(px(32.)),
    ]
}

/// The keyboard focus mark of a control the app draws itself, as the components draw theirs: a
/// band of `ring` at half strength 3px wide around the control, outside its layout.
pub fn focus_halo(ring: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), ring.opacity(0.5)).spread_radius(px(3.))]
}

/// A drawn clickable element in the Tab order. Focused from the keyboard, it shows the focus
/// halo, or as a row the pointer fill with a ring inside its edge; Enter and Space click it.
pub trait Pressable: InteractiveElement {
    fn pressable(self, theme: &Theme) -> Self {
        let ring = theme.ring;
        self.tab_index(0).focus_visible(move |s| s.shadow(focus_halo(ring)))
    }

    /// For a row inside a clipped list, where an outer halo would be cut off.
    fn pressable_row(self, theme: &Theme) -> Self {
        let (ring, fill) = (theme.ring, menu_row_hover(theme));
        self.tab_index(0).focus_visible(move |s| s.bg(fill).shadow(vec![BoxShadow::new(px(0.), px(0.), ring).spread_radius(px(1.)).inset()]))
    }
}

impl<E: InteractiveElement> Pressable for E {}

/// The focus handles of a tab list, kept by its view. Only the picked tab is a Tab stop; the
/// arrows move among the tabs (see [`tab_key`]).
#[derive(Default)]
pub struct TabFocus(RefCell<Vec<FocusHandle>>);

impl TabFocus {
    /// One handle for each of `count` tabs, `selected` the Tab stop.
    pub fn handles(&self, count: usize, selected: usize, cx: &App) -> Rc<[FocusHandle]> {
        let mut handles = self.0.borrow_mut();
        handles.resize_with(count, || cx.focus_handle());
        handles.iter().enumerate().map(|(i, h)| h.clone().tab_stop(i == selected)).collect()
    }
}

/// The tab a key moves to from `index` of `count`: the arrows along the list, wrapping, and
/// Home and End. A vertical list reads Up and Down, a horizontal one Left and Right.
pub fn tab_key(key: &str, index: usize, count: usize, vertical: bool) -> Option<usize> {
    let (back, forth) = if vertical { ("up", "down") } else { ("left", "right") };
    match key {
        _ if count == 0 => None,
        k if k == back => Some((index + count - 1) % count),
        k if k == forth => Some((index + 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

/// The rounding and padding of a floating surface.
pub const POPOVER_RADIUS: f32 = CARD_RADIUS;

/// The fill of a floating list's row under the pointer or picked.
pub fn menu_row_hover(theme: &Theme) -> Hsla {
    node_background(theme)
}

/// The fill of a small control under the pointer, drawn or quiet button.
pub fn control_hover(theme: &Theme) -> Hsla {
    theme.foreground.opacity(0.065)
}

/// The fill of a small control pressed.
pub fn control_press(theme: &Theme) -> Hsla {
    theme.foreground.opacity(0.11)
}

/// The fill of every other table row: half of the row under the pointer.
pub fn row_stripe(theme: &Theme) -> Hsla {
    node_background(theme).opacity(0.5)
}

/// The fill of a picked table row.
pub fn row_selection(theme: &Theme) -> Hsla {
    theme.primary.opacity(if theme.is_dark() { 0.22 } else { 0.1 })
}

/// A toolbar capsule that opens a menu: an icon, the current value and a chevron, raised like
/// other triggers. Open, its edge takes the focus ring.
pub fn menu_trigger(id: &'static str, name: &'static str, icon: impl Into<Icon>, label: impl Into<SharedString>, open: bool, cx: &App) -> gpui_kit::Stateful<Div> {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    let hover_bg = raised_hover(theme);
    let hover_border = control_border_hover(theme);
    h_flex()
        .id(id)
        .role(Role::ComboBox)
        .aria_label(name)
        .flex_shrink_0()
        .h(px(29.))
        .pl_2p5()
        .pr_2()
        .gap_1p5()
        .rounded_full()
        .border_1()
        .border_color(if open { theme.ring } else { control_border(theme) })
        .bg(raised_background(theme))
        .shadow(raised_shadow(theme))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .pressable(theme)
        .cursor_pointer()
        .when(!open, |el| el.hover(move |s| s.bg(hover_bg).border_color(hover_border)))
        .child(div().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(13.))))
        .child(label.into())
        .child(div().text_color(theme.muted_foreground).child(Icon::new(AppIcon::CaretDown).size(px(11.))))
}

/// The rounding of a card.
pub const CARD_RADIUS: f32 = 13.;
/// The rounding of a tile inside a card, and of a row in a list or a floating list.
pub const TILE_RADIUS: f32 = 9.;
/// The rounding of a push button, field, picker or sidebar row.
pub const CONTROL_RADIUS: f32 = 8.;
/// The rounding of a word on a fill, and of the focus halo around a text trigger.
pub const CHIP_RADIUS: f32 = 6.;

/// Good, fair and bad, everywhere a state is told by color: switches, delays, quotas.
pub fn good_color() -> Hsla {
    gpui_kit::rgb(0x10b981).into()
}

pub fn fair_color() -> Hsla {
    gpui_kit::rgb(0xf59e0b).into()
}

pub fn bad_color() -> Hsla {
    gpui_kit::rgb(0xe5484d).into()
}

/// The color a graded state is told by.
pub fn grade_color(grade: core_state::Grade) -> Hsla {
    match grade {
        core_state::Grade::Good => good_color(),
        core_state::Grade::Fair => fair_color(),
        core_state::Grade::Bad => bad_color(),
    }
}

/// A node that has not been tested.
pub fn untested_color(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.25) } else { gpui_kit::rgb(0xcbd5e1).into() }
}

/// The color of a URL test delay's grade.
pub fn delay_color(delay: u32) -> Hsla {
    grade_color(core_state::Grade::of_delay(delay))
}

/// The fill behind an icon in its color: badges, card headers, avatars.
pub fn icon_fill(color: Hsla) -> Hsla {
    color.opacity(0.11)
}

/// The fill behind a word in a card, its ink from [`tint_ink`]: tags, status capsules, chips.
pub fn word_fill(color: Hsla) -> Hsla {
    color.opacity(0.12)
}

/// [`word_fill`] under the pointer, or while what it opens is open.
pub fn word_fill_hover(color: Hsla) -> Hsla {
    color.opacity(0.18)
}

/// The faint fill of a block or row that reports a problem.
pub fn alert_fill(color: Hsla) -> Hsla {
    color.opacity(0.06)
}

/// `tone` set on a light tint of itself, for a fill behind text of that tone.
pub fn tint(tone: Hsla, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone.opacity(0.18) } else { gpui_kit::white().blend(tone.opacity(0.12)) }
}

/// Text in `tone` on its [`tint`]: darker than the tone, to read on the light fill.
pub fn tint_ink(tone: Hsla, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone.blend(gpui_kit::white().opacity(0.12)) } else { tone.blend(gpui_kit::black().opacity(0.28)) }
}

/// A grey rounded square inside a card, holding one fact or control.
pub fn tile(theme: &Theme) -> Div {
    div().rounded(px(TILE_RADIUS)).bg(node_background(theme))
}

/// What went wrong, on a faint red tile: a red label, the error's summary unless the label says
/// the same, then its detail.
pub fn failure(label: impl Into<SharedString>, error: &app_state::Error, theme: &Theme) -> Div {
    let danger = theme.danger;
    let label = label.into();
    let summary = error.summary().filter(|summary| *summary != label.as_ref());
    v_flex()
        .p_3()
        .gap_1()
        .rounded(px(TILE_RADIUS))
        .bg(alert_fill(danger))
        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(danger).child(label))
        .children(summary.map(|summary| div().text_xs().text_color(theme.foreground).whitespace_normal().child(summary)))
        .children(error.detail().map(|detail| {
            div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.foreground.opacity(0.8)).whitespace_normal().child(detail.to_owned())
        }))
}

/// A white panel on the grey page, framed by a subtle hairline border and ambient shadow.
pub fn card(theme: &Theme) -> Div {
    v_flex()
        .p_4()
        .gap_3()
        .rounded(px(CARD_RADIUS))
        .bg(theme.background)
        .border_1()
        .border_color(card_border(theme))
        .shadow(card_shadow(theme))
}

/// A list's body while it has no rows: `text` in the middle, and below it a 清除筛选 button
/// running `on_clear`, when given.
pub fn empty_list(
    text: impl Into<SharedString>,
    on_clear: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    cx: &App,
) -> Div {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text.into())
        .children(on_clear.map(|on_clear| quiet_button("clear-filters", cx).label("清除筛选").on_click(on_clear)))
}

/// The title row and paddings around a dialog's body.
pub const DIALOG_CHROME: f32 = 56.;
/// The room a clipping box keeps around what can be focused: a focused field's ring and the
/// focus halo lie 3px outside their element. A dialog clips its body, a fold or a truncated line
/// its content.
pub const FOCUS_RING_ROOM: f32 = 3.;

/// [`FOCUS_RING_ROOM`] inside a clipping box, its margin keeping what it holds in place. A size
/// set on the box counts the room.
pub trait RingRoom: Styled + Sized {
    fn ring_room(self) -> Self {
        self.m(px(-FOCUS_RING_ROOM)).p(px(FOCUS_RING_ROOM))
    }
}

impl<E: Styled> RingRoom for E {}

/// An alert: a title, a line or two and its buttons.
pub const ALERT_HEIGHT: f32 = 120.;

/// The top margin that centers a dialog `height` tall, as macOS centers its alerts;
/// gpui-component puts every dialog a tenth of the window down.
pub fn centered_top(window: &Window, height: f32) -> Pixels {
    ((window.viewport_size().height - px(height)) / 2.).max(px(16.))
}

/// Records the height of the element it is laid over (absolutely), without taking part in its
/// layout or its input; a change redraws once more.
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

type SwitchCallback = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// A desktop switch with an inset track and a shadowed circular thumb.
#[derive(IntoElement)]
pub struct TactileSwitch {
    id: ElementId,
    checked: bool,
    disabled: bool,
    small: bool,
    tab_stop: bool,
    accessibility_label: Option<SharedString>,
    on_click: Option<SwitchCallback>,
}

impl TactileSwitch {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            checked: false,
            disabled: false,
            small: false,
            tab_stop: true,
            accessibility_label: None,
            on_click: None,
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[cfg(windows)]
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    #[cfg(windows)]
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for TactileSwitch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme;
        let (dark, ring, spring_move) = {
            let theme = cx.theme();
            (theme.is_dark(), theme.ring, theme.motion_tokens().spring_move)
        };
        let checked = self.checked;
        let disabled = self.disabled;
        let on_click = self.on_click;
        let focus_handle = window
            .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let is_focused = focus_handle.is_focused(window);

        let (track_w, track_h, thumb_size) = if self.small {
            (px(28.), px(16.), px(12.))
        } else {
            (px(36.), px(20.), px(16.))
        };
        let inset = px(2.);
        let thumb_x = spring(
            (self.id.clone(), "thumb"),
            if checked { track_w - thumb_size - inset * 2. } else { px(0.) },
            spring_move,
            window,
            cx,
        );

        let unchecked_bg: Hsla = if dark { gpui_kit::rgb(0x383e4a).into() } else { gpui_kit::rgb(0xcbd5e1).into() };
        let unchecked_hover: Hsla = if dark { gpui_kit::rgb(0x434a58).into() } else { gpui_kit::rgb(0xbcc7d6).into() };
        let checked_bg = sky_top();
        let checked_hover: Hsla = sky_color();
        let disabled_checked_bg: Hsla = if dark { checked_bg.opacity(0.45) } else { gpui_kit::rgb(0x7dd3fc).into() };
        let disabled_unchecked_bg = unchecked_bg.opacity(0.55);

        let mut track_shadow = if checked {
            vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.08)).blur_radius(px(1.5)).inset()]
        } else {
            vec![BoxShadow::new(px(0.), px(1.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.10)).blur_radius(px(1.5)).inset()]
        };
        if is_focused {
            track_shadow.extend(focus_halo(ring));
        }
        let thumb_shadow = vec![
            BoxShadow::new(px(0.), px(1.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(if disabled { 0.14 } else { 0.22 })).blur_radius(px(2.5)),
            BoxShadow::new(px(0.), px(0.), Hsla::from(gpui_kit::rgb(0x0f172a)).opacity(0.08)).spread_radius(px(0.5)),
        ];

        div()
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .child(
                BaseSwitch::new(self.id.clone())
                    .checked(checked)
                    .disabled(disabled)
                    .tab_stop(self.tab_stop)
                    .track_focus(&focus_handle)
                    .when_some(self.accessibility_label, |el, label| el.accessibility_label(label))
                    .when_some(on_click, |el, on_click| {
                        el.on_change(move |next, _, window, cx| on_click(&next, window, cx))
                    })
                    .when(!disabled, |el| el.cursor_pointer())
                    .child(
                        SwitchTrack::new((self.id, "track"))
                            .checked(checked)
                            .disabled(disabled)
                            .w(track_w)
                            .h(track_h)
                            .flex_shrink_0()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .p(inset)
                            .shadow(track_shadow)
                            .when(!checked && !disabled, |el| el.bg(unchecked_bg).hover(move |s| s.bg(unchecked_hover)))
                            .when(checked && !disabled, |el| el.bg(checked_bg).hover(move |s| s.bg(checked_hover)))
                            .styles(|styles| {
                                styles
                                    .checked(|s| s.bg(checked_bg))
                                    .disabled(|s| s.bg(if checked { disabled_checked_bg } else { disabled_unchecked_bg }))
                            })
                            .child(
                                SwitchThumb::new(checked)
                                    .disabled(disabled)
                                    .rounded_full()
                                    .size(thumb_size)
                                    .left(thumb_x)
                                    .bg(gpui_kit::white())
                                    .shadow(thumb_shadow),
                            ),
                    ),
            )
    }
}

/// A settings card whose top and bottom padding balance its header and last `setting_row`.
pub fn setting_card(theme: &Theme) -> Div {
    card(theme).px_4().pt_3p5().pb_1p5().gap_0()
}

/// A card header with a soft tinted icon badge, title, and optional trailing status or action.
pub fn section_header(
    icon: impl Into<Icon>,
    color: Hsla,
    title: impl Into<SharedString>,
    trailing: Option<gpui_kit::AnyElement>,
) -> Div {
    h_flex()
        .gap_2p5()
        .pb_3()
        .child(badge(icon, color, 26.))
        .child(div().flex_1().min_w_0().text_size(px(14.5)).font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .children(trailing)
}

/// An icon on a soft tinted rounded square without an outer border.
pub fn badge(icon: impl Into<Icon>, color: Hsla, size: f32) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px((size * 0.25).round().max(6.)))
        .bg(icon_fill(color))
        .text_color(color)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px((size * 0.54).round())))
}

/// A white glyph on a solid rounded square of its color, lit from above: reserved for hero anchors.
pub fn tile_icon(icon: impl Into<Icon>, color: Hsla, size: f32) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px((size * 0.25).round()))
        .bg(linear_gradient(180., linear_color_stop(color.blend(gpui_kit::white().opacity(0.16)), 0.), linear_color_stop(color, 1.)))
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), gpui_kit::white().opacity(0.28)).inset(),
            BoxShadow::new(px(0.), px(2.), color.opacity(0.22)).blur_radius(px(6.)),
        ])
        .text_color(gpui_kit::white())
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px((size * 0.48).round())))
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

/// A quiet count beside a card's title.
pub fn count_badge(count: usize, theme: &Theme) -> Div {
    div()
        .h(px(18.))
        .min_w(px(18.))
        .px(px(6.))
        .rounded_full()
        .bg(theme.foreground.opacity(0.055))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular())
        .text_color(theme.muted_foreground)
        .child(count.to_string())
}

/// A plain colored dot.
pub fn dot(color: Hsla) -> Div {
    div().flex_shrink_0().size(px(8.)).rounded_full().bg(color)
}

/// A switch in the page header, its state told by color and a crisp raised edge: on a tint of
/// `tone`, or a raised button-like surface while off (`None`).
pub fn pill(label: impl Into<SharedString>, tone: Option<Hsla>, theme: &Theme) -> Div {
    let (fill, border, dot, ink, weight, shadow): (Background, Hsla, Hsla, Hsla, FontWeight, Vec<BoxShadow>) = match tone {
        Some(tone) => (
            tint(tone, theme).into(),
            tone.opacity(if theme.is_dark() { 0.34 } else { 0.28 }),
            tone,
            tint_ink(tone, theme),
            FontWeight::SEMIBOLD,
            vec![BoxShadow::new(px(0.), px(1.), tone.opacity(0.08)).blur_radius(px(2.))],
        ),
        None if theme.is_dark() => (
            raised_background(theme),
            control_border(theme),
            theme.muted_foreground.opacity(0.65),
            theme.foreground.opacity(0.88),
            FontWeight::MEDIUM,
            raised_shadow(theme),
        ),
        None => (
            raised_background(theme),
            control_border(theme),
            gpui_kit::rgb(0x94a3b8).into(),
            gpui_kit::rgb(0x334155).into(),
            FontWeight::MEDIUM,
            raised_shadow(theme),
        ),
    };
    h_flex()
        .flex_shrink_0()
        .gap(px(7.))
        .pl(px(10.))
        .pr_3()
        .h(px(29.))
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(border)
        .shadow(shadow)
        .text_size(px(12.5))
        .font_weight(weight)
        .text_color(ink)
        .child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(dot))
        .child(label.into())
}

/// A word on a tint of its color (`良好`, `较差`).
pub fn tag(text: impl Into<SharedString>, color: Hsla, theme: &Theme) -> Div {
    div()
        .px_1p5()
        .py_0p5()
        .rounded(px(CHIP_RADIUS))
        .bg(word_fill(color))
        .text_color(tint_ink(color, theme))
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
pub fn big_button(icon: impl Into<Icon>, label: impl Into<SharedString>, enabled: bool, theme: &Theme) -> Div {
    let accent = sky_color();
    let base = h_flex()
        .min_w(px(108.))
        .h(px(32.))
        .px_4()
        .gap_1p5()
        .justify_center()
        .rounded(px(CONTROL_RADIUS))
        .text_sm()
        .font_weight(FontWeight::MEDIUM);
    // Disabled, it lies flat as a disabled primary button does: a pale fill and grey ink.
    if enabled {
        base.border_1()
            .border_color(sky_pressed())
            .bg(linear_gradient(180., linear_color_stop(sky_top(), 0.), linear_color_stop(accent, 1.)))
            .text_color(gpui_kit::white())
            .shadow(vec![
                BoxShadow::new(px(0.), px(1.), gpui_kit::white().opacity(0.22)).inset(),
                BoxShadow::new(px(0.), px(1.), accent.opacity(0.24)).blur_radius(px(3.)),
            ])
            .cursor_pointer()
            .hover(move |s| s.bg(sky_pressed()))
    } else {
        base.bg(accent.opacity(0.15)).text_color(theme.muted_foreground.opacity(0.5))
    }
    .child(Icon::new(icon).size(px(14.)))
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
        .bg(icon_fill(color))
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

    #[test]
    fn tab_keys_move_along_the_list_and_wrap() {
        assert_eq!(tab_key("right", 0, 3, false), Some(1));
        assert_eq!(tab_key("right", 2, 3, false), Some(0));
        assert_eq!(tab_key("left", 0, 3, false), Some(2));
        assert_eq!(tab_key("down", 1, 3, true), Some(2));
        assert_eq!(tab_key("up", 0, 3, true), Some(2));
        assert_eq!(tab_key("down", 1, 3, false), None);
        assert_eq!(tab_key("home", 2, 3, true), Some(0));
        assert_eq!(tab_key("end", 0, 3, false), Some(2));
        assert_eq!(tab_key("right", 0, 0, false), None);
    }
}

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use app_state::core as core_state;
use app_state::format;
use gpui_kit::base::motion::spring;
use gpui_kit::base::{ObservedElement, Switch as BaseSwitch, SwitchThumb, SwitchTrack};
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::dialog::{AlertDialog, Cancel, Confirm, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariant, ButtonVariants};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    ObjectFit, StyledImage, Corners,
    Action, AnimationExt, AnyElement, AnyView, App, AvailableSpace, Background, Bounds, BoxShadow, ClickEvent, ClipboardItem, Div, Element, ElementId, Entity, FocusHandle, FontFeatures, FontWeight, Global, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement,
    IntoElement, LayoutId, ParentElement, Pixels, Point, RenderOnce, Role, ScrollHandle, ShapedLine, SharedString, SpringAnimation, Stateful,
    StatefulInteractiveElement, Style, Styled, StyledText, TextAlign, TextRun, TextStyle, Window, canvas, div, img, hsla, linear_color_stop, linear_gradient, point, px, size,
};

use super::look::{LOOK, Surface};
use super::motion::ui_spring;
use super::press::PressButton;
use crate::assets::{AppIcon, FLAG_SPACE, Flag, flag_image, space_flags, split_flag};

const FLUENT: bool = cfg!(windows);

pub const CARD_RADIUS: f32 = LOOK.card_radius;
pub const POPOVER_RADIUS: f32 = LOOK.popover_radius;
pub const TILE_RADIUS: f32 = LOOK.tile_radius;
pub const PLATE_RADIUS: f32 = LOOK.plate_radius;
pub const CONTROL_RADIUS: f32 = LOOK.control_radius;
pub const CHIP_RADIUS: f32 = LOOK.chip_radius;
pub const CONTROL_HEIGHT: f32 = LOOK.control_height;

fn pick(theme: &Theme, windows: (u32, u32), mac: (u32, u32)) -> Hsla {
    let (light, dark) = if FLUENT { windows } else { mac };
    gpui_kit::rgb(if theme.is_dark() { dark } else { light }).into()
}

pub fn shade(theme: &Theme, strength: f32) -> Hsla {
    let ink: Hsla = if FLUENT || theme.is_dark() { gpui_kit::black() } else { gpui_kit::rgb(0x1a2540).into() };
    ink.opacity(strength)
}

pub fn card_shadow(theme: &Theme) -> Vec<BoxShadow> {
    let shadow = |y: f32, strength: f32| BoxShadow::new(px(0.), px(y), shade(theme, strength));
    match (FLUENT, theme.is_dark()) {
        (true, true) => vec![shadow(0., 0.35).spread_radius(px(0.5))],
        (true, false) => vec![shadow(1., 0.035).blur_radius(px(2.))],
        (false, true) => vec![
            shadow(0., 0.45).spread_radius(px(0.5)),
            shadow(2., 0.28).blur_radius(px(8.)),
            BoxShadow::new(px(0.), px(1.), gpui_kit::white().opacity(0.075)).inset(),
        ],
        (false, false) => vec![
            shadow(0., 0.04).spread_radius(px(0.5)),
            shadow(1., 0.07).blur_radius(px(2.)),
            shadow(4., 0.05).blur_radius(px(12.)),
        ],
    }
}

pub fn marker_color() -> Hsla {
    gpui_kit::rgb(0xff6a1f).into()
}

pub const FRAMED_BOARD: bool = FLUENT;

pub fn board(theme: &Theme) -> Div {
    let board = v_flex().flex_1().min_h_0();
    if !FRAMED_BOARD {
        return board;
    }
    let dark = theme.is_dark();
    board.rounded(px(PLATE_RADIUS)).bg(board_seam(theme)).shadow(vec![
        BoxShadow::new(px(0.), px(0.), shade(theme, if dark { 0.5 } else { 0.12 })).spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(1.), shade(theme, if dark { 0.3 } else { 0.08 })).blur_radius(px(3.)).spread_radius(px(1.)),
    ])
}

pub fn board_seam(theme: &Theme) -> Hsla {
    gpui_kit::rgb(match (FRAMED_BOARD, theme.is_dark()) { (true, true) => 0x0e0f10, (true, false) => 0xd6d8db, (false, true) => 0x15161a, (false, false) => 0xc3c8d2 }).into()
}

pub fn tile_corners([top, right, bottom, left]: [bool; 4]) -> Corners<Pixels> {
    let round = |outer: bool| px(if outer || !FRAMED_BOARD { PLATE_RADIUS } else { 0. });
    Corners { top_left: round(top && left), top_right: round(top && right), bottom_right: round(bottom && right), bottom_left: round(bottom && left) }
}

type Shades = (u32, u32);

fn board_plate(theme: &Theme, windows: [Shades; 2], mac: [Shades; 2]) -> gpui_kit::Background {
    let [light, dark] = if FRAMED_BOARD { windows } else { mac };
    let (top, bottom) = if theme.is_dark() { dark } else { light };
    linear_gradient(180., linear_color_stop(gpui_kit::rgb(top), 0.), linear_color_stop(gpui_kit::rgb(bottom), 1.))
}

pub fn number_plate(theme: &Theme) -> gpui_kit::Background {
    board_plate(theme, [(0xf1f2f3, 0xe7e8ea), (0x222427, 0x1c1e20)], [(0xf0f2f6, 0xe6e9ef), (0x1f2126, 0x191b1f)])
}

pub fn flap_plate(theme: &Theme) -> [gpui_kit::Background; 2] {
    let upper = board_plate(theme, [(0xfdfdfd, 0xf3f4f5), (0x303236, 0x292b2e)], [(0xfdfdfe, 0xf5f6f9), (0x33363d, 0x2d3036)]);
    let lower = board_plate(theme, [(0xf9f9fa, 0xf1f2f3), (0x2c2e32, 0x26282b)], [(0xf6f7fa, 0xedeff4), (0x2b2e34, 0x26282e)]);
    [upper, lower]
}

pub fn tile_plate(theme: &Theme) -> gpui_kit::Background {
    board_plate(theme, [(0xfdfdfd, 0xf3f4f5), (0x303236, 0x292b2e)], [(0xfcfcfe, 0xf3f5f8), (0x31343b, 0x2a2d33)])
}

pub fn plate_hover(theme: &Theme) -> Hsla {
    control_hover(theme).opacity(0.6)
}

pub fn plate_cover(theme: &Theme) -> gpui_kit::Background {
    let (light, dark) = if FRAMED_BOARD { (0xf1f1f2, 0x2f3135) } else { (0xecedf1, 0x303339) };
    let solid: Hsla = gpui_kit::rgb(if theme.is_dark() { dark } else { light }).into();
    linear_gradient(90., linear_color_stop(solid.opacity(0.), 0.), linear_color_stop(solid, 0.45))
}

pub fn plate_light(theme: &Theme) -> Vec<BoxShadow> {
    let dark = theme.is_dark();
    let light = BoxShadow::new(px(0.), px(if FRAMED_BOARD { 1. } else { 0.5 }), gpui_kit::white().opacity(if dark { 0.06 } else { 0.95 })).inset();
    if FRAMED_BOARD { vec![light] } else { plate_edge(theme).into_iter().chain([light]).collect() }
}

pub fn plate_edge(theme: &Theme) -> Vec<BoxShadow> {
    if FRAMED_BOARD {
        return Vec::new();
    }
    let dark = theme.is_dark();
    vec![
        BoxShadow::new(px(0.), px(0.), shade(theme, if dark { 0.55 } else { 0.13 })).spread_radius(px(0.5)),
        BoxShadow::new(px(0.), px(1.), shade(theme, if dark { 0.35 } else { 0.10 })).blur_radius(px(2.)),
    ]
}

pub fn glide(id: impl Into<ElementId>, target: Hsla, window: &mut Window, cx: &mut App) -> Hsla {
    let (id, to) = (id.into(), gpui_kit::Rgba::from(target));
    let motion = gpui_kit::base::Spring::new(std::time::Duration::from_millis(300));
    let mut channel = |name: &'static str, value: f32| spring((id.clone(), name), value, motion, window, cx).clamp(0., 1.);
    gpui_kit::Rgba { r: channel("r", to.r), g: channel("g", to.g), b: channel("b", to.b), a: channel("a", to.a) }.into()
}

pub type ObservedDiv = ObservedElement<Stateful<Div>>;

fn press_wash(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.07) } else { gpui_kit::black().opacity(0.06) }
}

pub fn quiet_button(id: impl Into<ElementId>, cx: &App) -> PressButton {
    let (id, theme) = (id.into(), gpui_kit::component::ActiveTheme::theme(cx));
    let button = Button::new(id.clone())
        .small()
        .rounded(px(CONTROL_RADIUS))
        .custom(ButtonCustomVariant::new(cx)
            .foreground(theme.muted_foreground)
            .hover(control_hover(theme))
            .active(control_press(theme)));
    PressButton::new(id, button, control_hover(theme), press_wash(theme))
}

pub fn title_bar_ink(ink: Hsla, window: &Window) -> Hsla {
    if window.is_window_active() { ink } else { ink.opacity(0.4) }
}

pub fn windows_title_bar(window: &Window, cx: &App) -> impl IntoElement {
    use gpui_kit::WindowControlArea;
    use gpui_kit::component::ActiveTheme;
    let theme = cx.theme();
    let maximized = window.is_maximized();
    let ink = title_bar_ink(theme.foreground, window);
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
        .child(
            div()
                .w(px(160.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .pl(px(44.))
                .text_size(px(12.))
                .text_color(ink)
                .child("MonoBox")
                .window_control_area(WindowControlArea::Drag),
        )
        .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
        .children(controls.into_iter().map(|(id, label, icon, area)| {
            let close = area == WindowControlArea::Close;
            h_flex()
                .id(id)
                .test_support()
                .role(Role::Button)
                .aria_label(label)
                .w(px(46.))
                .h_full()
                .flex_shrink_0()
                .justify_center()
                .text_color(ink)
                .hover(|s| s.bg(if close { theme.button_danger } else { theme.secondary_hover })
                    .text_color(if close { theme.button_danger_foreground } else { theme.foreground }))
                .active(|s| s.bg(if close { theme.button_danger_active } else { theme.secondary_active }))
                .window_control_area(area)
                .child(Icon::new(icon).size(px(16.)))
        }))
}

pub struct Fill {
    pub rest: Hsla,
    pub hover: Hsla,
    pub press: Hsla,
}

fn control_button(id: ElementId) -> Button {
    Button::new(id).small().h(px(CONTROL_HEIGHT)).px_3().rounded(px(CONTROL_RADIUS))
}

// ButtonCustomVariant renders its rest color at 20% alpha, so the rest fill goes on the instance style.
fn filled_button(id: ElementId, fill: Fill, ink: Hsla, cx: &App) -> Button {
    control_button(id)
        .custom(ButtonCustomVariant::new(cx).foreground(ink).hover(fill.hover).active(fill.press))
        .bg(fill.rest)
}

pub fn action_button(id: impl Into<ElementId>, cx: &App) -> PressButton {
    let (id, theme) = (id.into(), gpui_kit::component::ActiveTheme::theme(cx));
    let raised = &LOOK.raised;
    if FLUENT {
        return PressButton::new(id.clone(), control_button(id).shadow(raised.shadow(theme)), raised.hover.of(theme), press_wash(theme));
    }
    let clear = gpui_kit::transparent_black();
    PressButton::new(id.clone(), control_button(id).border_color(clear), raised.press.of(theme), clear).filled()
}

pub fn compact_button(id: impl Into<ElementId>, cx: &App) -> PressButton {
    action_button(id, cx).xsmall().h(px(LOOK.compact_height)).px_2()
}

pub fn button_fill(fluent: Fill, theme: &Theme) -> Fill {
    if FLUENT {
        return fluent;
    }
    let Surface { rest, hover, press, .. } = &LOOK.raised;
    Fill { rest: rest.of(theme), hover: hover.of(theme), press: press.of(theme) }
}

pub fn web_dashboard_button(id: &'static str, theme: &Theme, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> ObservedDiv {
    let wash = theme.foreground;
    let Fill { rest, hover, press } = button_fill(Fill { rest: control_hover(theme), hover: wash.opacity(0.11), press: wash.opacity(0.17) }, theme);
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label("Web 面板")
        .flex_shrink_0()
        .h(px(CONTROL_HEIGHT))
        .pl(px(10.))
        .pr(px(12.))
        .gap(px(6.))
        .rounded(px(CONTROL_RADIUS))
        .bg(rest)
        .text_size(px(13.))
        .font_weight(LOOK.trigger_weight)
        .text_color(if FLUENT { secondary_ink(theme) } else { theme.foreground })
        .pressable(theme)
        .cursor(LOOK.control_cursor)
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .on_click(on_click)
        .child(Icon::new(AppIcon::WebDashboard).size(px(16.)))
        .child("Web 面板")
}

#[derive(Default)]
struct Copied {
    key: Option<SharedString>,
    serial: u64,
}

impl Global for Copied {}

const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1200);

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

pub fn copy_icon(key: &str, cx: &App) -> Icon {
    if cx.try_global::<Copied>().and_then(|copied| copied.key.as_deref()) == Some(key) {
        let theme = gpui_kit::component::ActiveTheme::theme(cx);
        Icon::new(AppIcon::Check).text_color(tint_ink(good_color(), theme))
    } else {
        Icon::new(AppIcon::Copy)
    }
}

pub fn copy_button(key: impl Into<SharedString>, text: impl Into<SharedString>, cx: &App) -> PressButton {
    let (key, text) = (key.into(), text.into());
    quiet_button(key.clone(), cx).xsmall().icon(copy_icon(&key, cx)).on_click(move |_, _, cx| {
        cx.stop_propagation();
        copy(key.clone(), text.to_string(), cx);
    })
}

pub fn copy_action_button(key: &'static str, text: impl Into<SharedString>, cx: &App) -> PressButton {
    let text = text.into();
    action_button(key, cx).w(px(CONTROL_HEIGHT)).px_0().icon(copy_icon(key, cx)).on_click(move |_, _, cx| copy(key, text.to_string(), cx))
}

pub trait RaisedButton {
    fn disabled_raised(self, disabled: bool) -> Self;
}

impl RaisedButton for PressButton {
    fn disabled_raised(self, disabled: bool) -> Self {
        use gpui_kit::component::Disableable;
        let button = self.disabled(disabled);
        if disabled { button.shadow(Vec::new()) } else { button }
    }
}

pub fn primary_button(id: impl Into<ElementId>) -> PressButton {
    let id = id.into();
    PressButton::new(id.clone(), control_button(id).primary(), accent_hover(), gpui_kit::black().opacity(0.16)).filled()
}

pub fn danger_button(id: impl Into<ElementId>, cx: &App) -> PressButton {
    let (id, theme) = (id.into(), gpui_kit::component::ActiveTheme::theme(cx));
    let red = bad_color();
    let (button, hover, wash) = if FLUENT && theme.is_dark() {
        (control_button(id.clone()).danger().outline(), theme.danger_hover.opacity(0.2), red.opacity(0.18))
    } else {
        let (rest, hover, press) = if theme.is_dark() { (0.18, 0.25, 0.32) } else { (0.09, 0.15, 0.21) };
        let hover = red.opacity(hover);
        (filled_button(id.clone(), Fill { rest: red.opacity(rest), hover, press: red.opacity(press) }, tint_ink(red, theme), cx), hover, red.opacity(0.09))
    };
    PressButton::new(id, button.px_2p5(), hover, wash).filled()
}

// gpui-component applies Input::h() only to multiline inputs.
pub fn text_input(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    let mut input = Input::new(state)
        .small()
        .px_2p5()
        .rounded(px(CONTROL_RADIUS))
        .bg(theme.background)
        .border_color(LOOK.input_edge.of(theme))
        .when_some(LOOK.input_text, |el, size| el.text_size(px(size)))
        .when(LOOK.input_well, |el| el.shadow(vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(if theme.is_dark() { 0.18 } else { 0.045 })).blur_radius(px(2.)).inset()]));
    input.style().size.height = Some(px(CONTROL_HEIGHT).into());
    input
}

pub fn toolbar_search(state: &Entity<InputState>, cx: &App) -> Input {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    text_input(state, cx)
        .when(LOOK.round_search, |el| el.rounded_full())
        .cleanable(true)
        .prefix(Icon::new(AppIcon::Search).size(px(13.5)).text_color(theme.muted_foreground))
}

type SegmentHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    labels: Vec<SharedString>,
    selected: usize,
    on_select: SegmentHandler,
    disabled: bool,
    unavailable: Option<usize>,
    theme: Option<Rc<Theme>>,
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
            disabled: false,
            unavailable: None,
            theme: None,
        }
    }

    pub fn unavailable(mut self, index: Option<usize>) -> Self {
        self.unavailable = index;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[cfg(windows)]
    pub fn theme(mut self, theme: Rc<Theme>) -> Self {
        self.theme = Some(theme);
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme;
        let (edge, track_bg, track_edge, pill_bg, pill_edge, pill_shadow, ink, muted, ring, press) = {
            let theme = self.theme.as_deref().unwrap_or_else(|| cx.theme());
            (
                if theme.is_dark() { 1. } else { 0. },
                if theme.is_dark() { node_background(theme) } else { shade(theme, if FLUENT { 0.055 } else { 0.065 }) },
                recessed_border(theme),
                segment_pill(theme),
                gpui_kit::transparent_black(),
                segment_shadow(theme),
                theme.foreground,
                theme.muted_foreground,
                theme.ring,
                control_press(theme),
            )
        };
        let font = window.text_style().font();
        let mut selected_font = font.clone();
        selected_font.weight = FontWeight::SEMIBOLD;
        let (height, inset, text, padding, outer) = (CONTROL_HEIGHT, 2., 12., 24., CONTROL_RADIUS);
        let inner = outer - edge - inset;
        let widths = self.labels.iter().map(|label| {
            let label_w = window.text_system().shape_line(label.clone(), px(text), &[TextRun {
                len: label.len(), font: selected_font.clone(), color: ink,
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
        let (disabled, unavailable) = (self.disabled, self.unavailable);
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
            .border(px(edge))
            .border_color(track_edge)
            .when(disabled, |el| el.opacity(0.5))
            .children((count > 0).then(|| {
                div().absolute().top(px(inset)).h(px(height - 2. * (edge + inset))).rounded(px(inner))
                    .bg(pill_bg)
                    .border(px(edge))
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
                    .test_support()
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(is_selected)
                    .w(widths[index]).h_full().justify_center().gap(px(5.)).rounded(px(inner))
                    .text_size(px(text))
                    .when(is_selected, |el| el.font_weight(FontWeight::SEMIBOLD).text_color(ink))
                    .when(!is_selected, |el| el.text_color(muted))
                    .when(unavailable == Some(index), |el| el.opacity(0.5))
                    .when(!disabled && unavailable != Some(index), |el| {
                        el.track_focus(&focus[index])
                            .when(!is_selected, |el| el.hover(move |s| s.text_color(ink)))
                            .active(move |s| s.bg(press))
                            .focus_visible(move |s| s.shadow(focus_ring(ring)))
                            .on_click(move |_, window, cx| {
                                window.focus(&clicked_focus, cx);
                                on_click(&index, window, cx);
                            })
                            .on_key_down(move |event, window, cx| {
                                let Some(next) = tab_key(&event.keystroke.key, index, count, false).filter(|next| unavailable != Some(*next)) else { return };
                                window.focus(&key_focus[next], cx);
                                on_key(&next, window, cx);
                                cx.stop_propagation();
                            })
                    })
                    .child(label)
            }))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TabStyle {
    Soft,
    Text,
}

#[derive(IntoElement)]
pub struct TabStrip {
    id: ElementId,
    labels: Vec<SharedString>,
    selected: usize,
    on_select: SegmentHandler,
    style: TabStyle,
    scroll: Option<ScrollHandle>,
    bleed: f32,
    marked: Vec<bool>,
}

impl TabStrip {
    pub fn new(
        id: impl Into<ElementId>,
        labels: impl IntoIterator<Item = impl Into<SharedString>>,
        selected: usize,
        style: TabStyle,
        on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self { id: id.into(), labels: labels.into_iter().map(Into::into).collect(), selected, on_select: Rc::new(on_select), style, scroll: None, bleed: 0., marked: Vec::new() }
    }

    pub fn scroll(mut self, scroll: &ScrollHandle) -> Self {
        self.scroll = Some(scroll.clone());
        self
    }

    pub fn bleed(mut self, bleed: f32) -> Self {
        self.bleed = bleed;
        self
    }

    pub fn marked(mut self, marked: impl IntoIterator<Item = bool>) -> Self {
        self.marked = marked.into_iter().collect();
        self
    }
}

fn hidden_sides(offset: Pixels, max: Pixels) -> (bool, bool) {
    let slack = px(0.5);
    (offset < -slack, offset > slack - max)
}

pub fn scroll_edges(scroll: &ScrollHandle, width: f32, background: Hsla) -> impl IntoElement {
    let scroll = scroll.clone();
    let clear = background.opacity(0.);
    canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let (left, right) = hidden_sides(scroll.offset().x, scroll.max_offset().x);
        let mut fade = |shown: bool, x: Pixels, from: Hsla, to: Hsla| {
            if shown {
                let area = gpui_kit::Bounds::new(gpui_kit::point(x, bounds.top()), gpui_kit::size(px(width), bounds.size.height));
                window.paint_quad(gpui_kit::fill(area, linear_gradient(90., linear_color_stop(from, 0.), linear_color_stop(to, 1.))));
            }
        };
        fade(left, bounds.left(), background, clear);
        fade(right, bounds.right() - px(width), clear, background);
    })
    .absolute()
    .inset_0()
}

pub fn center_tab(scroll: &ScrollHandle, index: usize) {
    if let Some(item) = scroll.bounds_for_item(index) {
        let view = scroll.bounds();
        scroll.set_offset(gpui_kit::point(view.size.width / 2. - (item.center().x - view.left()), scroll.offset().y));
    }
}

pub const TEXT_TAB_PAD: f32 = 5.;

impl RenderOnce for TabStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme;
        let (ink, muted, secondary, ring, hover, press) = {
            let theme = cx.theme();
            (
                theme.foreground,
                theme.muted_foreground,
                secondary_ink(theme),
                theme.ring,
                layer(node_background(theme), control_hover(theme)),
                layer(node_background(theme), control_press(theme)),
            )
        };
        let count = self.labels.len();
        let selected = self.selected.min(count.saturating_sub(1));
        let focus_state = window.use_keyed_state(self.id.clone(), cx, |_, cx| (0..count).map(|_| cx.focus_handle()).collect::<Vec<_>>());
        let focus = focus_state.update(cx, |handles, cx| {
            handles.resize_with(count, || cx.focus_handle());
            handles.iter().enumerate().map(|(i, h)| h.clone().tab_stop(i == selected)).collect::<Vec<_>>()
        });
        let style = self.style;
        let pad = if style == TabStyle::Text { TEXT_TAB_PAD } else { 0. };
        h_flex()
            .id(self.id)
            .role(Role::TabList)
            .flex_shrink_0()
            .gap(px(if style == TabStyle::Text { 18. - 2. * TEXT_TAB_PAD } else { 4. }))
            .when_some(self.scroll, |el, scroll| el.min_w_0().px(px((self.bleed - pad).max(0.))).overflow_x_scroll().track_scroll(&scroll))
            .children(self.labels.into_iter().enumerate().map(|(index, label)| {
                let on_click = self.on_select.clone();
                let on_key = self.on_select.clone();
                let clicked_focus = focus[index].clone();
                let key_focus = focus.clone();
                let current = index == selected;
                let text = h_flex()
                    .gap(px(5.))
                    .child(flag_text(&label))
                    .when(self.marked.get(index).copied().unwrap_or(false), |el| el.child(div().flex_shrink_0().size(px(5.)).rounded_full().bg(bad_color())));
                let tab = match style {
                    TabStyle::Soft => h_flex()
                        .id(index)
                        .h(px(26.))
                        .px(px(9.))
                        .rounded(px(CHIP_RADIUS))
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .map(|el| {
                            if current {
                                el.text_color(accent_ink(cx.theme())).font_weight(FontWeight::SEMIBOLD)
                            } else {
                                el.text_color(muted).font_weight(FontWeight::MEDIUM).hover(move |s| s.bg(hover)).active(move |s| s.bg(press))
                            }
                        })
                        .relative()
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(CHIP_RADIUS))
                                .bg(accent_color().opacity(0.12))
                                .with_spring("tab-fill", SpringAnimation::new(ui_spring()).to(if current { 1_f32 } else { 0. }), |el, v| el.opacity(v.clamp(0., 1.))),
                        )
                        .child(text),
                    TabStyle::Text => v_flex()
                        .id(index)
                        .items_center()
                        .gap(px(4.))
                        .pt(px(6.))
                        .px(px(TEXT_TAB_PAD))
                        .rounded(px(CHIP_RADIUS))
                        .text_size(px(13.))
                        .whitespace_nowrap()
                        .map(|el| {
                            if current {
                                el.font_weight(FontWeight::SEMIBOLD).text_color(ink)
                            } else {
                                el.font_weight(FontWeight::MEDIUM).text_color(muted).hover(move |s| s.text_color(secondary))
                            }
                        })
                        .child(text)
                        .child(
                            div().h(px(2.)).rounded_full().bg(accent_color()).with_spring(
                                "tab-line",
                                SpringAnimation::new(ui_spring()).to(if current { 1_f32 } else { 0. }),
                                |el, v| el.w(px(18. * v.max(0.))).opacity(v.clamp(0., 1.)),
                            ),
                        ),
                };
                tab.test_support()
                    .role(Role::Tab)
                    .aria_label(label)
                    .aria_selected(current)
                    .flex_shrink_0()
                    .cursor(LOOK.control_cursor)
                    .track_focus(&focus[index])
                    .focus_visible(move |s| s.shadow(focus_ring(ring)))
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
            }))
    }
}

pub fn down_color() -> Hsla {
    accent_color()
}

pub fn up_color(theme: &Theme) -> Hsla {
    gpui_kit::rgb(if theme.is_dark() { 0x2fb9ca } else { 0x0c8090 }).into()
}

pub fn accent_color() -> Hsla {
    gpui_kit::rgb(0x206fed).into()
}

pub fn accent_ink(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::rgb(0x5594ff).into() } else { accent_color() }
}

pub fn selection_wash(theme: &Theme) -> Hsla {
    accent_ink(theme).opacity(if theme.is_dark() { 0.20 } else { 0.12 })
}

pub fn accent_hover() -> Hsla {
    gpui_kit::rgb(0x1b64d8).into()
}

pub fn accent_pressed() -> Hsla {
    gpui_kit::rgb(0x1757bf).into()
}

pub fn window_background(theme: &Theme) -> Hsla {
    pick(theme, (0xf5f5f6, 0x1b1c1e), (0xf3f5f9, 0x1a1b20))
}

pub fn sidebar_background(theme: &Theme) -> Hsla {
    pick(theme, (0xeeeff0, 0x161719), (0xeef0f4, 0x141519))
}

pub fn node_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.055) } else { pick(theme, (0xf1f2f3, 0), (0xeff1f5, 0)) }
}

pub fn inset_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.05) } else { pick(theme, (0xf4f5f6, 0), (0xf4f5f8, 0)) }
}

pub fn quiet_ink(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.62) } else { gpui_kit::rgb(0x55585e).into() }
}

const FLAG_GAP: f32 = 0.4;

pub fn flagged_width(text: &str, side: f32, size: f32, weight: FontWeight, window: &Window) -> f32 {
    match split_flag(text) {
        Some((_, rest)) => side * (1. + FLAG_GAP) + text_width(&space_flags(rest).0, size, weight, window),
        None => text_width(&space_flags(text).0, size, weight, window),
    }
}

pub fn flagged(text: &str, side: f32) -> Div {
    match split_flag(text) {
        Some((flag, rest)) => h_flex()
            .min_w_0()
            .gap(px(side * FLAG_GAP))
            .child(img(flag_image(flag, side)).size(px(side)).flex_shrink_0())
            .child(div().min_w_0().child(middle_text(rest.to_owned()))),
        None => div().min_w_0().child(middle_text(text.to_owned())),
    }
}

fn inline_flag(flag: Flag, space_end: Point<Pixels>, side: Pixels, line_height: Pixels, window: &mut Window, cx: &mut App) -> AnyElement {
    squeezed_flag(flag, space_end + point(-side, (line_height - side) / 2.), side, 1., window, cx)
}

pub fn squeezed_flag(flag: Flag, origin: Point<Pixels>, side: Pixels, squeeze: f32, window: &mut Window, cx: &mut App) -> AnyElement {
    let height = side * squeeze;
    let mut image = img(flag_image(flag, side.into())).object_fit(ObjectFit::Fill).w(side).h(height).into_any_element();
    image.prepaint_as_root(origin, size(AvailableSpace::Definite(side), AvailableSpace::Definite(height)), window, cx);
    image
}

pub fn flag_text(text: &str) -> Div {
    let (spaced, flags) = space_flags(text);
    let text = StyledText::new(spaced);
    let layout = text.layout().clone();
    div().relative().min_w_0().child(text).when(!flags.is_empty(), |el| {
        el.child(
            canvas(
                move |_, window, cx| {
                    let side = window.text_style().font_size.to_pixels(window.rem_size());
                    let shown = layout.text();
                    let mut images = Vec::new();
                    for (end, flag) in flags {
                        if !shown.get(..end).is_some_and(|text| text.ends_with(FLAG_SPACE)) {
                            break;
                        }
                        // At a soft wrap GPUI places an index at the end of the upper line, so only the end of the space is on the flag's line.
                        let Some(position) = layout.position_for_index(end) else { break };
                        images.push(inline_flag(flag, position, side, layout.line_height(), window, cx));
                    }
                    images
                },
                |_, images, window, cx| images.into_iter().for_each(|mut image| image.paint(window, cx)),
            )
            .absolute()
            .inset_0(),
        )
    })
}

pub fn divider(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.13) } else { gpui_kit::black().opacity(if FLUENT { 0.07 } else { 0.14 }) }
}

pub fn hairline(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.07) } else { shade(theme, if FLUENT { 0.06 } else { 0.075 }) }
}

pub fn secondary_ink(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.80) } else { pick(theme, (0x3c3f44, 0), (0x3d424e, 0)) }
}

pub fn icon_ink(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.70) } else { pick(theme, (0x4b4e54, 0), (0x5a606d, 0)) }
}

pub fn dashed_border(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.11) } else { Hsla::from(gpui_kit::rgb(0xdcdee1)).opacity(0.65) }
}

pub fn frame_border(theme: &Theme) -> Hsla {
    if theme.is_dark() { recessed_border(theme) } else { hairline(theme) }
}

pub fn recessed_border(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.07) } else { gpui_kit::rgb(0xe4e5e8).into() }
}

pub fn primary_background() -> Background {
    accent_color().into()
}

fn segment_pill(theme: &Theme) -> Background {
    if theme.is_dark() { gpui_kit::rgb(0x4b4e53).into() } else { gpui_kit::white().into() }
}

fn segment_shadow(theme: &Theme) -> Vec<BoxShadow> {
    if theme.is_dark() {
        vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.22)).blur_radius(px(2.))]
    } else {
        let black = gpui_kit::black();
        vec![
            BoxShadow::new(px(0.), px(0.), black.opacity(0.04)).spread_radius(px(0.5)),
            BoxShadow::new(px(0.), px(1.), black.opacity(0.08)).blur_radius(px(2.)),
        ]
    }
}

pub fn popover_shadow(theme: &Theme) -> Vec<BoxShadow> {
    fading_popover_shadow(hairline(theme), 1.)
}

pub fn fading_popover_shadow(ring: Hsla, strength: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), ring.opacity(strength)).spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(12.), gpui_kit::black().opacity(0.14 * strength)).blur_radius(px(32.)),
    ]
}

pub fn focus_ring(ring: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), ring).spread_radius(px(2.)).inset()]
}

pub fn focus_ink(on_accent: bool, ring: Hsla) -> Hsla {
    if on_accent { gpui_kit::white() } else { ring }
}

pub trait Pressable: InteractiveElement {
    fn pressable(self, theme: &Theme) -> Self {
        let ring = theme.ring;
        self.tab_index(0).focus_visible(move |s| s.shadow(focus_ring(ring)))
    }

    fn pressable_row(self, theme: &Theme) -> Self {
        let (ring, fill) = (theme.ring, menu_row_hover(theme));
        self.tab_index(0).focus_visible(move |s| s.bg(fill).shadow(focus_ring(ring)))
    }
}

impl<E: InteractiveElement> Pressable for E {}

#[derive(Default)]
pub struct TabFocus(RefCell<Vec<FocusHandle>>);

impl TabFocus {
    pub fn handles(&self, count: usize, selected: usize, cx: &App) -> Rc<[FocusHandle]> {
        let mut handles = self.0.borrow_mut();
        handles.resize_with(count, || cx.focus_handle());
        handles.iter().enumerate().map(|(i, h)| h.clone().tab_stop(i == selected)).collect()
    }
}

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

pub fn keep_in_view(offset: f32, view: f32, start: f32, end: f32) -> f32 {
    if start < -offset {
        -start
    } else if end > view - offset {
        view - end
    } else {
        offset
    }
}

const TOOLTIP_WIDTH: f32 = 480.;

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let text = text.clone();
        Tooltip::element(move |_, _| div().max_w(px(TOOLTIP_WIDTH)).whitespace_normal().child(flag_text(&text))).build(window, cx)
    }
}

pub fn text_width(text: &str, size: f32, weight: FontWeight, window: &Window) -> f32 {
    let mut font = window.text_style().font();
    font.weight = weight;
    let run = TextRun { len: text.len(), font, color: gpui_kit::black(), background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_line(SharedString::from(text.to_owned()), px(size), &[run], None).width.into()
}

fn elide(text: &str, cut: &Range<usize>) -> String {
    format!("{}…{}", &text[..cut.start], &text[cut.end..])
}

fn middle_cut(text: &str, fits: impl Fn(&str) -> bool) -> Option<Range<usize>> {
    if fits(text) {
        return None;
    }
    let bounds: Vec<usize> = text.char_indices().map(|(index, _)| index).chain([text.len()]).collect();
    let count = bounds.len() - 1;
    let keep = |kept: usize| bounds[kept.div_ceil(2)]..bounds[count - kept / 2];
    let (mut fitting, mut cut) = (0, count);
    while cut - fitting > 1 {
        let middle = (fitting + cut) / 2;
        if fits(&elide(text, &keep(middle))) { fitting = middle } else { cut = middle }
    }
    Some(keep(fitting))
}

fn end_after_cut(end: usize, cut: &Range<usize>) -> Option<usize> {
    if end <= cut.start {
        Some(end)
    } else {
        (end > cut.end).then(|| end - cut.end + cut.start + '…'.len_utf8())
    }
}

// GPUI's own middle ellipsis sums glyph advances, which leaves out the spacing macOS adds between CJK and Latin text, and the tail is clipped.
pub struct MiddleText {
    text: SharedString,
}

pub fn middle_text(text: impl Into<SharedString>) -> MiddleText {
    MiddleText { text: text.into() }
}

pub struct FittedLine {
    pub line: ShapedLine,
    flags: Vec<(usize, Flag)>,
}

pub fn fit_middle(text: &str, style: &TextStyle, width: Pixels, window: &Window) -> FittedLine {
    let (text, flags) = space_flags(text);
    let shape = |text: &str| shape_with(text, style, window);
    match middle_cut(&text, |text| shape(text).width <= width) {
        Some(cut) => FittedLine { line: shape(&elide(&text, &cut)), flags: flags.into_iter().filter_map(|(end, flag)| Some((end_after_cut(end, &cut)?, flag))).collect() },
        None => FittedLine { line: shape(&text), flags },
    }
}

impl FittedLine {
    pub fn flag_spots(&self, side: Pixels) -> impl Iterator<Item = (Pixels, Flag)> {
        self.flags.iter().map(move |&(end, flag)| (self.line.x_for_index(end) - side, flag))
    }
}

pub fn shape_with(text: &str, style: &TextStyle, window: &Window) -> ShapedLine {
    let size = style.font_size.to_pixels(window.rem_size());
    window.text_system().shape_line(SharedString::from(text.to_owned()), size, &[style.to_run(text.len())], None)
}

impl Element for MiddleText {
    type RequestLayoutState = TextStyle;
    type PrepaintState = (ShapedLine, Vec<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, TextStyle) {
        let style = window.text_style();
        let width = shape_with(&space_flags(&self.text).0, &style, window).width.ceil();
        let height = window.pixel_snap(style.line_height_in_pixels(window.rem_size()));
        let layout = window.request_measured_layout(Style::default(), move |known, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(room) => width.min(room),
                AvailableSpace::MinContent => Pixels::ZERO,
                AvailableSpace::MaxContent => width,
            });
            size(width, height)
        });
        (layout, style)
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, style: &mut TextStyle, window: &mut Window, cx: &mut App) -> (ShapedLine, Vec<AnyElement>) {
        let fitted = fit_middle(&self.text, style, bounds.size.width, window);
        let side = style.font_size.to_pixels(window.rem_size());
        let images = fitted.flag_spots(side).map(|(x, flag)| inline_flag(flag, bounds.origin + point(x + side, px(0.)), side, bounds.size.height, window, cx)).collect();
        (fitted.line, images)
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut TextStyle, (line, images): &mut (ShapedLine, Vec<AnyElement>), window: &mut Window, cx: &mut App) {
        let _ = line.paint(bounds.origin, bounds.size.height, TextAlign::Left, None, window, cx);
        images.iter_mut().for_each(|image| image.paint(window, cx));
    }
}

pub const NOTICE_INSET: f32 = 12.;

pub fn menu_row_hover(theme: &Theme) -> Hsla {
    if theme.is_dark() { node_background(theme) } else { control_hover(theme) }
}

pub fn control_hover(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.065) } else { shade(theme, 0.055) }
}

pub fn control_press(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.11) } else { shade(theme, 0.09) }
}

pub fn row_stripe(theme: &Theme) -> Hsla {
    node_background(theme).opacity(0.5)
}

pub fn row_selection(theme: &Theme) -> Hsla {
    if LOOK.list.edge_bars { theme.primary.opacity(if theme.is_dark() { 0.22 } else { 0.1 }) } else { selection_wash(theme) }
}

pub fn edge_bar(ink: Hsla) -> Option<Div> {
    LOOK.list.edge_bars.then(|| div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(ink))
}

pub fn table_row(row: ObservedDiv, ix: usize, height: f32, padding: f32, selected: bool, theme: &Theme) -> ObservedDiv {
    row.relative()
        .w_full()
        .h(px(height))
        .px(px(padding - LOOK.list.inset))
        .rounded(px(LOOK.list.radius))
        .cursor(LOOK.control_cursor)
        .when(ix % 2 == 1, |el| el.bg(row_stripe(theme)))
        .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
}

pub fn inset_row(row: impl IntoElement) -> Div {
    div().w_full().px(px(LOOK.list.inset)).child(row)
}

pub fn dropdown(id: impl Into<ElementId>, name: impl Into<SharedString>, surface: &Surface, open: bool, theme: &Theme) -> ObservedDiv {
    let (hover, press, hover_edge) = (surface.hover.of(theme), surface.press.of(theme), surface.edge_hover.of(theme));
    h_flex()
        .id(id)
        .test_support()
        .role(Role::ComboBox)
        .aria_label(name)
        .h(px(CONTROL_HEIGHT))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(if open && LOOK.open_ring { theme.ring } else { surface.edge.of(theme) })
        .bg(if open && !LOOK.open_ring { press } else { surface.rest.of(theme) })
        .shadow(surface.shadow(theme))
        .font_weight(LOOK.trigger_weight)
        .pressable(theme)
        .cursor(LOOK.control_cursor)
        .when(!open, |el| el.hover(move |s| s.bg(hover).border_color(hover_edge)))
        .when(!FLUENT, |el| el.active(move |s| s.bg(press)))
}

pub fn menu_trigger(id: impl Into<ElementId>, name: &'static str, icon: impl Into<Icon>, label: impl Into<SharedString>, open: bool, cx: &App) -> ObservedDiv {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    dropdown(id, name, &LOOK.raised, open, theme)
        .flex_shrink_0()
        .pl_2p5()
        .pr_2()
        .gap_1p5()
        .text_size(px(LOOK.toolbar_trigger_text))
        .child(div().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(13.))))
        .child(label.into())
        .child(dropdown_caret(AppIcon::CaretDown, 11., theme))
}

pub fn dropdown_caret(fluent: AppIcon, fluent_size: f32, theme: &Theme) -> Icon {
    if FLUENT { Icon::new(fluent).size(px(fluent_size)).text_color(theme.muted_foreground) } else { Icon::new(AppIcon::CaretUpDown).size(px(11.)) }
}

pub fn filter_chip(id: &'static str, name: SharedString, icon: Option<AppIcon>, text: impl Into<SharedString>, theme: &Theme) -> ObservedDiv {
    let tone = theme.primary;
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(name)
        .h(px(CONTROL_HEIGHT))
        .pl_2p5()
        .pr_1p5()
        .gap_1p5()
        .rounded(px(CONTROL_RADIUS))
        .bg(word_fill(tone))
        .text_color(tint_ink(tone, theme))
        .text_size(px(12.))
        .pressable(theme)
        .cursor(LOOK.control_cursor)
        .hover(move |s| s.bg(word_fill_hover(tone)))
        .children(icon.map(|icon| Icon::new(icon).size(px(13.))))
        .child(div().min_w_0().truncate().child(text.into()))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Close).size(px(12.))))
}

pub fn good_color() -> Hsla {
    gpui_kit::rgb(0x10b981).into()
}

pub fn fair_color() -> Hsla {
    gpui_kit::rgb(0xf59e0b).into()
}

pub fn bad_color() -> Hsla {
    gpui_kit::rgb(0xe5484d).into()
}

pub fn bad_badge() -> Hsla {
    gpui_kit::rgb(0xd43c43).into()
}

pub fn fair_ink(theme: &Theme) -> Hsla {
    if theme.is_dark() { fair_color() } else { gpui_kit::rgb(0xb45309).into() }
}

pub fn bad_ink(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::rgb(0xff8588).into() } else { gpui_kit::rgb(0xbf222a).into() }
}

pub fn grade_color(grade: core_state::Grade) -> Hsla {
    match grade {
        core_state::Grade::Good => good_color(),
        core_state::Grade::Fair => fair_color(),
        core_state::Grade::Bad => bad_color(),
    }
}

pub fn untested_color(theme: &Theme) -> Hsla {
    if theme.is_dark() { theme.foreground.opacity(0.25) } else { gpui_kit::rgb(0xc9c6d1).into() }
}

pub fn delay_color(delay: u32) -> Hsla {
    grade_color(core_state::Grade::of_delay(delay))
}

pub fn grade_ink(grade: core_state::Grade, theme: &Theme) -> Hsla {
    match (grade, theme.is_dark()) {
        (core_state::Grade::Bad, _) => bad_ink(theme),
        (core_state::Grade::Good, true) => gpui_kit::rgb(0x34d399).into(),
        (core_state::Grade::Fair, true) => fair_color(),
        (core_state::Grade::Good, false) => gpui_kit::rgb(0x065f46).into(),
        (core_state::Grade::Fair, false) => gpui_kit::rgb(0x9c4609).into(),
    }
}

pub fn delay_ink(delay: u32, theme: &Theme) -> Hsla {
    grade_ink(core_state::Grade::of_delay(delay), theme)
}

pub fn word_fill(color: Hsla) -> Hsla {
    color.opacity(0.12)
}

pub fn word_fill_hover(color: Hsla) -> Hsla {
    color.opacity(0.18)
}

pub fn layer(base: Hsla, top: Hsla) -> Hsla {
    let (base, top) = (gpui_kit::Rgba::from(base), gpui_kit::Rgba::from(top));
    let a = top.a + base.a * (1. - top.a);
    if a <= 0. {
        return gpui_kit::transparent_black();
    }
    let mix = |t: f32, b: f32| (t * top.a + b * base.a * (1. - top.a)) / a;
    gpui_kit::Rgba { r: mix(top.r, base.r), g: mix(top.g, base.g), b: mix(top.b, base.b), a }.into()
}

pub fn blend(from: Hsla, to: Hsla, t: f32) -> Hsla {
    layer(from, to.opacity(t.clamp(0., 1.)))
}

pub fn luminance(c: gpui_kit::Rgba) -> f32 {
    let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
}

pub fn contrast(a: gpui_kit::Rgba, b: gpui_kit::Rgba) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn readable(color: gpui_kit::Rgba, backgrounds: &[gpui_kit::Rgba]) -> Hsla {
    let contrast = |c: gpui_kit::Rgba| backgrounds.iter().map(|&background| contrast(c, background)).fold(f32::INFINITY, f32::min);
    if contrast(color) >= 4.5 {
        return color.into();
    }
    let darken = backgrounds.first().is_some_and(|&background| luminance(background) > 0.5);
    let mix = |t: f32| {
        let to = if darken { 0. } else { 1. };
        gpui_kit::Rgba { r: color.r + (to - color.r) * t, g: color.g + (to - color.g) * t, b: color.b + (to - color.b) * t, a: 1. }
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..10 {
        let mid = (low + high) / 2.;
        if contrast(mix(mid)) >= 4.5 { high = mid } else { low = mid }
    }
    mix(high).into()
}

pub fn alert_fill(color: Hsla) -> Hsla {
    color.opacity(0.06)
}

pub fn tint(tone: Hsla, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone.opacity(0.18) } else { gpui_kit::white().blend(tone.opacity(0.12)) }
}

pub fn tint_ink(tone: Hsla, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone.blend(gpui_kit::white().opacity(0.45)) } else { tone.blend(gpui_kit::black().opacity(0.28)) }
}

pub fn tile(theme: &Theme) -> Div {
    div().rounded(px(TILE_RADIUS)).bg(node_background(theme))
}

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

pub fn card(theme: &Theme) -> Div {
    v_flex()
        .p_4()
        .gap_3()
        .rounded(px(CARD_RADIUS))
        .bg(theme.background)
        .when(theme.is_dark() && FLUENT, |el| el.border_1().border_color(gpui_kit::white().opacity(0.06)))
        .when(!theme.is_dark() && FLUENT, |el| el.border_1().border_color(gpui_kit::rgb(0xe5e5e7)))
        .shadow(card_shadow(theme))
}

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

pub fn floating_button(
    id: &'static str,
    label: impl Into<SharedString>,
    icon: impl Into<Icon>,
    shown: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label.into();
    let hover = menu_row_hover(theme);
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(30.))
        .px_3p5()
        .gap_1p5()
        .rounded_full()
        .bg(theme.popover)
        .shadow(popover_shadow(theme))
        .font_family(theme.font_family.clone())
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .when(shown, |el| el.block_mouse_except_scroll().pressable(theme).cursor(LOOK.control_cursor).hover(move |s| s.bg(hover)).on_click(on_click))
        .child(div().text_color(accent_ink(theme)).child(Icon::new(icon).size(px(13.))))
        .child(label)
        .with_spring(id, SpringAnimation::new(ui_spring()).to(if shown { 1.0_f32 } else { 0. }), |el, v| {
            let v = v.clamp(0., 1.);
            el.opacity(v).top(px(6. * (1. - v))).when(v <= 0.01, |el| el.invisible())
        })
}

pub const DIALOG_CHROME: f32 = 56.;
pub const FOCUS_RING_ROOM: f32 = 3.;

pub trait Recessed: Styled + Sized {
    fn recessed(self, theme: &Theme) -> Self {
        let well = self.bg(node_background(theme));
        if theme.is_dark() { well.border_1().border_color(recessed_border(theme)) } else { well }
    }
}

impl<E: Styled> Recessed for E {}

pub fn value_field(theme: &Theme) -> Div {
    let field = h_flex().rounded(px(CONTROL_RADIUS));
    if LOOK.value_well { field.recessed(theme) } else { field }
}

pub const ALERT_HEIGHT: f32 = 120.;

pub fn centered_top(window: &Window, height: f32) -> Pixels {
    ((window.viewport_size().height - px(height)) / 2.).max(px(16.))
}

pub fn alert_buttons(alert: AlertDialog, cancel: Option<&'static str>, ok: &'static str, variant: ButtonVariant) -> AlertDialog {
    if FLUENT {
        let alert = alert.ok_text(ok).ok_variant(variant);
        return match cancel {
            Some(cancel) => alert.confirm().cancel_text(cancel),
            None => alert,
        };
    }
    let cancel = cancel.map(|label| AlertButton { id: "cancel", label, variant: ButtonVariant::Secondary, action: || Box::new(Cancel) });
    let ok = AlertButton { id: "ok", label: ok, variant, action: || Box::new(Confirm { secondary: false }) };
    alert.footer(DialogFooter::new().children(cancel).child(ok))
}

#[derive(IntoElement)]
struct AlertButton {
    id: &'static str,
    label: &'static str,
    variant: ButtonVariant,
    action: fn() -> Box<dyn Action>,
}

impl RenderOnce for AlertButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, label, variant, action } = self;
        match variant {
            ButtonVariant::Primary => primary_button(id),
            ButtonVariant::Danger => {
                let pressed = gpui_kit::component::ActiveTheme::theme(cx).button_danger_active;
                PressButton::new(id.into(), control_button(id.into()).danger(), pressed, gpui_kit::black().opacity(0.16))
            }
            _ => action_button(id, cx),
        }
        .label(label)
        .on_click(move |_, window, cx| window.dispatch_action(action(), cx))
    }
}

pub fn measure(height: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let measured = f32::from(bounds.size.height);
            if (height.get() - measured).abs() > 0.5 {
                height.set(measured);
                // GPUI ignores refresh requests while drawing.
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

pub fn setting_row(label: &'static str, value: impl IntoElement, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(46.))
        .py(px(9.))
        .gap_4()
        .border_t_1()
        .border_color(hairline(theme))
        .child(div().flex_1().text_size(px(13.5)).child(label))
        .child(value)
}

type SwitchCallback = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct TactileSwitch {
    id: ElementId,
    checked: bool,
    disabled: bool,
    small: bool,
    large: bool,
    tab_stop: bool,
    accessibility_label: Option<SharedString>,
    on_click: Option<SwitchCallback>,
    theme: Option<Rc<Theme>>,
}

impl TactileSwitch {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            checked: false,
            disabled: false,
            small: false,
            large: false,
            tab_stop: true,
            accessibility_label: None,
            on_click: None,
            theme: None,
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

    pub fn large(mut self) -> Self {
        self.large = true;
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

    #[cfg(windows)]
    pub fn theme(mut self, theme: Rc<Theme>) -> Self {
        self.theme = Some(theme);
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
        let (dark, ring) = {
            let theme = self.theme.as_deref().unwrap_or_else(|| cx.theme());
            (theme.is_dark(), theme.ring)
        };
        let Self { id, checked, disabled, on_click, .. } = self;
        let focus = window.use_keyed_state((id.clone(), "focus"), cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let look = switch_look(self.small, self.large);
        let (track_w, track_h) = look.track;
        let (switch, depth) = super::press::feedback(BaseSwitch::new(id.clone()), id.clone(), !disabled && on_click.is_some(), window, cx);
        let motion = gpui_kit::base::Spring::new(std::time::Duration::from_millis(300)).with_damping(0.8);
        let at = spring((id.clone(), "glide"), if checked { 1_f32 } else { 0. }, motion, window, cx);
        let on = at.clamp(0., 1.);
        let mix = |a: f32, b: f32| a + (b - a) * on;
        let (rest_w, thumb_h) = (mix(look.off.0, look.on.0), mix(look.off.1, look.on.1) + look.lift * depth);
        let thumb_w = rest_w + look.widen * depth + look.lift * depth;
        let (first, last) = (look.inset.max((track_h - look.off.1) / 2.) + look.off.0 / 2., track_w - look.inset.max((track_h - look.on.1) / 2.) - look.on.0 / 2.);
        let center = first + (last - first) * at + look.widen * depth * (0.5 - on);
        let shade = |pair: (u32, u32)| -> Hsla { gpui_kit::rgb(if dark { pair.1 } else { pair.0 }).into() };
        let strength = if disabled { 0.45 } else { 1. };
        let rest = blend(shade(look.off_fill), accent_color(), on).opacity(strength);
        let hover = blend(shade(look.off_hover), accent_hover(), on).opacity(strength);
        let thumb = blend(shade(look.off_thumb), gpui_kit::white(), on).opacity(if disabled { 0.6 } else { 1. - 0.1 * depth * look.lift.min(1.) });
        let black = gpui_kit::black();
        let halo = if focus.is_focused(window) && window.last_input_was_keyboard() { focus_ring(focus_ink(checked, ring)) } else { Vec::new() };
        let thumb_shadow = if FLUENT {
            Vec::new()
        } else {
            vec![
                BoxShadow::new(px(0.), px(0.), black.opacity(0.04)).spread_radius(px(0.5)),
                BoxShadow::new(px(0.), px(1. + depth), black.opacity(if disabled { 0.05 } else { 0.10 + 0.08 * depth })).blur_radius(px(3. + 4. * depth)),
            ]
        };
        div().flex_shrink_0().capture_any_mouse_down(|_, window, _| window.prevent_default()).child(
            switch
                .checked(checked)
                .disabled(disabled)
                .tab_stop(self.tab_stop)
                .track_focus(&focus)
                .when_some(self.accessibility_label, |el, label| el.accessibility_label(label))
                .when_some(on_click, |el, on_click| el.on_change(move |next, _, window, cx| on_click(&next, window, cx)))
                .when(!disabled, |el| el.cursor(LOOK.control_cursor))
                .child(
                    SwitchTrack::new((id, "track"))
                        .checked(checked)
                        .disabled(disabled)
                        .relative()
                        .w(px(track_w))
                        .h(px(track_h))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rest)
                        .shadow(halo)
                        .when(!disabled, |el| el.hover(move |s| s.bg(hover)))
                        .styles(|styles| styles.checked(|s| s.bg(rest)).disabled(|s| s.bg(rest)))
                        .child(
                            SwitchThumb::new(checked)
                                .disabled(disabled)
                                .absolute()
                                .rounded_full()
                                .h(px(thumb_h))
                                .w(px(thumb_w))
                                .left(px(center - thumb_w / 2.))
                                .top(px((track_h - thumb_h) / 2.))
                                .bg(thumb)
                                .shadow(thumb_shadow),
                        ),
                ),
        )
    }
}

struct SwitchLook {
    track: (f32, f32),
    off: (f32, f32),
    on: (f32, f32),
    inset: f32,
    widen: f32,
    lift: f32,
    off_fill: (u32, u32),
    off_hover: (u32, u32),
    off_thumb: (u32, u32),
}

const MAC_SWITCH: SwitchLook = SwitchLook {
    track: (44., 20.), off: (26., 16.), on: (26., 16.), inset: 2., widen: 3., lift: 6.,
    off_fill: (0xe2e5eb, 0x4a4b4e), off_hover: (0xdadee5, 0x535457), off_thumb: (0xffffff, 0xf0f0f1),
};
const MAC_SWITCH_LARGE: SwitchLook = SwitchLook { track: (54., 24.), off: (32., 20.), on: (32., 20.), ..MAC_SWITCH };
const WINDOWS_SWITCH: SwitchLook = SwitchLook {
    track: (40., 20.), off: (12., 12.), on: (14., 14.), inset: 3., widen: 4., lift: 0.,
    off_fill: (0xe3e5e8, 0x3a3c40), off_hover: (0xd9dce0, 0x44474b), off_thumb: (0x6b7078, 0xa9adb3),
};
const WINDOWS_SWITCH_LARGE: SwitchLook = SwitchLook { track: (48., 24.), off: (14., 14.), on: (18., 18.), ..WINDOWS_SWITCH };
const WINDOWS_SWITCH_SMALL: SwitchLook = SwitchLook { track: (32., 16.), off: (9., 9.), on: (11., 11.), inset: 2.5, widen: 3., ..WINDOWS_SWITCH };

pub fn switch_track(large: bool) -> (f32, f32) {
    switch_look(false, large).track
}

fn switch_look(small: bool, large: bool) -> &'static SwitchLook {
    match (FLUENT, small, large) {
        (true, true, _) => &WINDOWS_SWITCH_SMALL,
        (true, _, true) => &WINDOWS_SWITCH_LARGE,
        (true, ..) => &WINDOWS_SWITCH,
        (false, _, true) => &MAC_SWITCH_LARGE,
        (false, ..) => &MAC_SWITCH,
    }
}

pub fn setting_card(theme: &Theme) -> Div {
    card(theme).px_5().pt_4().pb_2().gap_0()
}

pub fn section_header(
    title: impl Into<SharedString>,
    trailing: Option<gpui_kit::AnyElement>,
    theme: &Theme,
) -> Div {
    h_flex()
        .min_h(px(26.))
        .gap_2()
        .pb_3()
        .child(div().flex_1().min_w_0().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(title.into()))
        .children(trailing)
}

pub fn badge(icon: impl Into<Icon>, color: Hsla, size: f32, theme: &Theme) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px((size * 0.25).round().max(6.)))
        .bg(node_background(theme))
        .text_color(color)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px((size * 0.54).round())))
}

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

pub struct LatencyBar {
    pub delay: Option<f64>,
    pub color: Hsla,
}

pub fn latency_bars(slots: impl Iterator<Item = Option<LatencyBar>>) -> Div {
    let slots: Vec<_> = slots.collect();
    let peak = slots.iter().flatten().filter_map(|bar| bar.delay).fold(f64::MIN_POSITIVE, f64::max);
    h_flex().h(px(44.)).items_end().gap(px(2.)).children(slots.into_iter().map(move |slot| {
        div().flex_1().when_some(slot, |el, LatencyBar { delay, color }| {
            el.min_h(px(2.))
                .h(gpui_kit::relative(delay.map_or(1., |delay| (delay / peak) as f32)))
                .rounded_t(px(2.))
                .bg(color.opacity(if delay.is_some() { 0.85 } else { 0.3 }))
        })
    }))
}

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

pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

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

pub fn dot(color: Hsla) -> Div {
    div().flex_shrink_0().size(px(8.)).rounded_full().bg(color)
}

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

fn sampled(values: &[u64], len: usize) -> (Vec<(usize, u64)>, f32) {
    let values = &values[values.len().saturating_sub(len)..];
    let last = values.len().saturating_sub(1);
    (values.iter().enumerate().map(|(i, &value)| (last - i, value)).collect(), last as f32 / (len - 1) as f32)
}

pub fn traffic_chart(name: &'static str, values: &[u64], color: Hsla, theme: &Theme) -> impl IntoElement {
    let top = values.iter().copied().max().unwrap_or(0).max(1024);
    let (samples, span) = sampled(values, core_state::HISTORY);
    let chart = AreaChart::new(samples)
        .id(name)
        .appear(false)
        .x(|(ago, _)| SharedString::from(ago.to_string()))
        .x_axis(false)
        .grid(false)
        .y(|(_, value)| *value as f64)
        .stroke(color)
        .fill(linear_gradient(180., linear_color_stop(color.opacity(if theme.is_dark() { 0.45 } else { 0.32 }), 0.), linear_color_stop(color.opacity(0.03), 1.)))
        .name(name)
        .linear()
        .y_domain(0.0, top as f64)
        .y_padding(2., 0.)
        .tooltip_title(|(ago, _)| SharedString::from(if *ago == 0 { "现在".into() } else { format!("{ago} 秒前") }))
        .tooltip_value(|_, _, v| SharedString::from(format::rate(v.max(0.0) as u64)));
    h_flex()
        .size_full()
        .justify_end()
        .border_b_1()
        .border_color(hairline(theme))
        .when(span > 0., |el| el.child(div().h_full().w(gpui_kit::relative(span)).child(chart)))
}

pub fn big_button(icon: impl Into<Icon>, label: impl Into<SharedString>, enabled: bool, theme: &Theme) -> Div {
    let accent = accent_color();
    let base = h_flex()
        .min_w(px(108.))
        .h(px(32.))
        .px_4()
        .gap_1p5()
        .justify_center()
        .rounded(px(CONTROL_RADIUS))
        .text_sm()
        .font_weight(FontWeight::MEDIUM);
    if enabled {
        base.bg(primary_background())
            .text_color(gpui_kit::white())
            .cursor(LOOK.control_cursor)
            .hover(|s| s.bg(accent_hover()))
    } else {
        base.bg(accent.opacity(0.15)).text_color(theme.muted_foreground.opacity(0.5))
    }
    .child(Icon::new(icon).size(px(14.)))
    .child(label.into())
}

pub fn name_color(name: &str) -> Hsla {
    let hash = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    hsla((hash % 360) as f32 / 360., 0.42, 0.47, 1.)
}

pub const SELECTION_BAR: (f32, f32) = (3., 22.);
pub const CHOICE_RING: f32 = 1.5;

pub fn master_background(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.02) } else { gpui_kit::rgb(0xf9f9fa).into() }
}

pub fn master_row(row: ObservedDiv, picked: bool, height: f32, theme: &Theme) -> ObservedDiv {
    let (dark, black) = (theme.is_dark(), gpui_kit::black());
    if picked && !LOOK.list.edge_bars {
        row.relative().bg(selection_wash(theme))
    } else if picked {
        let lifted = if dark {
            Vec::new()
        } else {
            vec![
                BoxShadow::new(px(0.), px(1.), black.opacity(0.05)).blur_radius(px(2.)),
                BoxShadow::new(px(0.), px(0.), black.opacity(0.04)).spread_radius(px(0.5)),
            ]
        };
        row.relative().bg(if dark { gpui_kit::white().opacity(0.08) } else { gpui_kit::white() }).shadow(lifted).child(
            div()
                .absolute()
                .left(px(3.))
                .top(px((height - SELECTION_BAR.1) / 2.))
                .w(px(SELECTION_BAR.0))
                .h(px(SELECTION_BAR.1))
                .rounded_full()
                .bg(accent_ink(theme)),
        )
    } else {
        let (hover, press) = if dark { (control_hover(theme), control_press(theme)) } else { (black.opacity(0.04), black.opacity(0.075)) };
        row.relative().cursor(LOOK.control_cursor).hover(move |s| s.bg(hover)).active(move |s| s.bg(press))
    }
}

pub fn choice_tile<E: StatefulInteractiveElement + Styled + ParentElement + FluentBuilder>(tile: E, selected: bool, hoverable: bool, theme: &Theme) -> E {
    let (dark, accent, fill) = (theme.is_dark(), accent_color(), inset_background(theme));
    let (bg, ring, shadow): (Hsla, Hsla, Vec<BoxShadow>) = if dark {
        (accent.opacity(0.14), accent.opacity(0.65), Vec::new())
    } else {
        (gpui_kit::white(), accent, vec![BoxShadow::new(px(0.), px(2.), accent.opacity(0.12)).blur_radius(px(8.))])
    };
    let outside = px(-CHOICE_RING);
    let picked = div()
        .absolute()
        .top(outside)
        .right(outside)
        .bottom(outside)
        .left(outside)
        .rounded(px(TILE_RADIUS))
        .border(px(CHOICE_RING))
        .border_color(ring)
        .bg(bg)
        .shadow(shadow)
        .with_spring("choice", SpringAnimation::new(ui_spring()).to(if selected { 1_f32 } else { 0. }), |el, v| {
            let v = v.clamp(0., 1.);
            el.opacity(v).when(v <= 0.01, |el| el.invisible())
        });
    let (hover, press) = if dark {
        (layer(fill, control_hover(theme)), layer(fill, control_press(theme)))
    } else {
        (layer(fill, gpui_kit::black().opacity(0.035)), layer(fill, gpui_kit::black().opacity(0.07)))
    };
    tile.relative()
        .border(px(CHOICE_RING))
        .border_color(gpui_kit::transparent_black())
        .bg(fill)
        .child(picked)
        .when(hoverable, |el| el.hover(move |s| s.bg(hover)).active(move |s| s.bg(press)))
}

pub fn icon_well(icon: impl Into<Icon>, size: f32, theme: &Theme) -> Div {
    badge(icon, icon_ink(theme), size, theme).bg(inset_background(theme))
}

pub fn accent_well(icon: impl Into<Icon>, size: f32, theme: &Theme) -> Div {
    badge(icon, accent_ink(theme), size, theme).bg(accent_color().opacity(0.10))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_ellipsis_keeps_both_ends_within_the_measured_width() {
        let width = |text: &str| text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>();
        let name = "财务报表与附件汇总第02部分.xlsx";
        let middle_ellipsis = |text: &str, fits: &dyn Fn(&str) -> bool| middle_cut(text, fits).map_or(text.to_owned(), |cut| elide(text, &cut));
        assert_eq!(middle_ellipsis(name, &|_| true), name);
        for room in 2..width(name) {
            let shown = middle_ellipsis(name, &|text| width(text) <= room);
            let (head, tail) = shown.split_once('…').unwrap();
            assert!(width(&shown) <= room && width(&shown) + 2 >= room, "{room}: {shown}");
            assert!(name.starts_with(head) && name.ends_with(tail), "{shown}");
        }
        assert_eq!(middle_ellipsis(name, &|_| false), "…");
        assert_eq!(middle_ellipsis("", &|_| false), "…");
    }

    #[test]
    fn flags_outside_the_cut_stay_on_their_spaces() {
        let (text, flags) = space_flags("🇭🇰订阅/🇯🇵 日本 🇸🇬 新加坡 🇺🇸 美国🇩🇪");
        for room in 1..text.chars().count() {
            let cut = middle_cut(&text, |text| text.chars().count() <= room).unwrap();
            let shown = elide(&text, &cut);
            let ends: Vec<_> = flags.iter().filter_map(|&(end, _)| end_after_cut(end, &cut)).collect();
            assert!(ends.iter().all(|&end| shown[..end].ends_with(FLAG_SPACE)), "{room}: {shown}");
            assert_eq!(ends.len(), shown.matches(FLAG_SPACE).count(), "{room}: {shown}");
        }
    }

    #[test]
    fn scrolling_moves_only_as_far_as_an_item_needs() {
        assert_eq!(keep_in_view(0., 100., 20., 60.), 0.);
        assert_eq!(keep_in_view(0., 100., 90., 130.), -30.);
        assert_eq!(keep_in_view(-50., 100., 20., 60.), -20.);
    }

    #[test]
    fn a_chart_covers_only_the_time_that_was_sampled() {
        assert_eq!(sampled(&[], 5), (Vec::new(), 0.));
        assert_eq!(sampled(&[0], 5).1, 0.);
        assert_eq!(sampled(&[0, 1, 2], 5), (vec![(2, 0), (1, 1), (0, 2)], 0.5));
        let (samples, span) = sampled(&[0, 1, 2, 3, 4, 5, 6, 7, 8], 5);
        assert_eq!((samples.len(), samples[0], span), (5, (4, 4), 1.));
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

    #[test]
    fn a_color_is_adjusted_until_readable_on_every_background() {
        let backgrounds = [gpui_kit::rgb(0x181b21), gpui_kit::rgb(0x22252b), gpui_kit::rgb(0x182b4b), gpui_kit::rgb(0x262026)];
        let adjusted = gpui_kit::Rgba::from(readable(gpui_kit::rgb(0x005faf), &backgrounds));
        assert!(backgrounds.iter().all(|&background| contrast(adjusted, background) >= 4.5));
        let bright = gpui_kit::rgb(0xe5e5e5);
        assert_eq!(gpui_kit::Rgba::from(readable(bright, &backgrounds)), bright);
        let light = [gpui_kit::rgb(0xfdfafb), gpui_kit::rgb(0xeae7f0)];
        let darkened = gpui_kit::Rgba::from(readable(gpui_kit::rgb(0x5fd7ff), &light));
        assert!(light.iter().all(|&background| contrast(darkened, background) >= 4.5));
    }
}

use std::time::Duration;

use gpui_kit::base::{A11yDisabledExt, Spring, spring};
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, Size};
use gpui_kit::{
    Anchor, AnyElement, App, BoxShadow, ClickEvent, Element, ElementId, Hsla, InteractiveElement, Interactivity, IntoElement, MouseButton, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window, div, px,
};

use super::look::LOOK;
use super::menu::{Items, Menu};
use super::widgets::{ObservedDiv, spinner};

const WASH_REACH: f32 = 400.;

#[derive(Default)]
struct Press {
    held: bool,
    landing: bool,
}

pub(super) fn feedback<E: InteractiveElement>(el: E, id: ElementId, enabled: bool, window: &mut Window, cx: &mut App) -> (E, f32) {
    let state = window.use_keyed_state((id.clone(), "press"), cx, |_, _| Press::default());
    let press = state.read(cx);
    if (press.held || press.landing) && (!window.is_window_active() || cx.has_active_drag()) {
        state.update(cx, |p, _| *p = Press::default());
    }
    let press = state.read(cx);
    let landing = press.landing;
    let down = press.held || landing;
    let motion = if down { Spring::new(Duration::from_millis(115)) } else { Spring::new(Duration::from_millis(200)).with_damping(0.82) };
    let depth = spring((id, "depth"), if down { 1_f32 } else { 0. }, motion, window, cx);
    if landing && depth >= 0.85 {
        state.update(cx, |p, _| p.landing = false);
        if !state.read(cx).held {
            window.request_animation_frame();
        }
    }
    if !enabled && !state.read(cx).held {
        return (el, depth.clamp(0., 1.));
    }
    let up = state.clone();
    let outside = state.clone();
    let el = if enabled {
        el.capture_any_mouse_down(move |event, _, cx| {
            if event.button == MouseButton::Left {
                state.update(cx, |p, cx| {
                    p.held = true;
                    p.landing = !cx.reduce_motion();
                    cx.notify();
                });
            }
        })
    } else {
        el
    };
    let el = el
        .capture_any_mouse_up(move |event, _, cx| {
            if event.button == MouseButton::Left && up.read(cx).held {
                up.update(cx, |p, cx| {
                    p.held = false;
                    cx.notify();
                });
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            if outside.read(cx).held {
                outside.update(cx, |p, cx| {
                    *p = Press::default();
                    cx.notify();
                });
            }
        });
    (el, depth.clamp(0., 1.))
}

#[derive(IntoElement)]
pub(super) struct Surface {
    base: ObservedDiv,
    enabled: bool,
    lift: bool,
    face: Box<dyn FnOnce(f32, f32) -> AnyElement>,
}

impl Surface {
    pub fn new<E: IntoElement + 'static>(base: ObservedDiv, enabled: bool, face: impl FnOnce(f32, f32) -> E + 'static) -> Self {
        Self { base, enabled, lift: false, face: Box::new(move |depth, lift| face(depth, lift).into_any_element()) }
    }

    pub fn lift(mut self) -> Self {
        self.lift = true;
        self
    }
}

impl RenderOnce for Surface {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = Element::id(&self.base).unwrap();
        let (mut base, depth) = feedback(self.base, id.clone(), self.enabled, window, cx);
        let mut lift = 0.;
        if self.lift {
            let hover = window.use_keyed_state((id.clone(), "hover"), cx, |_, _| false);
            let focus = window.use_keyed_state((id.clone(), "focus"), cx, |_, cx| cx.focus_handle().tab_stop(true)).read(cx).clone();
            let active = *hover.read(cx) || (window.last_input_was_keyboard() && focus.is_focused(window));
            let raised = active && !cx.reduce_motion();
            lift = spring((id, "lift"), if raised { 1_f32 } else { 0. }, Spring::new(Duration::from_millis(180)), window, cx);
            base = base.track_focus(&focus).on_hover(move |over, _, cx| {
                hover.update(cx, |v, cx| {
                    *v = *over;
                    cx.notify();
                })
            });
        }
        base.child((self.face)(depth, lift)).a11y_disabled(false)
    }
}

#[derive(IntoElement)]
pub struct PressButton {
    button: Button,
    id: ElementId,
    pressed: Hsla,
    wash: Hsla,
    filled: bool,
    idle: [bool; 2],
    label: Option<SharedString>,
    named: bool,
    small_text: bool,
}

impl PressButton {
    pub fn new(id: ElementId, button: Button, pressed: Hsla, wash: Hsla) -> Self {
        Self { button, id, pressed, wash, filled: false, idle: [false; 2], label: None, named: false, small_text: false }
    }

    pub fn filled(mut self) -> Self {
        self.filled = true;
        self
    }

    fn map_button(mut self, change: impl FnOnce(Button) -> Button) -> Self {
        self.button = change(self.button);
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn icon(self, icon: impl Into<Icon>) -> Self {
        self.map_button(|button| button.icon(icon.into()))
    }

    pub fn tooltip(self, text: impl Into<SharedString>) -> Self {
        self.map_button(|button| button.tooltip(text))
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.named = true;
        self.map_button(|button| button.accessibility_label(label))
    }

    pub fn toggled(self, toggled: bool) -> Self {
        self.map_button(|button| button.toggled(toggled))
    }

    pub fn on_click(self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.map_button(|button| button.on_click(handler))
    }

    pub fn menu(self, anchor: Anchor, build: impl Fn(Items, &mut App) -> Items + 'static) -> Menu {
        Menu::new(self.id.clone(), self, anchor, build)
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.idle[0] = loading;
        self.map_button(|button| button.loading(loading))
    }
}

impl Disableable for PressButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.idle[1] = disabled;
        self.map_button(|button| button.disabled(disabled))
    }
}

impl Selectable for PressButton {
    fn selected(self, selected: bool) -> Self {
        self.map_button(|button| button.selected(selected))
    }

    fn is_selected(&self) -> bool {
        self.button.is_selected()
    }

    fn open(self, open: bool) -> Self {
        self.map_button(|button| button.open(open))
    }

    fn is_open(&self) -> bool {
        self.button.is_open()
    }
}

impl Sizable for PressButton {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        let size = size.into();
        self.small_text = size == Size::XSmall;
        self.map_button(|button| button.with_size(size))
    }
}

impl Styled for PressButton {
    fn style(&mut self) -> &mut StyleRefinement {
        self.button.style()
    }
}

impl ParentElement for PressButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.button.extend(elements);
    }
}

impl InteractiveElement for PressButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.button.interactivity()
    }
}

impl RenderOnce for PressButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { mut button, id, pressed, wash, filled, idle, label, named, small_text } = self;
        if let Some(label) = label {
            button = match LOOK.button_text.filter(|_| !small_text) {
                None => button.label(label),
                // Button takes its label size from the rem scale, so any other size has to be a child.
                Some(size) => {
                    let button = if named { button } else { button.accessibility_label(label.clone()) };
                    button.child(div().min_w_0().whitespace_nowrap().text_ellipsis().text_size(px(size)).child(label))
                }
            };
        }
        if idle[0] {
            button = button.icon(spinner());
        }
        if let Some(off) = LOOK.disabled.as_ref().filter(|_| filled && idle[1]) {
            button = button.bg(off.of(cx.theme()));
        }
        let (mut button, depth) = feedback(button, id, !idle.contains(&true), window, cx);
        if !button.is_selected() && !button.is_open() {
            button = button.active(|style| style.bg(pressed));
        }
        if depth > 0. {
            let mut shadows = button.style().box_shadow.clone().unwrap_or_default();
            shadows.push(BoxShadow::new(px(0.), px(0.), wash.opacity(depth)).spread_radius(px(WASH_REACH)).inset());
            button = button.shadow(shadows);
        }
        button
    }
}

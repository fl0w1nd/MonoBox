use std::time::Duration;

use gpui_kit::base::{A11yDisabledExt, Spring, spring};
use gpui_kit::{
    AnyElement, App, Element, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement, RenderOnce,
    StatefulInteractiveElement, Window,
};

use super::widgets::ObservedDiv;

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
            let focus = window.use_keyed_state((id.clone(), "focus"), cx, |_, cx| cx.focus_handle()).read(cx).clone();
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

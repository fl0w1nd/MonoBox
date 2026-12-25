use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::time::Duration;

use gpui_kit::base::motion::{Spring, spring};
use gpui_kit::component::{Icon, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnyElement, App, ElementId, Hsla, IntoElement, ParentElement, Pixels, RenderOnce, SpringConfig, Styled, Window, div, px, radians,
};

use super::widgets::fading_popover_shadow;
use crate::assets::AppIcon;

pub const ENTER: Duration = Duration::from_millis(160);
pub const EXIT: Duration = Duration::from_millis(120);
const FOLD: Duration = Duration::from_millis(240);
const TRAVEL: f32 = 6.;

pub fn ui_spring() -> SpringConfig {
    let frequency = TAU / 0.32;
    SpringConfig::new(frequency * frequency, 2. * 0.86 * frequency, 1.)
}

pub fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

pub fn enter() -> Animation {
    Animation::new(ENTER).with_easing(ease_out)
}

pub fn popped<S: Styled>(surface: S, progress: f32, side: f32, ring: Option<Hsla>) -> S {
    let surface = surface.top(px(TRAVEL * side * (1. - progress))).opacity(progress);
    match ring {
        Some(ring) => surface.shadow(fading_popover_shadow(ring, progress.powi(3))),
        None => surface,
    }
}

pub fn fold_motion() -> Spring {
    Spring::new(FOLD)
}

pub fn fold(id: ElementId, open: bool, window: &mut Window, cx: &mut App) -> f32 {
    spring((id, "fold"), if open { 1_f32 } else { 0. }, fold_motion(), window, cx).clamp(0., 1.)
}

#[derive(IntoElement)]
pub struct Fold {
    id: ElementId,
    open: bool,
    body: AnyElement,
}

impl Fold {
    pub fn new(id: impl Into<ElementId>, open: bool, body: impl IntoElement) -> Self {
        Self { id: id.into(), open, body: body.into_any_element() }
    }
}

impl RenderOnce for Fold {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let progress = fold(self.id.clone(), self.open, window, cx);
        if progress <= 0.001 && !self.open {
            return div().into_any_element();
        }
        let moving = !self.open || progress < 0.999;
        let height = window.use_keyed_state((self.id, "height"), cx, |_, _| px(0.));
        let measured = height.clone();
        v_flex()
            .w_full()
            .when(moving, |el| el.flex_shrink_0().h(*height.read(cx) * progress).overflow_hidden())
            .on_children_prepainted(move |bodies, window, cx| {
                let natural = bodies[0].size.height;
                if *measured.read(cx) != natural {
                    measured.update(cx, |height, _| *height = natural);
                    if moving {
                        window.request_animation_frame();
                    }
                }
            })
            .child(div().w_full().flex_shrink_0().opacity(progress).child(self.body))
            .into_any_element()
    }
}

#[derive(IntoElement)]
pub struct Caret {
    id: ElementId,
    open: bool,
    icon: AppIcon,
    turn: f32,
    size: Pixels,
}

impl Caret {
    pub fn right(id: impl Into<ElementId>, open: bool, size: Pixels) -> Self {
        Self { id: id.into(), open, icon: AppIcon::CaretRight, turn: FRAC_PI_2, size }
    }

    pub fn down(id: impl Into<ElementId>, open: bool, size: Pixels) -> Self {
        Self { id: id.into(), open, icon: AppIcon::CaretDown, turn: PI, size }
    }
}

impl RenderOnce for Caret {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let progress = fold(self.id, self.open, window, cx);
        Icon::new(self.icon).size(self.size).rotate(radians(self.turn * progress))
    }
}

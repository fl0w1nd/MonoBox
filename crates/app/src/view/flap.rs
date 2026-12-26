use std::f32::consts::{FRAC_PI_2, PI};
use std::time::Instant;

use gpui_kit::component::{ActiveTheme, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Background, Bounds, ContentMask, Corners, ElementId, FontWeight, Hsla, IntoElement, ParentElement, Pixels, RenderOnce, ShapedLine, SharedString, Styled, TextAlign, TextStyle,
    Window, canvas, div, fill, linear_color_stop, linear_gradient, point, px, size,
};

use super::widgets::{fit_middle, flap_plate, middle_text, quiet_ink, squeezed_flag};
use crate::assets::Flag;

pub const NAME: f32 = 13.;
pub const NODE: f32 = 11.5;
const NAME_LINE: f32 = 18.;
const NODE_LINE: f32 = 17.;
const PASSING: usize = 2;
const GAP: f32 = 2.;
const PASS: f32 = 0.17;
const LAND: f32 = 0.42;
const FALL: f32 = 0.62;
const REBOUND: f32 = 0.5;

#[derive(Clone, PartialEq)]
pub struct Leaf {
    pub name: SharedString,
    pub node: SharedString,
}

struct Turning {
    leaves: Vec<Leaf>,
    since: Instant,
}

impl Turning {
    fn at(&self, now: Instant) -> Option<(usize, f32)> {
        let elapsed = now.duration_since(self.since).as_secs_f32();
        let last = self.leaves.len() - 2;
        let index = ((elapsed / PASS) as usize).min(last);
        let progress = (elapsed - index as f32 * PASS) / if index == last { LAND } else { PASS };
        (progress < 1.).then_some((index, if index == last { progress } else { progress * FALL }))
    }
}

fn leaves(seen: Leaf, passing: Vec<SharedString>, last: Leaf) -> Vec<Leaf> {
    let mut between: Vec<_> = passing.into_iter().filter(|node| *node != seen.node && *node != last.node).collect();
    between.drain(..between.len().saturating_sub(PASSING));
    let between = between.into_iter().map(|node| Leaf { name: last.name.clone(), node }).collect::<Vec<_>>();
    [seen].into_iter().chain(between).chain([last]).collect()
}

struct Board {
    shown: Leaf,
    turning: Option<Turning>,
}

#[derive(IntoElement)]
pub struct FlapPlate {
    id: ElementId,
    leaf: Leaf,
    passing: Vec<SharedString>,
    pad: Pixels,
    corners: Corners<Pixels>,
}

impl FlapPlate {
    pub fn new(id: impl Into<ElementId>, leaf: Leaf, passing: Vec<SharedString>, pad: f32, corners: Corners<Pixels>) -> Self {
        Self { id: id.into(), leaf, passing, pad: px(pad), corners }
    }
}

impl RenderOnce for FlapPlate {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, leaf, passing, pad, corners } = self;
        let still = cx.reduce_motion();
        let now = cx.background_executor().now();
        let board = window.use_keyed_state(id, cx, |_, _| Board { shown: leaf.clone(), turning: None });
        let turn = board.update(cx, |board, _| {
            if board.shown != leaf {
                let seen = board.turning.as_ref().and_then(|turning| Some(turning.leaves[turning.at(now)?.0].clone())).unwrap_or_else(|| board.shown.clone());
                let leaves = leaves(seen, passing, leaf.clone());
                board.shown = leaf.clone();
                board.turning = (!still).then_some(Turning { leaves, since: now });
            }
            let turn = board.turning.as_ref().and_then(|turning| {
                let (index, progress) = turning.at(now)?;
                Some((turning.leaves[index].clone(), turning.leaves[index + 1].clone(), progress))
            });
            if turn.is_none() {
                board.turning = None;
            }
            turn
        });
        let theme = cx.theme();
        let plate = div().absolute().inset_0();
        let Some((from, to, progress)) = turn else {
            let [upper, lower] = flap_plate(theme);
            return plate.child(
                v_flex()
                    .size_full()
                    .child(h_flex().flex_1().min_h_0().items_end().px(pad).pb(px(GAP)).rounded_tl(corners.top_left).rounded_tr(corners.top_right).bg(upper).child(
                        div().min_w_0().text_size(px(NAME)).line_height(px(NAME_LINE)).font_weight(FontWeight::SEMIBOLD).child(middle_text(leaf.name)),
                    ))
                    .child(
                        h_flex().flex_1().min_h_0().items_start().px(pad).pt(px(GAP)).rounded_bl(corners.bottom_left).rounded_br(corners.bottom_right).bg(lower).child(
                            div()
                                .min_w_0()
                                .text_size(px(NODE))
                                .line_height(px(NODE_LINE))
                                .font_family(theme.mono_font_family.clone())
                                .text_color(quiet_ink(theme))
                                .child(middle_text(leaf.node)),
                        ),
                    ),
            );
        };
        window.request_animation_frame();
        let look = Look::new(theme, corners);
        plate.child(
            canvas(
                move |bounds, window, cx| Turn::new([from, to], progress, pad, look, bounds, window, cx),
                |_, turn, window, cx| turn.paint(window, cx),
            )
            .size_full(),
        )
    }
}

#[derive(Clone)]
struct Look {
    halves: [Background; 2],
    corners: Corners<Pixels>,
    name: Hsla,
    node: Hsla,
    mono: SharedString,
    shade: f32,
}

impl Look {
    fn new(theme: &Theme, corners: Corners<Pixels>) -> Self {
        Self { halves: flap_plate(theme), corners, name: theme.foreground, node: quiet_ink(theme), mono: theme.mono_font_family.clone(), shade: if theme.is_dark() { 0.62 } else { 0.3 } }
    }

    fn style(&self, upper: bool, window: &Window) -> TextStyle {
        let style = window.text_style();
        if upper {
            TextStyle { font_size: px(NAME).into(), font_weight: FontWeight::SEMIBOLD, color: self.name, ..style }
        } else {
            TextStyle { font_size: px(NODE).into(), font_family: self.mono.clone(), color: self.node, ..style }
        }
    }

    fn corners(&self, upper: bool) -> Corners<Pixels> {
        let none = px(0.);
        if upper {
            Corners { bottom_left: none, bottom_right: none, ..self.corners }
        } else {
            Corners { top_left: none, top_right: none, ..self.corners }
        }
    }
}

struct Half {
    upper: bool,
    squeeze: f32,
    line: ShapedLine,
    flags: Vec<AnyElement>,
}

fn opening(progress: f32) -> (bool, f32) {
    let angle = if progress < FALL { (progress / FALL).powf(1.6) * PI } else { PI - REBOUND * ((progress - FALL) / (1. - FALL) * PI).sin() };
    (angle < FRAC_PI_2, angle.cos().abs())
}

struct Turn {
    upper: Half,
    lower: Half,
    flap: Half,
    look: Look,
    pad: Pixels,
    bounds: Bounds<Pixels>,
    hinge: Pixels,
}

impl Turn {
    fn new([from, to]: [Leaf; 2], progress: f32, pad: Pixels, look: Look, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Self {
        let hinge = window.pixel_snap(bounds.center().y);
        let (falling, squeeze) = opening(progress);
        let mut half = |leaf: &Leaf, upper: bool, squeeze: f32| {
            let text = if upper { &leaf.name } else { &leaf.node };
            let style = look.style(upper, window);
            let side = px(if upper { NAME } else { NODE });
            let fitted = fit_middle(text, &style, bounds.size.width - pad * 2., window);
            let lift = if upper { -(px(NAME_LINE) + side) / 2. - px(GAP) } else { (px(NODE_LINE) - side) / 2. + px(GAP) };
            let spots: Vec<(Pixels, Flag)> = fitted.flag_spots(side).collect();
            let flags = spots.into_iter().map(|(x, flag)| squeezed_flag(flag, point(bounds.left() + pad + x, hinge + lift * squeeze), side, squeeze, window, cx)).collect();
            Half { upper, squeeze, line: fitted.line, flags }
        };
        let flap = if falling { half(&from, true, squeeze) } else { half(&to, false, squeeze) };
        Self { upper: half(&to, true, 1.), lower: half(&from, false, 1.), flap, look, pad, bounds, hinge }
    }

    fn area(&self, half: &Half) -> Bounds<Pixels> {
        let Bounds { origin, size: whole } = self.bounds;
        if half.upper {
            let height = (self.hinge - origin.y) * half.squeeze;
            Bounds { origin: point(origin.x, self.hinge - height), size: size(whole.width, height) }
        } else {
            Bounds { origin: point(origin.x, self.hinge), size: size(whole.width, (self.bounds.bottom() - self.hinge) * half.squeeze) }
        }
    }

    fn show(&self, half: &mut Half, window: &mut Window, cx: &mut App) {
        let area = self.area(half);
        window.paint_quad(fill(area, self.look.halves[usize::from(!half.upper)]).corner_radii(self.look.corners(half.upper)));
        let left = self.bounds.left() + self.pad;
        let height = px(if half.upper { NAME_LINE } else { NODE_LINE });
        let top = if half.upper { self.hinge - height - px(GAP) } else { self.hinge + px(GAP) };
        if half.squeeze >= 1. {
            let _ = half.line.paint(point(left, top), height, TextAlign::Left, None, window, cx);
        } else {
            let row = px(1.) / window.scale_factor();
            let count = ((height + px(GAP)) * half.squeeze / row).ceil() as usize;
            for at in 0..count {
                let near = row * at as f32;
                let source = row * ((at as f32 + 0.5) / half.squeeze).floor();
                let (y, shift) = if half.upper { (self.hinge - near - row, source - near) } else { (self.hinge + near, near - source) };
                let mask = ContentMask { bounds: Bounds { origin: point(area.left(), y), size: size(area.size.width, row) } };
                window.with_content_mask(Some(mask), |window| {
                    let _ = half.line.paint(point(left, top + shift), height, TextAlign::Left, None, window, cx);
                });
            }
        }
        half.flags.iter_mut().for_each(|flag| flag.paint(window, cx));
    }

    fn cover(&self, area: Bounds<Pixels>, upper: bool, strength: f32, window: &mut Window) {
        window.paint_quad(fill(area, gpui_kit::black().opacity(self.look.shade * strength)).corner_radii(self.look.corners(upper)));
    }

    fn paint(mut self, window: &mut Window, cx: &mut App) {
        let blank = || Half { upper: true, squeeze: 1., line: ShapedLine::default(), flags: Vec::new() };
        let [mut upper, mut lower, mut flap] = [&mut self.upper, &mut self.lower, &mut self.flap].map(|half| std::mem::replace(half, blank()));
        let turned = 1. - flap.squeeze;
        self.show(&mut upper, window, cx);
        self.show(&mut lower, window, cx);
        if flap.upper {
            self.cover(self.area(&upper), true, flap.squeeze * 0.7, window);
        }
        let below = self.area(&lower);
        let cast = gpui_kit::black().opacity(self.look.shade * if flap.upper { turned } else { 1. - turned * 0.4 });
        window.paint_quad(fill(below, linear_gradient(180., linear_color_stop(cast, 0.), linear_color_stop(cast.opacity(0.25), 1.))).corner_radii(self.look.corners(false)));
        self.show(&mut flap, window, cx);
        let area = self.area(&flap);
        self.cover(area, flap.upper, turned, window);
        let lip = px(1.);
        let edge = Bounds { origin: point(area.left(), if flap.upper { area.top() } else { area.bottom() - lip }), size: size(area.size.width, lip) };
        window.paint_quad(fill(edge, gpui_kit::black().opacity(self.look.shade * (turned * 3.).min(1.))));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_flap_falls_to_its_hinge_lands_and_rebounds() {
        assert_eq!(opening(0.), (true, 1.));
        let steps: Vec<_> = (0..=100).map(|step| opening(step as f32 / 100.)).collect();
        let hinge = steps.iter().position(|(falling, _)| !falling).unwrap();
        assert!(steps[hinge..].iter().all(|(falling, _)| !falling));
        assert!(steps[..hinge].windows(2).all(|pair| pair[1].1 < pair[0].1));
        let landed = (FALL * 100.) as usize;
        assert!(steps[landed].1 > 0.99 && steps[landed + 19].1 < 0.9 && steps[100].1 > 0.99);
    }

    #[test]
    fn every_leaf_in_between_differs_from_both_ends() {
        let leaf = |name: &str, node: &str| Leaf { name: name.to_owned().into(), node: node.to_owned().into() };
        let nodes = |seen: &str, passing: &str, last: &str| -> String {
            let passing = passing.chars().map(|node| SharedString::from(node.to_string())).collect();
            leaves(leaf("old", seen), passing, leaf("new", last)).iter().map(|leaf| leaf.node.to_string()).collect()
        };
        assert_eq!(nodes("d", "abcd", "e"), "dbce");
        assert_eq!(nodes("a", "", "b"), "ab");
        assert_eq!(nodes("a", "b", "b"), "ab");
        assert_eq!(nodes("a", "ab", "b"), "ab");
    }

    #[test]
    fn leaves_turn_one_after_another_and_stop_at_the_last() {
        let leaf = |node: &str| Leaf { name: "group".into(), node: node.to_owned().into() };
        let since = Instant::now();
        let turning = Turning { leaves: ["a", "b", "c"].map(leaf).to_vec(), since };
        let at = |seconds: f32| turning.at(since + Duration::from_secs_f32(seconds)).map(|(index, _)| index);
        assert_eq!([at(0.), at(PASS * 0.9), at(PASS * 1.1), at(PASS + LAND * 0.9), at(PASS + LAND * 1.1)], [Some(0), Some(0), Some(1), Some(1), None]);
    }
}

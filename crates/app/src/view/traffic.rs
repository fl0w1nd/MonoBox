use std::collections::VecDeque;

use app_state::core::{HISTORY, Sample, Traffic};
use app_state::dashboard::CARD_HEADER;
use app_state::format;
use gpui_kit::component::plot::shape::{Area, Line};
use gpui_kit::component::plot::tooltip::{CrossLine, Dot, Tooltip, TooltipState};
use gpui_kit::component::plot::{Curve, Grid, IntoPlot, PathCaches, Plot};
use gpui_kit::component::{Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Bounds, Div, ElementId, Hsla, IntoElement, ParentElement, Pixels, Point, SharedString, Stateful, Styled, Window, div, fill, linear_color_stop, linear_gradient,
    point, px, size,
};

use super::dashboard::{glyph, note, number, panel, section};
use super::widgets::{down_color, hairline, up_color};
use crate::assets::AppIcon;

const FIGURES: f32 = 104.;
const LEAST_PEAK: u64 = 1024;
const SHARE: (f64, f64) = (0.28, 0.72);
const HEADROOM: f32 = 6.;
const STROKE: f32 = 1.5;
const END_DOT: f32 = 6.;
const GRID_STEPS: [usize; 4] = [1, 2, 5, 10];
const GRID_COLUMNS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mirror {
    axis: f32,
    per_byte: f64,
}

impl Mirror {
    fn new(height: f32, down: u64, up: u64) -> Self {
        let (down, up) = (down.max(LEAST_PEAK) as f64, up as f64);
        let axis = height * (down / (down + up)).clamp(SHARE.0, SHARE.1) as f32;
        let room = |space: f32| f64::from((space - HEADROOM).max(0.));
        Self { axis, per_byte: (room(axis) / down).min(room(height - axis) / up.max(1.)) }
    }

    fn down(&self, bytes: u64) -> f32 {
        self.axis - (bytes as f64 * self.per_byte) as f32
    }

    fn up(&self, bytes: u64) -> f32 {
        self.axis + (bytes as f64 * self.per_byte) as f32
    }
}

fn peaks(samples: &[(u64, u64)]) -> (u64, u64) {
    samples.iter().fold((0, 0), |(down, up), sample| (down.max(sample.0), up.max(sample.1)))
}

fn grid_step(span: usize) -> usize {
    GRID_STEPS.into_iter().find(|step| span <= step * GRID_COLUMNS).unwrap_or(GRID_STEPS[GRID_STEPS.len() - 1])
}

fn ago(seconds: usize) -> SharedString {
    if seconds == 0 { "现在".into() } else { format!("{seconds} 秒前").into() }
}

fn start(count: usize) -> Option<SharedString> {
    match count {
        0 | 1 => None,
        HISTORY.. => Some("2 分钟前".into()),
        _ => Some(ago(count - 1)),
    }
}

#[derive(IntoPlot)]
struct MirrorChart {
    samples: Vec<(u64, u64)>,
    down: Hsla,
    up: Hsla,
    grid: Hsla,
    background: Hsla,
    fill: (f32, f32),
}

impl MirrorChart {
    fn span(&self) -> usize {
        self.samples.len().saturating_sub(1)
    }

    fn x(&self, index: usize, width: Pixels) -> f32 {
        let room = f32::from(width) - END_DOT / 2.;
        if self.span() == 0 { room } else { room * index as f32 / self.span() as f32 }
    }

    fn mirror(&self, height: Pixels) -> Mirror {
        let (down, up) = peaks(&self.samples);
        Mirror::new(height.into(), down, up)
    }

    fn points(&self, index: usize, bounds: Bounds<Pixels>) -> Option<[Point<Pixels>; 2]> {
        let &(down, up) = self.samples.get(index)?;
        let (x, mirror) = (px(self.x(index, bounds.size.width)), self.mirror(bounds.size.height));
        Some([point(x, px(mirror.down(down))), point(x, px(mirror.up(up)))])
    }
}

impl Plot for MirrorChart {
    fn id(&self) -> Option<ElementId> {
        Some("traffic-chart".into())
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let mirror = self.mirror(bounds.size.height);
        let columns = (0..=self.span()).step_by(grid_step(self.span())).filter(|_| self.span() > 0).map(|index| px(self.x(index, bounds.size.width)));
        Grid::new().x(columns).y([px(mirror.axis)]).stroke(self.grid).paint(&bounds, window);

        let points: Vec<_> = (0..self.samples.len()).filter_map(|index| self.points(index, bounds)).collect();
        let caches = PathCaches::for_paint("traffic", window, cx);
        caches.update(cx, |caches, _| {
            for (slot, side, color, angle) in [(0, 1, self.up, 0.), (2, 0, self.down, 180.)] {
                let line: Vec<_> = points.iter().map(|pair| (f32::from(pair[side].x), f32::from(pair[side].y))).collect();
                let (area, edge) = caches.slot_pair(slot);
                Area::new()
                    .data(line.clone())
                    .x(|p| Some(p.0))
                    .y0(mirror.axis)
                    .y1(|p| Some(p.1))
                    .stroke(gpui_kit::transparent_black())
                    .curve(Curve::Linear)
                    .fill(linear_gradient(angle, linear_color_stop(color.opacity(self.fill.0), 0.), linear_color_stop(color.opacity(self.fill.1), 1.)))
                    .paint_cached(&bounds, area, edge, window);
                Line::new().data(line).x(|p| Some(p.0)).y(|p| Some(p.1)).curve(Curve::Linear).stroke(color).stroke_width(px(STROKE)).paint_cached(&bounds, caches.slot(slot + 4), window);
            }
        });
        if let Some(ends) = points.last() {
            for (end, color) in [(ends[1], self.up), (ends[0], self.down)] {
                let corner = bounds.origin + end - point(px(END_DOT / 2.), px(END_DOT / 2.));
                window.paint_quad(fill(Bounds::new(corner, size(px(END_DOT), px(END_DOT))), color).corner_radii(px(END_DOT / 2.)));
            }
        }
    }

    fn tooltip_state(&self, position: Point<Pixels>, bounds: Bounds<Pixels>, _: &App) -> Option<TooltipState> {
        let last = self.span();
        let step = self.x(last, bounds.size.width) / last.max(1) as f32;
        let index = if last == 0 { 0 } else { ((f32::from(position.x) / step).round() as usize).min(last) };
        let dots = self.points(index, bounds)?;
        Some(TooltipState::new(index, point(dots[0].x, position.y), dots.to_vec()))
    }

    fn tooltip(&self, state: &TooltipState, cursor: Point<Pixels>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        let &(down, up) = self.samples.get(state.index)?;
        let dots = state.dots.iter().zip([self.down, self.up]).map(|(dot, color)| Dot::new(*dot).size(px(8.)).halo(px(20.)).stroke(self.background).fill(color));
        let tooltip = Tooltip::new(cursor, bounds.size)
            .gap(px(8.))
            .cross_line(CrossLine::new(state.cross_line).height(bounds.size.height.into()))
            .dots(dots)
            .title(ago(self.span() - state.index))
            .row(self.down, "下载", format::rate(down))
            .row(self.up, "上传", format::rate(up));
        Some(tooltip.into_any_element())
    }
}

fn direction(name: &'static str, icon: AppIcon, color: Hsla, rate: u64, total: u64, theme: &Theme) -> Div {
    v_flex()
        .flex_1()
        .min_h_0()
        .justify_center()
        .child(h_flex().gap(px(4.)).child(glyph(icon, 12., color)).child(note(name, theme)))
        .child(number(&format::rate(rate), 22., theme))
        .child(note(format!("累计 {}", format::bytes(total)), theme))
}

pub(super) fn card(traffic: Traffic, history: &VecDeque<Sample>, theme: &Theme) -> Stateful<Div> {
    let samples: Vec<_> = history.iter().map(|sample| (sample.down, sample.up)).collect();
    let (down, up) = peaks(&samples);
    let start = start(samples.len());
    let chart = MirrorChart {
        samples,
        down: down_color(),
        up: up_color(theme),
        grid: hairline(theme),
        background: theme.background,
        fill: if theme.is_dark() { (0.42, 0.10) } else { (0.28, 0.08) },
    };
    let mark = |text: SharedString| note(text, theme).text_size(px(11.));
    panel("traffic", "流量", theme)
        .child(h_flex().h(px(CARD_HEADER)).flex_shrink_0().justify_between().child(section("流量", theme)).child(note(format!("峰值 {}", format::rate(down.max(up))), theme)))
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .gap(px(12.))
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .w(px(FIGURES))
                        .child(direction("下载", AppIcon::ArrowDown, down_color(), traffic.down, traffic.down_total, theme))
                        .child(div().flex_shrink_0().h(px(1.)).bg(hairline(theme)))
                        .child(direction("上传", AppIcon::ArrowUp, up_color(theme), traffic.up, traffic.up_total, theme)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.))
                        .child(div().flex_1().min_h_0().child(chart))
                        .child(h_flex().flex_shrink_0().when_some(start, |el, start| el.child(mark(start))).child(div().flex_1()).child(mark("现在".into()))),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_share_one_scale_and_fit_the_chart() {
        const MB: u64 = 1 << 20;
        for (down, up) in [(0, 0), (0, 3), (700, 20), (430 * 1024, 2068), (10 * MB, 10 * MB), (0, 50 * MB), (3000, 50 * MB), (u64::MAX, u64::MAX)] {
            let mirror = Mirror::new(120., down, up);
            assert!(mirror.down(down) >= HEADROOM - 0.01, "{down} {up} {mirror:?}");
            assert!(mirror.up(up) <= 120. - HEADROOM + 0.01, "{down} {up} {mirror:?}");
            assert!((mirror.axis - mirror.down(up) - (mirror.up(up) - mirror.axis)).abs() < 0.01, "{down} {up} {mirror:?}");
        }
    }

    #[test]
    fn the_axis_gives_more_room_to_the_busier_direction() {
        let axis = |down, up| Mirror::new(100., down, up).axis;
        assert_eq!((axis(0, 0), axis(900_000, 2000)), (72., 72.));
        assert_eq!(axis(900_000, 900_000), 50.);
        assert_eq!(axis(2000, 900_000), 28.);
    }

    #[test]
    fn the_time_axis_covers_only_what_was_sampled() {
        assert_eq!([0, 1].map(start), [None, None]);
        assert_eq!([2, 10, 119, HISTORY].map(|count| start(count).unwrap().to_string()), ["1 秒前", "9 秒前", "118 秒前", "2 分钟前"]);
        assert_eq!([1, 12, 13, 60, 61, 119].map(grid_step), [1, 1, 2, 5, 10, 10]);
    }
}

use std::sync::Arc;
use std::time::{Duration, Instant};

use app_state::core::logs::{Level, Line};
use app_state::format;
use app_state::launch::{Phase, READY_HOLD, Stage};
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, PathBuilder,
    Pixels, Point, Role, SharedString, StatefulInteractiveElement, Styled, canvas, div, linear_color_stop, linear_gradient, point, px,
    relative,
};

use super::look::LOOK;
use super::motion::ease_out;
use super::widgets::{
    CHIP_RADIUS, CONTROL_RADIUS, TILE_RADIUS, action_button, bad_color, card, control_hover, fair_color, flag_text, good_color, hairline, halo_dot, accent_color, tabular, tint, tint_ink,
};
use super::{MainView, Page};
use crate::assets::AppIcon;
use crate::model::Model;

const TICKER_LINES: usize = 6;
const ROW_HEIGHT: f32 = 27.;
const ROW_INSET: f32 = 10.;
const LINE_ENTER: Duration = Duration::from_millis(320);
const AGE_OPACITY: [f32; TICKER_LINES] = [1., 0.9, 0.82, 0.75, 0.7, 0.65];
const BADGE: f32 = 38.;
const SPINNER: f32 = 20.;
const SPINNER_RING: f32 = 2.5;
const SPIN: f32 = 300.;
const SPINNER_ARC: f32 = 100.;
const SWEEP: Duration = Duration::from_millis(1800);
const SWEEP_WIDTH: f32 = 0.34;
const FADE_OUT: Duration = Duration::from_millis(250);
const FRAMES: f32 = 30.;
const ENTER_DELAY: f32 = 55.;
const ENTER_MS: f32 = 420.;
const ENTER_RISE: f32 = 10.;

fn tone(phase: Phase) -> Hsla {
    match phase {
        Phase::Checking | Phase::Starting => accent_color(),
        Phase::Ready => good_color(),
        Phase::Failed => bad_color(),
    }
}

fn status_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Checking | Phase::Starting => "启动中",
        Phase::Ready => "就绪",
        Phase::Failed => "启动失败",
    }
}

pub fn panel(stage: Stage, model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> AnyElement {
    let lines = m.launch_output(TICKER_LINES);
    let panel = v_flex()
        .id(("launch", stage.id as usize))
        .role(Role::Status)
        .aria_label(status_word(stage.phase))
        .flex_shrink_0()
        .gap_4()
        .child(status_card(stage, model, m, theme, cx))
        .child(output_card(stage, &lines, theme, cx));
    match (stage.phase, stage.ended) {
        (Phase::Ready, Some(ended)) => {
            let fade_from = READY_HOLD.saturating_sub(FADE_OUT);
            panel
                .with_animation(("launch-ready", stage.id as usize), Animation::new(READY_HOLD).with_max_fps(FRAMES), move |el, _| {
                    let gone = ended.elapsed().saturating_sub(fade_from).as_secs_f32() / FADE_OUT.as_secs_f32();
                    el.opacity(1. - ease_out(gone.clamp(0., 1.)))
                })
                .into_any_element()
        }
        _ => panel.into_any_element(),
    }
}

fn status_card(stage: Stage, model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let color = tone(stage.phase);
    let profile = m.selected_profile();
    let name: SharedString = profile.map_or_else(SharedString::default, |p| p.name.clone().into());
    let kind = profile.map(|p| format!("{} · ", format::profile_kind(p))).unwrap_or_default();
    let elapsed = stage.ended.unwrap_or_else(Instant::now).saturating_duration_since(stage.began);
    let starting = matches!(stage.phase, Phase::Checking | Phase::Starting);

    let title = v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(3.))
        .child(
            h_flex()
                .gap_2()
                .min_w_0()
                .child(div().min_w_0().truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(flag_text(&name)))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(CHIP_RADIUS))
                        .bg(tint(color, theme))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tint_ink(color, theme))
                        .child(status_word(stage.phase)),
                ),
        )
        .child(
            h_flex()
                .min_w_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(kind)
                .child(div().font_family(theme.mono_font_family.clone()).child(format!("127.0.0.1:{}", m.proxy_port()))),
        );

    let model = model.clone();
    let controls = h_flex()
        .flex_1()
        .justify_end()
        .gap_4()
        .child(
            div()
                .text_size(px(19.))
                .font_weight(FontWeight::MEDIUM)
                .font_family(theme.mono_font_family.clone())
                .font_features(tabular())
                .child(format::uptime(elapsed.as_millis() as i64)),
        )
        .when(starting, |el| {
            let stop = action_button("launch-stop", cx)
                .accessibility_label("停止")
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.stop(cx)));
            let label = h_flex().gap(px(7.)).child(div().size(px(8.)).rounded(px(2.)).bg(theme.muted_foreground)).child("停止");
            el.child(div().w(px(1.)).h(px(22.)).bg(hairline(theme)))
                .child(super::press::Surface::new(div().id("launch-stop-press").test_support(), true, move |depth, _| {
                    stop.child(label.relative().top(px(depth)))
                }))
        });

    card(theme)
        .relative()
        .overflow_hidden()
        .flex_row()
        .items_center()
        .px(px(20.))
        .py(px(18.))
        .gap(px(14.))
        .when(starting, |el| el.child(sweep(stage.id)))
        .child(badge(stage, cx.reduce_motion(), theme))
        .child(title)
        .child(phases(stage.phase, theme))
        .child(controls)
}

fn sweep(id: u64) -> impl IntoElement {
    let half = |from: Hsla, to: Hsla| div().h_full().flex_1().bg(linear_gradient(90., linear_color_stop(from, 0.), linear_color_stop(to, 1.)));
    let (clear, lit) = (accent_color().opacity(0.), accent_color().opacity(0.85));
    h_flex()
        .absolute()
        .top_0()
        .h(px(2.))
        .w(relative(SWEEP_WIDTH))
        .child(half(clear, lit))
        .child(half(lit, clear))
        .with_animation(("launch-sweep", id as usize), Animation::new(SWEEP).repeat().with_max_fps(FRAMES), |el, t| {
            el.left(relative(-SWEEP_WIDTH + t * (1. + SWEEP_WIDTH)))
        })
}

fn badge(stage: Stage, still: bool, theme: &Theme) -> impl IntoElement {
    let color = tone(stage.phase);
    let frame = h_flex()
        .flex_shrink_0()
        .size(px(BADGE))
        .justify_center()
        .rounded(px(TILE_RADIUS))
        .bg(tint(color, theme))
        .border_1()
        .border_color(color.opacity(0.22))
        .text_color(tint_ink(color, theme));
    match stage.phase {
        Phase::Checking | Phase::Starting => frame.child(spinner(stage, still)),
        Phase::Ready => frame.child(Icon::new(AppIcon::Check).size(px(18.))),
        Phase::Failed => frame.child(Icon::new(AppIcon::Warning).size(px(18.))),
    }
}

fn spinner(stage: Stage, still: bool) -> AnyElement {
    let color = accent_color();
    div()
        .size(px(SPINNER))
        .child(
            canvas(|_, _, _| {}, move |bounds, _, window, _| {
                let center = bounds.center();
                let radius = (SPINNER - SPINNER_RING) / 2.;
                if let Some(path) = arc(center, radius, 0., 360., SPINNER_RING) {
                    window.paint_path(path, color.opacity(0.2));
                }
                let head = if still { SPINNER_ARC } else { stage.began.elapsed().as_secs_f32() * SPIN % 360. };
                if let Some(path) = arc(center, radius, head - SPINNER_ARC, SPINNER_ARC, SPINNER_RING) {
                    window.paint_path(path, color);
                }
                for angle in [head - SPINNER_ARC, head] {
                    if let Some(path) = disc(polar(center, radius, angle), SPINNER_RING / 2.) {
                        window.paint_path(path, color);
                    }
                }
            })
            .size_full(),
        )
        .with_animation(("launch-spinner", stage.id as usize), Animation::new(Duration::from_secs(1)).repeat().with_max_fps(FRAMES), |el, _| el)
        .into_any_element()
}

fn phases(phase: Phase, theme: &Theme) -> impl IntoElement {
    let current = match phase {
        Phase::Checking => 0,
        Phase::Starting | Phase::Failed => 1,
        Phase::Ready => 2,
    };
    let muted = theme.muted_foreground;
    let step = |ix: usize, label: &'static str| {
        let el = h_flex().gap(px(6.)).flex_shrink_0();
        match ix.cmp(&current) {
            std::cmp::Ordering::Less => el
                .text_color(muted)
                .child(Icon::new(AppIcon::Check).size(px(13.)).text_color(tint_ink(good_color(), theme)))
                .child(label),
            std::cmp::Ordering::Equal => {
                let ink = if phase == Phase::Failed { theme.danger } else { theme.foreground };
                el.text_color(ink).font_weight(FontWeight::SEMIBOLD).child(div().size(px(7.)).rounded_full().bg(tone(phase))).child(label)
            }
            std::cmp::Ordering::Greater => el.text_color(muted).child(label),
        }
    };
    let chevron = || Icon::new(AppIcon::CaretRight).size(px(12.)).text_color(muted.opacity(0.6));
    h_flex()
        .flex_shrink_0()
        .h(px(32.))
        .px(px(14.))
        .gap(px(10.))
        .rounded_full()
        .bg(theme.foreground.opacity(0.025))
        .border_1()
        .border_color(hairline(theme))
        .text_size(px(13.))
        .child(step(0, "校验配置"))
        .child(chevron())
        .child(step(1, "启动核心"))
        .child(chevron())
        .child(step(2, "就绪"))
}

fn output_card(stage: Stage, lines: &[Arc<Line>], theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let all_logs = h_flex()
        .id("launch-logs")
        .test_support()
        .role(Role::Button)
        .aria_label("全部日志")
        .gap_1()
        .px_2()
        .py_1()
        .rounded(px(CHIP_RADIUS))
        .text_sm()
        .text_color(muted)
        .cursor(LOOK.control_cursor)
        .hover(|s| s.bg(control_hover(theme)).text_color(theme.foreground))
        .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Logs, window, cx)))
        .child("全部日志")
        .child(Icon::new(AppIcon::CaretRight).size(px(13.)));
    let header = h_flex()
        .h(px(50.))
        .pl(px(18.))
        .pr(px(12.))
        .gap(px(10.))
        .child(halo_dot(tone(stage.phase)))
        .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("启动输出"))
        .child(all_logs);
    let body = v_flex()
        .h(px(ROW_HEIGHT * TICKER_LINES as f32 + 2. * ROW_INSET))
        .p(px(ROW_INSET))
        .overflow_hidden()
        .text_size(px(12.5))
        .font_family(theme.mono_font_family.clone())
        .when(lines.is_empty(), |el| {
            el.justify_center().items_center().font_family(theme.font_family.clone()).text_sm().text_color(muted).child("暂无输出")
        })
        .children(lines.iter().enumerate().map(|(ix, line)| row(stage.id, line, lines.len() - 1 - ix, theme)));
    card(theme)
        .p_0()
        .gap_0()
        .overflow_hidden()
        .child(header)
        .child(div().h(px(1.)).bg(hairline(theme)))
        .child(body)
}

fn row(launch: u64, line: &Line, age: usize, theme: &Theme) -> impl IntoElement {
    let fade = AGE_OPACITY[age.min(TICKER_LINES - 1)];
    let alert = match line.level {
        Level::Warn => Some(fair_color()),
        Level::Error | Level::Fatal => Some(bad_color()),
        _ => None,
    };
    let (fill, ink, time_ink, dot) = match alert {
        Some(color) => {
            let ink = tint_ink(color, theme);
            (Some(color.opacity(if theme.is_dark() { 0.14 } else { 0.07 })), ink, ink, color)
        }
        None => {
            let fill = (age == 0).then(|| theme.foreground.opacity(if theme.is_dark() { 0.06 } else { 0.035 }));
            let dot = if matches!(line.level, Level::Trace | Level::Debug) { theme.muted_foreground.opacity(0.5) } else { accent_color().opacity(fade) };
            (fill, theme.foreground.opacity(fade), theme.muted_foreground, dot)
        }
    };
    let time = line.elapsed.map(|s| format!("+{s}s")).unwrap_or_default();
    h_flex()
        .relative()
        .flex_shrink_0()
        .h(px(ROW_HEIGHT))
        .px(px(12.))
        .gap(px(10.))
        .rounded(px(CONTROL_RADIUS))
        .when_some(fill, |el, fill| el.bg(fill))
        .child(div().flex_shrink_0().w(px(32.)).text_right().font_features(tabular()).text_color(time_ink).child(time))
        .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(dot))
        .child(div().flex_1().min_w_0().truncate().text_color(ink).child(SharedString::from(line.text.to_string())))
        .with_animation(SharedString::from(format!("launch-line-{launch}-{}", line.seq)), Animation::new(LINE_ENTER).with_easing(ease_out), |el, t| {
            el.top(px(8. * (1. - t))).opacity(t)
        })
}

fn polar(center: Point<Pixels>, radius: f32, angle: f32) -> Point<Pixels> {
    let radians = angle.to_radians();
    point(center.x + px(radius * radians.sin()), center.y - px(radius * radians.cos()))
}

fn arc(center: Point<Pixels>, radius: f32, from: f32, sweep: f32, width: f32) -> Option<gpui_kit::Path> {
    let steps = (sweep / 6.).ceil().max(1.) as usize;
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(polar(center, radius, from));
    for i in 1..=steps {
        path.line_to(polar(center, radius, from + sweep * i as f32 / steps as f32));
    }
    path.build().ok()
}

fn disc(center: Point<Pixels>, radius: f32) -> Option<gpui_kit::Path> {
    let mut path = PathBuilder::fill();
    let radii = point(px(radius), px(radius));
    path.move_to(polar(center, radius, 0.));
    path.arc_to(radii, px(0.), false, true, polar(center, radius, 180.));
    path.arc_to(radii, px(0.), false, true, polar(center, radius, 0.));
    path.close();
    path.build().ok()
}

pub fn entering<E: Styled + IntoElement + 'static>(card: E, launch: Option<u64>, index: usize) -> AnyElement {
    let Some(launch) = launch else { return card.into_any_element() };
    let total = ENTER_DELAY * index as f32 + ENTER_MS;
    card.with_animation(
        SharedString::from(format!("launch-enter-{launch}-{index}")),
        Animation::new(Duration::from_secs_f32(total / 1000.)),
        move |el, t| {
            let p = ease_out(((t * total - ENTER_DELAY * index as f32) / ENTER_MS).clamp(0., 1.));
            el.relative().top(px(ENTER_RISE * (1. - p))).opacity(p)
        },
    )
    .into_any_element()
}

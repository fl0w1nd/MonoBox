use std::time::Duration;

use app_state::core::Modes;
use app_state::dashboard::{GAP, WIDE};
use app_state::events::{Problems, Switch};
use app_state::proxy_switch::SystemProxyStatus;
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::Spring;
use gpui_kit::base::motion::spring;
use gpui_kit::component::{ActiveTheme, Icon, Theme, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, App, BoxShadow, ElementId, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString, SpringAnimation, Stateful,
    StatefulInteractiveElement, Styled, Window, Div, div, px, relative,
};

use super::dashboard::section;
use super::motion::ui_spring;
use super::picker::{Picker, PickerItem, field};
use super::widgets::{
    CONTROL_RADIUS, TabFocus, TactileSwitch, accent_color, accent_ink, bad_color, bad_ink, blend, card, fair_color, fair_ink, focus_ring, glide, layer, node_background, secondary_ink, switch_track,
    tab_key, text_width, tooltip,
};
use crate::assets::AppIcon;
use crate::model::Model;

pub(super) const BAR_HEIGHT: f32 = 54.;
const HERO_HEIGHT: f32 = 92.;
const MODE_HEIGHT: f32 = 48.;
const MODE_GAP: f32 = 10.;
const MODE_INSET: f32 = 22.;
const MODE_PAD: f32 = 12.;
const MODE_PICKER: f32 = 240.;

pub(super) fn bar_height(m: &Model, width: f32) -> f32 {
    let modes = m.runtime.modes.as_ref().map_or(0, |modes| modes.list.len());
    if modes == 0 || width >= WIDE { BAR_HEIGHT } else { BAR_HEIGHT + MODE_GAP + MODE_HEIGHT }
}

pub(super) fn visible(m: &Model) -> bool {
    m.connected() || !m.events.problems(Switch::SystemProxy).is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Off,
    On,
    Waiting,
    Failed,
}

impl Tone {
    fn ink(self, theme: &Theme) -> Hsla {
        match self {
            Tone::Off => theme.muted_foreground,
            Tone::On => accent_ink(theme),
            Tone::Waiting => fair_ink(theme),
            Tone::Failed => bad_ink(theme),
        }
    }
}

struct Toggle {
    id: &'static str,
    icon: AppIcon,
    name: &'static str,
    tone: Tone,
    status: &'static str,
    compact_status: Option<&'static str>,
    problems: Problems,
    switch: Option<TactileSwitch>,
}

impl Toggle {
    fn label(&self) -> SharedString {
        match (self.problems.note(), self.problems.detail()) {
            (Some(note), Some(detail)) => format!("{} · {note}：{detail}", self.name).into(),
            _ => self.name.into(),
        }
    }

    fn note(&self) -> Option<&'static str> {
        self.problems.note()
    }
}

fn proxy_toggle(model: &Entity<Model>, m: &Model, connected: bool) -> Toggle {
    let problems = m.events.problems(Switch::SystemProxy);
    let status = m.system_proxy_status();
    let tone = match status {
        _ if problems.failed() => Tone::Failed,
        _ if !problems.is_empty() => Tone::Waiting,
        SystemProxyStatus::Off => Tone::Off,
        SystemProxyStatus::Applied => Tone::On,
        SystemProxyStatus::Waiting => Tone::Waiting,
    };
    let switch = connected.then(|| {
        let model = model.clone();
        TactileSwitch::new("system-proxy")
            .checked(m.system_proxy_on())
            .accessibility_label("系统代理")
            .on_click(move |on: &bool, _, cx| model.update(cx, |m, cx| m.set_system_proxy(*on, cx)))
    });
    let status = match status {
        SystemProxyStatus::Off => "未开启",
        SystemProxyStatus::Waiting => "等待接管",
        SystemProxyStatus::Applied => "已开启",
    };
    Toggle { id: "system-proxy-card", icon: AppIcon::Globe, name: "系统代理", tone, status, compact_status: None, problems, switch }
}

fn tun_toggle(model: &Entity<Model>, m: &Model) -> Toggle {
    let on = m.tun_on();
    let up = m.running_tun().is_some();
    let problems = m.events.problems(Switch::Tun);
    let tone = match (on, up) {
        _ if problems.failed() => Tone::Failed,
        (false, _) => Tone::Off,
        (true, true) => Tone::On,
        (true, false) => Tone::Waiting,
    };
    let status = match (on, up) {
        (false, _) => "未开启",
        (true, false) => "启动中",
        (true, true) => "已接管",
    };
    let model = model.clone();
    let switch = TactileSwitch::new("tun").checked(on).accessibility_label("虚拟网卡").on_click(move |on: &bool, _, cx| model.update(cx, |m, cx| m.set_tun(*on, cx)));
    Toggle { id: "tun-card", icon: AppIcon::Shield, name: "虚拟网卡", tone, status, compact_status: (on && up).then_some("已接管"), problems, switch: Some(switch) }
}

fn toggle_shell(toggle: &Toggle, theme: &Theme) -> Stateful<Div> {
    let problems = toggle.problems.detail();
    card(theme)
        .id(toggle.id)
        .role(if toggle.switch.is_some() { Role::Group } else { Role::Status })
        .aria_label(toggle.label())
        .flex_row()
        .items_center()
        .when_some(problems, |el, detail| el.tooltip(tooltip(detail)))
}

#[derive(IntoElement)]
pub(super) struct Controls {
    pub model: Entity<Model>,
    pub running: bool,
    pub width: f32,
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

impl RenderOnce for Controls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { model, running, width } = self;
        if !model.read(cx).connected() {
            let theme = cx.theme().clone();
            let proxy = proxy_toggle(&model, model.read(cx), false);
            let card = toggle_card(proxy, 0., HERO_HEIGHT, width, &theme, window, cx);
            return div().id("controls").flex_shrink_0().w_full().h(px(HERO_HEIGHT)).child(card);
        }
        let live = running.then(|| model.read(cx).runtime.modes.clone()).flatten().filter(|modes| !modes.list.is_empty());
        let kept = window.use_keyed_state("control-modes", cx, |_, _| None::<Modes>);
        if live.is_some() && *kept.read(cx) != live {
            kept.update(cx, |kept, _| kept.clone_from(&live));
        }
        let modes = kept.read(cx).clone();
        let mode_focus = window.use_keyed_state("control-mode-focus", cx, |_, _| TabFocus::default());
        let motion = Spring::new(Duration::from_millis(460)).with_damping(0.86);
        let fold = spring("controls-fold", if running { 1_f32 } else { 0. }, motion, window, cx);
        let open = spring("controls-modes", if live.is_some() { 1_f32 } else { 0. }, motion, window, cx);
        let theme = cx.theme().clone();

        let line = spring("controls-line", if width >= WIDE { 1_f32 } else { 0. }, motion, window, cx).clamp(0., 1.);
        let gap = GAP;
        let height = lerp(HERO_HEIGHT, BAR_HEIGHT, fold);
        let mode_width = lerp(width, (width - GAP) / 2., line);
        let room = if width >= WIDE { (width - GAP) / 2. } else { width } - MODE_INSET;
        let shift = (width + GAP) / 2. * open * line;
        let below = (MODE_HEIGHT + MODE_GAP) * open.max(0.) * (1. - line);
        let card_width = (width - shift - gap) / 2.;

        let (proxy, tun) = {
            let m = model.read(cx);
            (proxy_toggle(&model, m, true), tun_toggle(&model, m))
        };
        let proxy = toggle_card(proxy, fold, height, card_width, &theme, window, cx);
        let tun = toggle_card(tun, fold, height, card_width, &theme, window, cx);
        let mode = modes.filter(|_| open > 0.01).map(|modes| {
            let card = mode_card(&model, model.read(cx), &modes, mode_focus.read(cx), room, &theme, window, cx);
            let top = lerp(height - MODE_HEIGHT, height + MODE_GAP, open) * (1. - line);
            div()
                .absolute()
                .left_0()
                .top(px(top))
                .w(px(mode_width))
                .h(px(lerp(MODE_HEIGHT, height, line)))
                .child(card)
        });
        div()
            .id("controls")
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(px(height + below))
            .children(mode)
            .child(div().absolute().top_0().left(px(shift)).w(px(card_width)).h(px(height)).child(proxy))
            .child(div().absolute().top_0().left(px(shift + card_width + gap)).w(px(card_width)).h(px(height)).child(tun))
    }
}

fn toggle_card(toggle: Toggle, fold: f32, height: f32, width: f32, theme: &Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let t = fold.clamp(0., 1.);
    let lit = toggle.tone == Tone::On;
    let (well, ink) = match toggle.tone {
        Tone::Off => (layer(theme.background, node_background(theme)), layer(theme.background, secondary_ink(theme))),
        Tone::On => (accent_color(), gpui_kit::white()),
        Tone::Waiting if toggle.note().is_none() => (blend(theme.background, accent_color(), 0.5), gpui_kit::white()),
        Tone::Waiting => (fair_color().opacity(0.18), fair_ink(theme)),
        Tone::Failed => (bad_color().opacity(0.14), bad_ink(theme)),
    };
    let well = glide(ElementId::from((ElementId::from(toggle.id), if theme.is_dark() { "well-dark" } else { "well" })), well, window, cx);
    let ink = glide(ElementId::from((ElementId::from(toggle.id), if theme.is_dark() { "ink-dark" } else { "ink" })), ink, window, cx);
    let bounce = Spring::new(Duration::from_millis(340)).with_damping(0.5);
    let pop = spring((toggle.id, "pop"), if lit { 1_f32 } else { 0. }, bounce, window, cx);

    let pad = lerp(20., 12., fold);
    let disc = lerp(46., 32., fold);
    let icon = lerp(21., 16., fold) + 1.5 * pop;
    let text = pad + disc + lerp(14., 10., fold);
    let size = lerp(15., 13., fold);
    let name_width = text_width(toggle.name, 13., FontWeight::SEMIBOLD, window);
    let middle = height / 2.;
    let note = toggle.note();
    let (weight, note_ink) = if note.is_some() { (FontWeight::MEDIUM, toggle.tone.ink(theme)) } else { (FontWeight::NORMAL, theme.muted_foreground) };
    let hero_note = note.unwrap_or(toggle.status);
    let bar_note = note.or(toggle.compact_status);
    let (hero_fade, bar_fade) = ((1. - t / 0.4).clamp(0., 1.), ((t - 0.65) / 0.35).clamp(0., 1.));
    let line = |top: f32| div().absolute().top(px(top)).h(px(20.)).line_height(px(20.)).truncate();

    toggle_shell(&toggle, theme)
        .relative()
        .size_full()
        .p_0()
        .child(
            div()
                .absolute()
                .left(px(pad))
                .top(px(middle - disc / 2.))
                .size(px(disc))
                .rounded_full()
                .bg(well)
                .flex()
                .items_center()
                .justify_center()
                .text_color(ink)
                .child(Icon::new(toggle.icon).size(px(icon))),
        )
        .child(line(middle - lerp(20.5, 10., fold)).left(px(text)).text_size(px(size)).font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(toggle.name))
        .when(hero_fade > 0., |el| {
            el.child(line(middle + 1.5).left(px(text)).text_size(px(12.5)).font_weight(weight).text_color(note_ink).opacity(hero_fade).child(hero_note))
        })
        .children(bar_note.filter(|_| bar_fade > 0.).map(|note| {
            let left = text + name_width + 8.;
            line(middle - 10.).left(px(left)).max_w(px((width - left - 18. - switch_track(true).0).max(0.))).text_size(px(12.)).font_weight(weight).text_color(note_ink).opacity(bar_fade).child(note)
        }))
        .children(toggle.switch.map(|switch| div().absolute().right(px(lerp(20., 14., fold))).top(px(middle - switch_track(true).1 / 2.)).child(switch.large())))
}

#[allow(clippy::too_many_arguments)]
fn mode_card(model: &Entity<Model>, m: &Model, modes: &Modes, focus: &TabFocus, room: f32, theme: &Theme, window: &Window, cx: &App) -> Stateful<Div> {
    let shell = card(theme).id("mode-card").role(Role::Group).aria_label("出站模式").size_full();
    let count = modes.list.len();
    let widest = modes.list.iter().map(|mode| text_width(mode, 13., FontWeight::SEMIBOLD, window)).fold(0., f32::max);
    if (widest + 2. * MODE_PAD) * count as f32 > room {
        return shell.flex_row().items_center().justify_between().px(px(14.)).py_0().gap(px(12.)).child(section("出站模式", theme).flex_shrink_0()).child(mode_picker(model, m, modes));
    }
    let dark = theme.is_dark();
    let (session, shown) = (m.runtime.session, m.picks.mode(modes));
    let selected = modes.list.iter().position(|mode| mode == shown);
    let focus = focus.handles(count, selected.unwrap_or(0), cx);
    let (ring, ink, quiet) = (theme.ring, theme.foreground, theme.muted_foreground);
    let track = if dark { gpui_kit::black().opacity(0.22) } else { gpui_kit::black().opacity(0.05) };
    let pill: Hsla = if dark { gpui_kit::rgb(0x4b4e53).into() } else { gpui_kit::white() };
    let share = 1. / count as f32;
    let shadow = vec![
        BoxShadow::new(px(0.), px(0.), gpui_kit::black().opacity(0.05)).spread_radius(px(0.5)),
        BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.10)).blur_radius(px(3.)),
    ];
    let buttons = modes.list.iter().enumerate().map(|(i, mode)| {
        let current = Some(i) == selected;
        let (model, value) = (model.clone(), mode.clone());
        let (key_model, list, keys) = (model.clone(), modes.list.clone(), focus.clone());
        h_flex()
            .id(("mode", i))
            .test_support()
            .track_focus(&focus[i])
            .focus_visible(move |s| s.shadow(focus_ring(ring)))
            .on_key_down(move |event, window, cx| {
                let Some(next) = tab_key(&event.keystroke.key, i, count, false) else { return };
                cx.stop_propagation();
                if next == i {
                    return;
                }
                window.focus(&keys[next], cx);
                key_model.update(cx, |m, cx| m.set_mode(session, &list[next], cx));
            })
            .role(Role::Tab)
            .aria_label(SharedString::from(mode.clone()))
            .aria_selected(current)
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .h_full()
            .px(px(MODE_PAD - 1.))
            .justify_center()
            .rounded(px(CONTROL_RADIUS))
            .text_size(px(13.))
            .when(current, |el| el.font_weight(FontWeight::SEMIBOLD))
            .when(!current, |el| el.cursor_pointer().hover(move |s| s.text_color(ink)).on_click(move |_, _, cx| model.update(cx, |m, cx| m.set_mode(session, &value, cx))))
            .child(div().min_w_0().truncate().child(mode.clone()))
            .with_spring(("mode-ink", i), SpringAnimation::new(ui_spring()).to(if current { 1_f32 } else { 0. }), move |el, v| el.text_color(blend(quiet, ink, v)))
    });
    shell.p(px(8.)).child(
        h_flex()
            .id("modes")
            .role(Role::TabList)
            .aria_label("出站模式")
            .relative()
            .size_full()
            .p(px(2.))
            .rounded(px(CONTROL_RADIUS + 2.))
            .bg(track)
            .children(selected.map(|selected| {
                div().absolute().inset(px(2.)).child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(relative(share))
                        .rounded(px(CONTROL_RADIUS))
                        .bg(pill)
                        .shadow(shadow)
                        .with_spring("mode-pill", SpringAnimation::new(ui_spring()).to(selected as f32), move |el, v| el.left(relative(v.clamp(0., (count - 1) as f32) * share))),
                )
            }))
            .children(buttons),
    )
}

fn mode_picker(model: &Entity<Model>, m: &Model, modes: &Modes) -> Div {
    let (model, session) = (model.clone(), m.runtime.session);
    let current = SharedString::from(m.picks.mode(modes).to_owned());
    let label = current.clone();
    div().min_w_0().w(px(MODE_PICKER)).child(
        Picker::new(
            "mode-picker",
            move |open, cx| field("出站模式", AppIcon::Route, label, open, cx).into_any_element(),
            move |mode, _, cx| model.update(cx, |m, cx| m.set_mode(session, mode, cx)),
        )
        .width(px(MODE_PICKER))
        .selected(Some(current))
        .items(modes.list.iter().map(|mode| PickerItem::new(mode.clone()))),
    )
}

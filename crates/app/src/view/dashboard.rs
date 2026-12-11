use std::collections::VecDeque;

use app_state::core::connections::TopBy;
use app_state::core::{Group, Item, Modes, Provider, Rate, SessionId, Snapshot};
use app_state::dashboard::{self, Card, GAP, STACKED_GROUPS, WIDE};
use app_state::events::{Problems, Switch};
use app_state::profiles::{FileMetadata, Profile};
use app_state::proxy_switch::SystemProxyStatus;
use app_state::subscription::{Standing, SubscriptionInfo};
use app_state::{format, process};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, Font, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, TextRun, Window, div, px, relative,
};

use super::MainView;
use super::picker::{Picker, PickerItem};
use super::widgets::{
    ALERT_HEIGHT, CARD_RADIUS, CHIP_RADIUS, CONTROL_RADIUS, HEADING_WEIGHT, Pressable, RingRoom, TILE_RADIUS, TabFocus, TabStrip, TabStyle, TactileSwitch, accent_color, alert_fill, bad_color, card,
    centered_top, control_hover, control_press, copy, copy_icon, count_badge, down_color, fair_color, focus_halo, good_color, heading_ink, icon_ink,
    inset_background, node_background, quiet_ink, quiet_button, raised_background, raised_shadow, rate_chart, secondary_ink, tab_key, tabular, tile, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;
use helper_api::proto::CoreState;

pub(super) const PAD: f32 = 18.;
pub(super) const HEADER: f32 = 24.;
pub(super) const HEADER_GAP: f32 = 12.;
const TOP_PAD: f32 = 16.;
const TOP_ROW: (f32, f32) = (36., 7.);
const STACKED_TOP_ROW: (f32, f32) = (28., 6.);
const GROUP_ROW_HEIGHT: f32 = 52.;
const GROUP_ROW_GAP: f32 = 8.;
const STACKED_GROUP_WIDTH: f32 = 168.;
const CONTROL_HEIGHT: f32 = 54.;
const HERO_HEIGHT: f32 = 92.;
const HERO_GAP: f32 = 14.;
const CONTROL_GAP: f32 = 12.;
const WRAPPED_CONTROL_HEIGHT: f32 = 50.;
const WRAPPED_MODE_HEIGHT: f32 = 48.;
const WRAPPED_GAP: f32 = 10.;
const MODE_SHARE: f32 = 1.45;
const MODES_IN_ROW: usize = 3;
const MODE_GAP: f32 = 6.;
const MODE_MIN_WIDTH: f32 = 84.;
const TICK_WIDTH: f32 = 5.;
const TICK_PITCH: f32 = 10.;
const TICKS: (f32, f32) = (24., 44.);
const LEGEND_COLUMNS: usize = 4;
const PROTOCOL_SHADES: [u32; LEGEND_COLUMNS] = [0x497ce0, 0x87a8ed, 0xb2c9f6, 0xd9e5fc];
const PROTOCOL_DARK_ALPHAS: [f32; LEGEND_COLUMNS] = [1., 0.7, 0.45, 0.28];
const CORE_MEMORY: u32 = 0x87a8ed;
const STATIC: &str = "\u{0}static";
const STATIC_NAME: &str = "静态节点";
const UNLIMITED: &str = "不限";
const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Process, "进程")];

pub struct Ui<'a> {
    pub width: f32,
    pub top_by: TopBy,
    pub groups_scroll: &'a ScrollHandle,
    pub provider: Option<&'a SharedString>,
    pub lan_address: Option<&'a SharedString>,
    pub mode_focus: &'a TabFocus,
}

struct Ruler<'a> {
    window: &'a Window,
    font: Font,
}

impl Ruler<'_> {
    fn widest<S: AsRef<str>>(&self, texts: impl IntoIterator<Item = S>, size: f32, weight: FontWeight) -> f32 {
        let mut font = self.font.clone();
        font.weight = weight;
        font.features = tabular();
        let widest = texts
            .into_iter()
            .map(|text| {
                let text = text.as_ref();
                let run = TextRun { len: text.len(), font: font.clone(), color: gpui_kit::black(), background_color: None, underline: None, strikethrough: None };
                f32::from(self.window.text_system().shape_line(SharedString::from(text.to_owned()), px(size), &[run], None).width)
            })
            .fold(0., f32::max);
        // GPUI rounds explicit lengths to the nearest device pixel, which can round a text column down.
        let scale = self.window.scale_factor();
        (widest * scale).ceil() / scale
    }
}

fn grow<E: Styled>(mut el: E, share: f32) -> E {
    el.style().flex_grow = Some(share);
    el.style().flex_shrink = Some(1.);
    el.style().flex_basis = Some(relative(0.).into());
    el.min_w_0()
}

pub(super) fn title(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().min_w_0().text_size(px(13.5)).font_weight(HEADING_WEIGHT).text_color(heading_ink(theme)).truncate().child(text.into())
}

pub(super) fn glyph(icon: impl Into<Icon>, size: f32, color: Hsla) -> Div {
    div().flex_shrink_0().text_color(color).child(Icon::new(icon).size(px(size)))
}

fn caption(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().text_size(px(11.5)).text_color(theme.muted_foreground).font_features(tabular()).truncate().child(text.into())
}

fn figure(text: &str, size: f32, unit: f32, theme: &Theme) -> Div {
    let (value, suffix) = text.split_once(' ').unwrap_or((text, ""));
    h_flex()
        .flex_shrink_0()
        .items_baseline()
        .gap(px(4.))
        .child(div().text_size(px(size)).line_height(px(size * 1.15)).font_weight(FontWeight::BOLD).font_features(tabular()).child(value.to_owned()))
        .when(!suffix.is_empty(), |el| {
            el.child(div().text_size(px(unit)).font_weight(FontWeight::MEDIUM).text_color(quiet_ink(theme)).child(suffix.to_owned()))
        })
}

pub fn controls(model: &Entity<Model>, m: &Model, running: bool, width: f32, focus: &TabFocus, theme: &Theme, cx: &App) -> Option<AnyElement> {
    if !m.connected() {
        return (!m.events.problems(Switch::SystemProxy).is_empty())
            .then(|| h_flex().flex_shrink_0().child(hero_card(proxy_toggle(model, m, false), theme).flex_1()).into_any_element());
    }
    if !running {
        return Some(
            h_flex()
                .flex_shrink_0()
                .gap(px(HERO_GAP))
                .child(hero_card(proxy_toggle(model, m, true), theme).flex_1())
                .child(hero_card(tun_toggle(model, m), theme).flex_1())
                .into_any_element(),
        );
    }
    let row = |height: f32, gap: f32| h_flex().flex_shrink_0().h(px(height)).gap(px(gap));
    let modes = m.runtime.modes.as_ref().filter(|modes| !modes.list.is_empty());
    Some(match modes {
        None => row(CONTROL_HEIGHT, CONTROL_GAP)
            .child(compact_card(proxy_toggle(model, m, true), theme).flex_1())
            .child(compact_card(tun_toggle(model, m), theme).flex_1())
            .into_any_element(),
        Some(modes) if width >= WIDE && modes.list.len() <= MODES_IN_ROW => row(CONTROL_HEIGHT, CONTROL_GAP)
            .child(grow(mode_card(model, m.runtime.session, modes, false, focus, theme, cx), MODE_SHARE))
            .child(grow(compact_card(proxy_toggle(model, m, true), theme), 1.))
            .child(grow(compact_card(tun_toggle(model, m), theme), 1.))
            .into_any_element(),
        Some(modes) => v_flex()
            .flex_shrink_0()
            .gap(px(WRAPPED_GAP))
            .child(
                row(WRAPPED_CONTROL_HEIGHT, WRAPPED_GAP)
                    .child(compact_card(proxy_toggle(model, m, true), theme).flex_1())
                    .child(compact_card(tun_toggle(model, m), theme).flex_1()),
            )
            .child(div().flex_shrink_0().h(px(WRAPPED_MODE_HEIGHT)).child(mode_card(model, m.runtime.session, modes, true, focus, theme, cx)))
            .into_any_element(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Off,
    On,
    Waiting,
    Failed,
}

impl Tone {
    fn color(self, theme: &Theme) -> Hsla {
        match self {
            Tone::Off => icon_ink(theme),
            Tone::On => accent_color(),
            Tone::Waiting => fair_color(),
            Tone::Failed => bad_color(),
        }
    }

    fn ink(self, theme: &Theme) -> Hsla {
        match self {
            Tone::Off => theme.muted_foreground,
            Tone::On => accent_color(),
            Tone::Waiting => amber_ink(theme).0,
            Tone::Failed => red_ink(theme).0,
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
    let tooltip = toggle.problems.detail();
    card(theme)
        .id(toggle.id)
        .role(if toggle.switch.is_some() { Role::Group } else { Role::Status })
        .aria_label(toggle.label())
        .flex_row()
        .items_center()
        .when_some(tooltip, |el, detail| el.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx)))
}

fn compact_card(toggle: Toggle, theme: &Theme) -> Stateful<Div> {
    let note = match toggle.note() {
        Some(note) => Some(div().font_weight(FontWeight::MEDIUM).text_color(toggle.tone.ink(theme)).child(note)),
        None => toggle.compact_status.map(|status| div().text_color(theme.muted_foreground).child(status)),
    };
    toggle_shell(&toggle, theme)
        .h_full()
        .rounded_full()
        .px(px(16.))
        .py_0()
        .gap(px(10.))
        .child(glyph(toggle.icon, 16., toggle.tone.color(theme)))
        .child(div().flex_shrink_0().text_size(px(13.5)).font_weight(HEADING_WEIGHT).text_color(heading_ink(theme)).child(toggle.name))
        .child(div().flex_1().min_w_0().text_size(px(12.)).truncate().children(note))
        .children(toggle.switch)
}

fn hero_card(toggle: Toggle, theme: &Theme) -> Stateful<Div> {
    let dark = theme.is_dark();
    let well = match toggle.tone {
        Tone::Off if dark => gpui_kit::white().opacity(0.06),
        Tone::Off => node_background(theme),
        Tone::On => accent_color().opacity(0.10),
        Tone::Waiting => fair_color().opacity(0.12),
        Tone::Failed => bad_color().opacity(0.10),
    };
    let glyph_ink = if toggle.tone == Tone::Off { secondary_ink(theme) } else { toggle.tone.color(theme) };
    let (status, weight) = match toggle.note() {
        Some(note) => (note, FontWeight::MEDIUM),
        None => (toggle.status, FontWeight::NORMAL),
    };
    toggle_shell(&toggle, theme)
        .h(px(HERO_HEIGHT))
        .rounded(px(CARD_RADIUS))
        .px(px(22.))
        .py(px(18.))
        .gap(px(14.))
        .child(
            div()
                .flex_shrink_0()
                .size(px(44.))
                .rounded(px(TILE_RADIUS))
                .bg(well)
                .when(toggle.tone == Tone::Off, |el| el.border_1().border_color(if dark { gpui_kit::white().opacity(0.04) } else { gpui_kit::black().opacity(0.04) }))
                .flex()
                .items_center()
                .justify_center()
                .text_color(glyph_ink)
                .child(Icon::new(toggle.icon).size(px(20.))),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).truncate().child(toggle.name))
                .child(div().text_size(px(12.5)).font_weight(weight).text_color(toggle.tone.ink(theme)).truncate().child(status)),
        )
        .children(toggle.switch.map(TactileSwitch::large))
}

fn mode_icon(mode: &str) -> Icon {
    match mode.to_ascii_lowercase().as_str() {
        "rule" => Icon::new(AppIcon::ListChecks),
        "global" => Icon::new(AppIcon::Globe),
        "direct" => Icon::new(AppIcon::ArrowRight),
        _ => Icon::new(AppIcon::Route),
    }
}

fn mode_card(model: &Entity<Model>, session: Option<SessionId>, modes: &Modes, wrapped: bool, focus: &TabFocus, theme: &Theme, cx: &App) -> Stateful<Div> {
    let count = modes.list.len();
    let focus = focus.handles(count, modes.list.iter().position(|m| *m == modes.current).unwrap_or(0), cx);
    let ring = theme.ring;
    let fill = node_background(theme);
    let (hover, press) = (fill.blend(control_hover(theme)), fill.blend(control_press(theme)));
    let (ink, quiet) = (secondary_ink(theme), icon_ink(theme));
    let buttons = modes.list.iter().enumerate().map(|(i, mode)| {
        let current = *mode == modes.current;
        let (model, value) = (model.clone(), mode.clone());
        let (key_model, list, keys) = (model.clone(), modes.list.clone(), focus.clone());
        h_flex()
            .id(("mode", i))
            .track_focus(&focus[i])
            .focus_visible(move |s| s.shadow(focus_halo(ring)))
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
            .min_w(px(MODE_MIN_WIDTH))
            .h_full()
            .px_2()
            .justify_center()
            .gap(px(6.))
            .rounded_full()
            .text_size(px(13.))
            .map(|el| {
                if current {
                    el.bg(accent_color()).text_color(gpui_kit::white()).font_weight(FontWeight::SEMIBOLD)
                } else {
                    el.bg(fill)
                        .text_color(ink)
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .active(move |s| s.bg(press))
                        .on_click(move |_, _, cx| model.update(cx, |m, cx| m.set_mode(session, &value, cx)))
                }
            })
            .child(div().flex_shrink_0().text_color(if current { gpui_kit::white() } else { quiet }).child(mode_icon(mode).size(px(14.))))
            .child(div().min_w_0().truncate().child(mode.clone()))
    });
    card(theme)
        .id("mode-card")
        .role(Role::Group)
        .aria_label("出站模式")
        .flex_row()
        .items_center()
        .h_full()
        .rounded_full()
        .px(px(7.))
        .py(px(if wrapped { 6. } else { 7. }))
        .gap(px(MODE_GAP))
        .child(
            h_flex()
                .flex_shrink_0()
                .pl(px(6.))
                .pr(px(4.))
                .gap(px(6.))
                .text_color(quiet)
                .child(Icon::new(AppIcon::Route).size(px(14.)))
                .child(div().text_size(px(12.5)).child(if wrapped { "出站模式" } else { "出站" })),
        )
        .child(
            h_flex()
                .id("modes")
                .role(Role::TabList)
                .aria_label("出站模式")
                .flex_1()
                .min_w_0()
                .h_full()
                .gap(px(4.))
                .overflow_x_scroll()
                .children(buttons),
        )
}

pub fn dashboard(model: &Entity<Model>, m: &Model, ui: Ui, theme: &Theme, window: &Window, cx: &Context<MainView>) -> AnyElement {
    let ruler = Ruler { window, font: window.text_style().font() };
    let (traffic, history) = m.current_metrics().map_or((None, VecDeque::new()), |s| (s.traffic, s.history.clone()));
    let rows = dashboard::rows(&m.runtime, traffic.as_ref(), m.card_profile().is_some(), ui.width);
    let wide = ui.width >= WIDE;
    let entering = m.launch_entering();
    let mut index = 0;
    let render = |which: Card, width: f32, height: f32, stacked: bool| -> Option<Stateful<Div>> {
        Some(match which {
            Card::Upload => {
                let t = traffic?;
                rate_card("upload", "upload-chart", AppIcon::ArrowUp, up_color(theme), "上传", t.up, t.up_total, |r| r.up, &history, theme)
            }
            Card::Download => {
                let t = traffic?;
                rate_card("download", "download-chart", AppIcon::ArrowDown, down_color(), "下载", t.down, t.down_total, |r| r.down, &history, theme)
            }
            Card::ServiceStatus => super::service_status::card(model, m, ui.width, theme, cx),
            Card::Groups => groups_card(model, m.runtime.session, &m.runtime.groups, stacked, ui.groups_scroll, theme, cx),
            Card::Lan => lan_card(model, m, m.running_overrides()?, ui.lan_address, theme, cx),
            Card::System => system_card(traffic.map(|t| t.memory), process::resident_memory_bytes(), wide, theme),
            Card::Profile => profile_card(model, m, m.card_profile()?, ui.provider, width, theme, cx),
            Card::Top => top_card(m, ui.top_by, height, stacked, wide, &ruler, theme, cx),
        })
    };
    v_flex()
        .flex_shrink_0()
        .gap(px(GAP))
        .children(rows.into_iter().map(|row| {
            let widths = row.widths(ui.width);
            h_flex().flex_shrink_0().h(px(row.height)).gap(px(GAP)).children(row.columns.iter().zip(widths).map(|((cards, _), width)| {
                let stacked = cards.len() > 1;
                v_flex().flex_shrink_0().w(px(width)).h_full().gap(px(GAP)).children(cards.iter().filter_map(|&which| {
                    let height = match which {
                        Card::Groups if stacked => STACKED_GROUPS,
                        _ if stacked => row.height - STACKED_GROUPS - GAP,
                        _ => row.height,
                    };
                    let card = render(which, width, height, stacked)?.flex_shrink_0().w_full().h(px(height));
                    index += 1;
                    Some(super::launch::entering(card, entering, index - 1))
                }))
            }))
        }))
        .into_any_element()
}

fn amber_ink(theme: &Theme) -> (Hsla, Hsla) {
    if theme.is_dark() { (fair_color(), fair_color().opacity(0.8)) } else { (gpui_kit::rgb(0xb45309).into(), gpui_kit::rgb(0xc2741a).into()) }
}

fn red_ink(theme: &Theme) -> (Hsla, Hsla) {
    if theme.is_dark() { (bad_color(), bad_color().opacity(0.8)) } else { (gpui_kit::rgb(0xc9262c).into(), gpui_kit::rgb(0xb5585b).into()) }
}

pub(super) fn standing_tone(standing: Standing) -> Option<Hsla> {
    match standing {
        Standing::Fine => None,
        Standing::Low => Some(fair_color()),
        Standing::Out => Some(bad_color()),
    }
}

pub(super) fn standing_ink(standing: Standing, theme: &Theme) -> Option<Hsla> {
    match standing {
        Standing::Fine => None,
        Standing::Low => Some(amber_ink(theme).0),
        Standing::Out => Some(red_ink(theme).0),
    }
}

fn open_profile_drawer(model: &Entity<Model>, picked: Option<&SharedString>, cx: &Context<MainView>) -> Button {
    let (model, picked) = (model.clone(), picked.cloned());
    quiet_button("open-profile-drawer", cx)
        .accessibility_label("配置详情")
        .xsmall()
        .mr(px(-4.))
        .icon(Icon::new(AppIcon::CaretRight))
        .on_click(move |_, window, cx| super::profile_drawer::open(model.clone(), picked.clone(), window, cx))
}

fn open_groups(model: &Entity<Model>, session: Option<SessionId>, cx: &Context<MainView>) -> Button {
    let model = model.clone();
    quiet_button("open-proxies", cx)
        .accessibility_label("打开策略组")
        .xsmall()
        .mr(px(-4.))
        .icon(Icon::new(AppIcon::CaretRight))
        .on_click(move |_, window, cx| super::proxies::open_drawer(model.clone(), session, None, window, cx))
}

#[allow(clippy::too_many_arguments)]
fn rate_card(
    id: &'static str,
    chart_id: &'static str,
    icon: AppIcon,
    color: Hsla,
    label: &'static str,
    rate: u64,
    total: u64,
    select: fn(Rate) -> u64,
    history: &VecDeque<Rate>,
    theme: &Theme,
) -> Stateful<Div> {
    let peak = format!("峰值 {}", format::rate(history.iter().copied().map(select).max().unwrap_or(0).max(rate)));
    let header = h_flex()
        .h(px(HEADER))
        .gap_2()
        .child(glyph(icon, 15., color))
        .child(div().flex_shrink_0().text_size(px(13.5)).font_weight(HEADING_WEIGHT).text_color(heading_ink(theme)).child(label))
        .child(div().flex_1())
        .child(caption(peak, theme).flex_shrink_0());
    card(theme)
        .id(id)
        .role(Role::Group)
        .aria_label(label)
        .p_0()
        .gap_0()
        .overflow_hidden()
        .child(
            v_flex()
                .px(px(PAD))
                .pt(px(16.))
                .gap(px(2.))
                .child(header)
                .child(figure(&format::rate(rate), 30., 12.5, theme))
                .child(caption(format!("累计 {}", format::bytes(total)), theme)),
        )
        .child(div().flex_1().min_h_0().w_full().px(px(10.)).pb(px(8.)).child(rate_chart(chart_id, label, color, history, select)))
}

fn group_row(model: &Entity<Model>, session: Option<SessionId>, i: usize, group: &Group, theme: &Theme) -> Stateful<Div> {
    let muted = theme.muted_foreground;
    let (model, tag) = (model.clone(), group.tag.clone());
    let fill = node_background(theme);
    let dot = match group.kind.as_str() {
        "selector" => good_color(),
        "urltest" => accent_color(),
        _ => muted,
    };
    h_flex()
        .id(("overview-group", i))
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{} {}", group.tag, group.selected)))
        .flex_shrink_0()
        .px_3()
        .gap_2()
        .rounded(px(TILE_RADIUS))
        .bg(fill)
        .pressable_row(theme)
        .cursor_pointer()
        .hover(|s| s.bg(fill.blend(control_hover(theme))))
        .active(|s| s.bg(fill.blend(control_press(theme))))
        .on_click(move |_, window, cx| super::proxies::open_drawer(model.clone(), session, Some(tag.clone()), window, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).truncate().child(group.tag.clone()))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(dot))
                        .child(div().min_w_0().text_size(px(12.)).text_color(quiet_ink(theme)).truncate().child(group.selected.clone())),
                ),
        )
        .child(glyph(AppIcon::CaretRight, 14., muted))
}

fn groups_card(
    model: &Entity<Model>,
    session: Option<SessionId>,
    groups: &[Group],
    stacked: bool,
    scroll: &ScrollHandle,
    theme: &Theme,
    cx: &Context<MainView>,
) -> Stateful<Div> {
    let header = h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(glyph(AppIcon::Proxies, 15., icon_ink(theme)))
        .child(title("策略组", theme))
        .child(count_badge(groups.len(), theme).flex_shrink_0())
        .child(div().flex_1())
        .child(open_groups(model, session, cx));
    let list = h_flex()
        .id("overview-groups")
        .role(Role::List)
        .aria_label("策略组列表")
        .flex_1()
        .min_h_0()
        .gap(px(GROUP_ROW_GAP))
        .track_scroll(scroll)
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation());
    let list = if stacked {
        list.overflow_x_scroll().children(groups.iter().enumerate().map(|(i, group)| group_row(model, session, i, group, theme).w(px(STACKED_GROUP_WIDTH)).h_full()))
    } else {
        list.flex_col().items_stretch().overflow_y_scroll().children(groups.iter().enumerate().map(|(i, group)| group_row(model, session, i, group, theme).h(px(GROUP_ROW_HEIGHT))))
    };
    card(theme)
        .id("groups-card")
        .role(Role::Group)
        .aria_label("策略组")
        .px(px(PAD))
        .py(px(if stacked { 12. } else { PAD }))
        .gap(px(if stacked { 8. } else { HEADER_GAP }))
        .child(header)
        .child(list)
}

fn confirm_allow_lan(model: Entity<Model>, on: bool, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title(if on { "是否立即重载配置允许局域网访问？" } else { "是否立即重载配置禁止局域网访问？" })
            .description(
                h_flex()
                    .gap_1p5()
                    .child(div().flex_shrink_0().text_color(fair_color()).child(Icon::new(AppIcon::Warning).size(px(14.))))
                    .child("已有的连接会被中断"),
            )
            .ok_text("确定")
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.set_allow_lan(on, cx));
                true
            })
    });
}

fn address_text(text: impl Into<SharedString>, ink: Hsla) -> Div {
    div()
        .min_w_0()
        .text_size(px(19.))
        .line_height(px(23.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular())
        .text_color(ink)
        .truncate()
        .child(text.into())
}

fn lan_card(model: &Entity<Model>, m: &Model, running: &helper_api::proto::Overrides, picked: Option<&SharedString>, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let muted = theme.muted_foreground;
    let allow_lan = running.allow_lan;
    let toggle = {
        let model = model.clone();
        TactileSwitch::new("dashboard-proxy-lan")
            .checked(allow_lan)
            .accessibility_label("系统代理允许局域网连接")
            .on_click(move |on: &bool, window, cx| confirm_allow_lan(model.clone(), *on, window, cx))
    };
    let port = running.proxy_port as u16;
    let lan = if allow_lan { m.lan_addresses() } else { Vec::new() };
    let shown = dashboard::shown_lan_address(&lan, picked.map(SharedString::as_ref));
    let (note, address): (SharedString, Option<String>) = match shown {
        _ if !allow_lan => ("仅本机".into(), Some(format!("127.0.0.1:{port}"))),
        Some(shown) => (shown.name.clone().into(), Some(format!("{}:{port}", shown.ip))),
        None => ("无局域网地址".into(), None),
    };
    let value = match (&address, shown) {
        (None, _) => address_text("—", muted).into_any_element(),
        (Some(text), Some(shown)) if lan.len() > 1 => {
            let trigger_theme = theme.clone();
            let text = text.clone();
            let view = cx.entity();
            Picker::new(
                "dashboard-lan-address-picker",
                move |_, _| {
                    h_flex()
                        .id("dashboard-lan-address-switch")
                        .role(Role::ComboBox)
                        .aria_label(SharedString::from(format!("局域网地址 {text}")))
                        .min_w_0()
                        .gap_1()
                        .rounded(px(CHIP_RADIUS))
                        .pressable(&trigger_theme)
                        .cursor_pointer()
                        .child(address_text(text.clone(), trigger_theme.foreground))
                        .child(glyph(AppIcon::CaretDown, 13., trigger_theme.muted_foreground))
                        .into_any_element()
                },
                move |ip, _, cx| {
                    view.update(cx, |this, cx| {
                        this.lan_address = Some(ip.clone());
                        cx.notify();
                    })
                },
            )
            .title("局域网地址")
            .width(px(300.))
            .selected(Some(shown.ip.to_string()))
            .items(lan.iter().map(|address| PickerItem::new(address.ip.to_string()).label(format!("{}:{port}", address.ip)).detail(address.name.clone())))
            .into_any_element()
        }
        (Some(text), _) => address_text(text.clone(), theme.foreground).into_any_element(),
    };
    let spoken = SharedString::from(address.clone().unwrap_or_else(|| "—".into()));
    let copy_button = address.map(|address| {
        let fill = inset_background(theme);
        let (hover, press) = (fill.blend(control_hover(theme)), fill.blend(control_press(theme)));
        div()
            .id("dashboard-copy-address")
            .role(Role::Button)
            .aria_label("复制地址")
            .flex_shrink_0()
            .size(px(32.))
            .rounded(px(CONTROL_RADIUS))
            .bg(raised_background(theme))
            .border_1()
            .border_color(super::widgets::control_border(theme))
            .shadow(raised_shadow(theme))
            .flex()
            .items_center()
            .justify_center()
            .text_color(icon_ink(theme))
            .pressable(theme)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(press))
            .child(Icon::new(copy_icon("dashboard-copy-address", cx)).size(px(14.)))
            .on_click(move |_, _, cx| copy("dashboard-copy-address", address.clone(), cx))
    });
    card(theme)
        .id("lan-card")
        .role(Role::Group)
        .aria_label("局域网代理")
        .px(px(20.))
        .py(px(16.))
        .gap_0()
        .justify_between()
        .child(
            h_flex()
                .h(px(HEADER))
                .flex_shrink_0()
                .gap_2()
                .child(glyph(AppIcon::Network, 15., icon_ink(theme)))
                .child(title("局域网代理", theme).flex_1())
                .child(toggle),
        )
        .child(
            h_flex()
                .gap_3()
                .child(
                    v_flex()
                        .id("dashboard-lan-address")
                        .role(Role::Label)
                        .aria_label(note.clone())
                        .aria_value(spoken)
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(value)
                        .child(caption(note, theme)),
                )
                .children(copy_button),
        )
}

fn system_card(core: Option<u64>, app: Option<u64>, wide: bool, theme: &Theme) -> Stateful<Div> {
    let total = (app.is_some() || core.is_some()).then(|| app.unwrap_or(0) + core.unwrap_or(0));
    let core_color: Hsla = gpui_kit::rgb(CORE_MEMORY).into();
    let segment = |bytes: Option<u64>, color: Hsla| {
        bytes.filter(|&b| b > 0).map(|b| {
            let mut el = div().h_full().rounded_full().bg(color);
            el.style().flex_grow = Some(b as f32);
            el.style().flex_basis = Some(relative(0.).into());
            el
        })
    };
    let legend = |color: Hsla, label: &'static str, bytes: Option<u64>| {
        h_flex()
            .min_w_0()
            .gap(px(6.))
            .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(color))
            .child(div().flex_shrink_0().text_size(px(12.)).text_color(icon_ink(theme)).child(label))
            .child(div().min_w_0().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).truncate().child(bytes.map_or_else(|| "—".to_owned(), format::bytes)))
    };
    card(theme)
        .id("system-card")
        .role(Role::Group)
        .aria_label("系统信息")
        .px(px(20.))
        .py(px(16.))
        .gap_0()
        .justify_between()
        .child(
            h_flex()
                .h(px(HEADER))
                .flex_shrink_0()
                .gap_2()
                .child(glyph(AppIcon::Cpu, 15., icon_ink(theme)))
                .child(title("系统信息", theme))
                .child(div().flex_1())
                .child(figure(&total.map_or_else(|| "—".to_owned(), format::bytes), 18., 12., theme)),
        )
        .child(
            h_flex()
                .h(px(6.))
                .w_full()
                .gap(px(2.))
                .rounded_full()
                .overflow_hidden()
                .bg(node_background(theme))
                .children(segment(app, accent_color()))
                .children(segment(core, core_color)),
        )
        .child(
            h_flex()
                .gap(px(18.))
                .child(legend(accent_color(), if wide { "应用内存" } else { "应用" }, app))
                .child(legend(core_color, if wide { "核心内存" } else { "核心" }, core)),
        )
}

pub(super) fn failure_strip(id: &'static str, title: impl Into<SharedString>, error: impl Into<SharedString>, theme: &Theme) -> Stateful<Div> {
    let (ink, quiet) = red_ink(theme);
    let (title, error): (SharedString, SharedString) = (title.into(), error.into());
    tile(theme)
        .id(id)
        .role(Role::Status)
        .aria_label(title.clone())
        .aria_description(error.clone())
        .bg(alert_fill(bad_color()))
        .border_1()
        .border_color(bad_color().opacity(if theme.is_dark() { 0.28 } else { 0.20 }))
        .flex_shrink_0()
        .h(px(28.))
        .px(px(11.))
        .flex()
        .items_center()
        .gap_2()
        .child(glyph(AppIcon::Warning, 13., bad_color()))
        .child(div().flex_shrink_0().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(ink).child(title))
        .child(div().flex_1().min_w_0().text_size(px(11.)).text_color(quiet).truncate().child(error))
}

pub(super) fn placeholder(text: &'static str, theme: &Theme) -> Div {
    div().flex_1().min_h_0().flex().items_center().justify_center().text_xs().text_color(theme.muted_foreground).child(text)
}

pub(super) enum Source<'a> {
    Provider(&'a Provider),
    Static(Vec<&'a Item>),
}

pub(super) fn sources(runtime: &Snapshot) -> Vec<Source<'_>> {
    let statics = runtime.static_nodes();
    let mut sources: Vec<Source> = runtime.providers.iter().map(Source::Provider).collect();
    if !statics.is_empty() || sources.is_empty() {
        sources.push(Source::Static(statics));
    }
    sources
}

pub(super) fn picked_source(sources: &[Source], picked: Option<&SharedString>, own: Option<&SubscriptionInfo>) -> usize {
    let metered = |source: &Source| {
        let subscription = match source {
            Source::Provider(p) => p.subscription.as_ref(),
            Source::Static(_) => own,
        };
        subscription.is_some_and(has_traffic)
    };
    picked
        .and_then(|v| sources.iter().position(|s| s.value() == *v))
        .unwrap_or_else(|| sources.iter().position(metered).unwrap_or(0))
}

impl Source<'_> {
    pub(super) fn value(&self) -> SharedString {
        match self {
            Source::Provider(p) => p.tag.clone().into(),
            Source::Static(_) => STATIC.into(),
        }
    }

    pub(super) fn label(&self) -> SharedString {
        match self {
            Source::Provider(p) => p.tag.clone().into(),
            Source::Static(_) => STATIC_NAME.into(),
        }
    }
}

pub(super) enum Freshness {
    Remote { updating: bool, at: Option<i64> },
    Local(Option<FileMetadata>),
}

impl Freshness {
    pub(super) fn status(&self, now: i64, theme: &Theme) -> Option<Div> {
        let quiet = |text: String| div().flex_shrink_0().text_size(px(12.)).text_color(theme.muted_foreground).child(text);
        match self {
            Freshness::Remote { updating: true, .. } => {
                Some(div().flex_shrink_0().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(accent_color()).child("正在更新"))
            }
            Freshness::Remote { at, .. } => at.map(|at| quiet(format::updated_ago(now - at))),
            Freshness::Local(file) => file.and_then(|f| f.modified).map(|at| quiet(format!("{}修改", format::ago(now - at)))),
        }
    }
}

fn footer(left: String, freshness: &Freshness, now: i64, theme: &Theme) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap_2()
        .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(theme.muted_foreground).truncate().child(left))
        .children(freshness.status(now, theme))
}

fn profile_card(
    model: &Entity<Model>,
    m: &Model,
    profile: &Profile,
    picked: Option<&SharedString>,
    width: f32,
    theme: &Theme,
    cx: &Context<MainView>,
) -> Stateful<Div> {
    let now = format::now_ms();
    let id = profile.id;
    let remote = profile.remote();
    let icon = match remote {
        Some(_) => AppIcon::Cloud,
        None if profile.builtin => AppIcon::Lock,
        None => AppIcon::LocalProfile,
    };
    let header = h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(glyph(icon, 14.5, icon_ink(theme)))
        .child(div().min_w_0().text_size(px(13.5)).font_weight(HEADING_WEIGHT).text_color(heading_ink(theme)).truncate().child(profile.name.clone()))
        .child(div().flex_shrink_0().text_size(px(12.)).text_color(theme.muted_foreground).child(format!("{}配置", format::profile_kind(profile))))
        .child(div().flex_1())
        .child(open_profile_drawer(model, picked, cx));
    let card = card(theme).id("profile-card").role(Role::Group).aria_label("配置").p(px(PAD)).gap(px(HEADER_GAP)).child(header);
    if m.core_state() != Some(CoreState::Running) {
        let (state, _) = app_state::helper::status_line(&m.connection);
        return card.child(placeholder(state, theme));
    }

    let updating = m.updates.is_updating(id);
    let profile_failure = m
        .updates
        .error(id)
        .filter(|_| !updating)
        .map(|error| failure_strip("dashboard-profile-failure", format!("配置更新失败 · {}", format::hour_minute(error.at)), error.error.text(), theme));
    let sources = sources(&m.runtime);
    let own = remote.and_then(|r| r.subscription.as_ref());
    let index = picked_source(&sources, picked, own);
    let values: Vec<SharedString> = sources.iter().map(Source::value).collect();
    let tabs = TabStrip::new(
        "dashboard-sources",
        sources.iter().map(Source::label),
        index,
        TabStyle::Text,
        cx.listener(move |this, index: &usize, _, cx| {
            this.provider = values.get(*index).cloned();
            cx.notify();
        }),
    );
    let source = &sources[index];
    let (subscription, nodes, freshness, source_failure) = match source {
        Source::Provider(p) => (
            p.subscription.as_ref(),
            p.items.iter().collect::<Vec<_>>(),
            Freshness::Remote { updating: p.updating, at: p.updated_at },
            p.error.as_ref().filter(|_| !p.updating).map(|error| failure_strip("dashboard-provider-failure", "订阅源更新失败", error.clone(), theme)),
        ),
        Source::Static(nodes) => (
            own,
            nodes.clone(),
            match remote {
                Some(r) => Freshness::Remote { updating, at: Some(r.last_updated) },
                None => Freshness::Local(profile.file_metadata),
            },
            None,
        ),
    };
    let refresh = match source {
        Source::Provider(p) => Some(refresh_button(model, m.runtime.session, p, theme)),
        Source::Static(_) => None,
    };
    let compact = profile_failure.is_some() || source_failure.is_some();
    let tabs_row = h_flex()
        .flex_shrink_0()
        .gap_2()
        .child(div().id("dashboard-source-tabs").flex_1().min_w_0().ring_room().overflow_x_scroll().child(tabs))
        .children(refresh);
    let body = match subscription {
        Some(sub) if has_traffic(sub) => traffic_view(sub, nodes.len(), &freshness, width - 2. * PAD, compact, now, theme),
        _ => protocol_view(&nodes, subscription, &freshness, compact, now, theme),
    };
    card.children(profile_failure).child(tabs_row).children(source_failure).child(body)
}

fn refresh_button(model: &Entity<Model>, session: Option<SessionId>, provider: &Provider, theme: &Theme) -> Stateful<Div> {
    let hover = control_hover(theme);
    let press = control_press(theme);
    let el = div()
        .id("dashboard-provider-update")
        .role(Role::Button)
        .aria_label("更新订阅源")
        .flex_shrink_0()
        .size(px(26.))
        .rounded(px(CONTROL_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .text_color(icon_ink(theme));
    if provider.updating {
        return el.child(Spinner::new().color(accent_color()).with_size(px(13.)));
    }
    let (model, tag) = (model.clone(), provider.tag.clone());
    el.pressable(theme)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .child(Icon::new(AppIcon::Refresh).size(px(13.5)))
        .on_click(move |_, _, cx| model.update(cx, |m, cx| m.update_provider(session, &tag, cx)))
}

fn traffic_view(sub: &SubscriptionInfo, nodes: usize, freshness: &Freshness, inner: f32, compact: bool, now: i64, theme: &Theme) -> Div {
    let muted = theme.muted_foreground;
    let fraction = sub.fraction();
    let standing = sub.traffic_standing();
    let tone = standing_tone(standing).unwrap_or(accent_color());
    let (used, rest) = match fraction {
        Some(_) => {
            let usage = format::quota(sub.used(), sub.quota_bytes);
            let (used, whole) = usage.split_once(" / ").unwrap_or((usage.as_str(), ""));
            (used.to_owned(), format!("/ {whole}"))
        }
        None => {
            let used = format::bytes(sub.used());
            let (number, unit) = used.split_once(' ').unwrap_or((used.as_str(), ""));
            (number.to_owned(), format!("{unit} / {UNLIMITED}"))
        }
    };
    let direction = |icon: AppIcon, bytes: u64| {
        h_flex().gap(px(3.)).text_size(px(11.5)).font_features(tabular()).text_color(muted).child(glyph(icon, 11., muted)).child(format::bytes(bytes))
    };
    let summary = match fraction {
        Some(fraction) => v_flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(15.5))
                    .font_weight(FontWeight::BOLD)
                    .font_features(tabular())
                    .text_color(standing_ink(standing, theme).unwrap_or(accent_color()))
                    .child(format!("{:.1}%", fraction * 100.)),
            )
            .child(caption(format!("剩余 {}", format::bytes(sub.quota_bytes.saturating_sub(sub.used()))), theme)),
        None => v_flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(4.))
            .child(direction(AppIcon::ArrowUp, sub.upload))
            .child(direction(AppIcon::ArrowDown, sub.download)),
    };
    let numbers = h_flex()
        .flex_shrink_0()
        .items_end()
        .justify_between()
        .gap_3()
        .child(
            v_flex()
                .min_w_0()
                .gap(px(2.))
                .child(caption("已用流量", theme))
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(px(4.))
                        .child(div().text_size(px(22.)).line_height(px(26.)).font_weight(FontWeight::BOLD).font_features(tabular()).child(used))
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).font_features(tabular()).text_color(muted).child(rest)),
                ),
        )
        .child(summary);
    let count = ((inner + TICK_WIDTH) / TICK_PITCH).floor().clamp(TICKS.0, TICKS.1) as usize;
    let idle: Hsla = if theme.is_dark() { gpui_kit::white().opacity(0.10) } else { gpui_kit::rgb(0xe5e2ea).into() };
    let tick = |i: usize| -> Hsla {
        match fraction {
            Some(fraction) if i < (count as f32 * fraction).round() as usize => tone,
            Some(_) => idle,
            None => idle.blend(accent_color().opacity(1. - i as f32 / count as f32)),
        }
    };
    let marks: Vec<String> = match fraction {
        Some(_) => format::quota_scale(sub.quota_bytes).into(),
        None => vec!["0".to_owned(), UNLIMITED.to_owned()],
    };
    let meter = v_flex()
        .flex_shrink_0()
        .gap(px(5.))
        .child(h_flex().h(px(24.)).justify_between().children((0..count).map(|i| div().w(px(TICK_WIDTH)).h_full().rounded(px(2.)).bg(tick(i)))))
        .child(h_flex().justify_between().text_size(px(11.)).font_features(tabular()).text_color(muted).children(marks.into_iter().map(|mark| div().child(mark))));
    v_flex()
        .flex_1()
        .min_h_0()
        .justify_between()
        .overflow_hidden()
        .child(numbers)
        .child(meter)
        .children(expiry_row(sub, now, theme))
        .when(!compact, |el| el.child(footer(format!("{nodes} 个节点"), freshness, now, theme)))
}

pub(super) fn has_traffic(sub: &SubscriptionInfo) -> bool {
    sub.quota_bytes > 0 || sub.used() > 0
}

fn expiry_row(sub: &SubscriptionInfo, now: i64, theme: &Theme) -> Option<Div> {
    let muted = theme.muted_foreground;
    sub.expire_time_ms.map(|at| {
        let ink = standing_ink(sub.expiry_standing(now), theme).unwrap_or(theme.foreground);
        let left = match format::days_left(now, at) {
            0 => "已到期".to_owned(),
            days => format!("{days} 天"),
        };
        h_flex()
            .flex_shrink_0()
            .gap(px(10.))
            .child(glyph(AppIcon::Clock, 16., muted))
            .child(
                v_flex()
                    .gap(px(1.))
                    .child(div().text_size(px(11.)).text_color(muted).child("剩余有效期"))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(ink).child(left)),
            )
            .child(div().flex_1())
            .child(div().flex_shrink_0().text_size(px(12.)).font_features(tabular()).text_color(quiet_ink(theme)).child(format!("{} 到期", format::date(at))))
    })
}

pub(super) fn protocol_shades(theme: &Theme) -> [Hsla; LEGEND_COLUMNS] {
    if theme.is_dark() { PROTOCOL_DARK_ALPHAS.map(|alpha| accent_color().opacity(alpha)) } else { PROTOCOL_SHADES.map(|hex| gpui_kit::rgb(hex).into()) }
}

fn protocol_view(nodes: &[&Item], subscription: Option<&SubscriptionInfo>, freshness: &Freshness, compact: bool, now: i64, theme: &Theme) -> Div {
    if nodes.is_empty() {
        return placeholder("暂无节点", theme);
    }
    let counts = dashboard::protocol_counts(nodes.iter().copied());
    let shades = protocol_shades(theme);
    let total = h_flex()
        .flex_shrink_0()
        .items_end()
        .justify_between()
        .gap_3()
        .child(
            v_flex()
                .gap(px(2.))
                .child(caption("节点总数", theme))
                .child(div().text_size(px(32.)).line_height(px(36.)).font_weight(FontWeight::BOLD).font_features(tabular()).child(nodes.len().to_string())),
        )
        .child(
            div()
                .min_w_0()
                .pb(px(4.))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .truncate()
                .child(dashboard::protocol_summary(nodes.iter().copied())),
        );
    let bar = h_flex().flex_shrink_0().h(px(8.)).gap(px(3.)).children(counts.iter().zip(shades).map(|((_, n), color)| {
        let mut segment = div().h_full().min_w(px(6.)).rounded(px(CHIP_RADIUS)).bg(color);
        segment.style().flex_grow = Some(*n as f32);
        segment.style().flex_basis = Some(relative(0.).into());
        segment
    }));
    let legend = h_flex().flex_shrink_0().gap_3().children((0..LEGEND_COLUMNS).map(|i| {
        let column = v_flex().flex_1().flex_basis(px(0.)).min_w_0().gap(px(3.));
        match counts.get(i) {
            Some((name, n)) => column
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(shades[i]))
                        .child(div().min_w_0().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(quiet_ink(theme)).truncate().child(name.clone())),
                )
                .child(div().text_size(px(15.5)).font_weight(FontWeight::BOLD).font_features(tabular()).child(n.to_string())),
            None => column,
        }
    }));
    let left = match freshness {
        Freshness::Local(file) => file.map_or_else(|| STATIC_NAME.to_owned(), |f| format!("本地文件 · {}", format::bytes(f.size))),
        Freshness::Remote { .. } => {
            let facts = subscription.map(|s| format::subscription_facts(s, now)).filter(|facts| !facts.is_empty());
            [Some(format!("{} 个节点", nodes.len())), facts].into_iter().flatten().collect::<Vec<_>>().join(" · ")
        }
    };
    v_flex()
        .flex_1()
        .min_h_0()
        .justify_between()
        .overflow_hidden()
        .child(total)
        .child(bar)
        .child(legend)
        .when(!compact, |el| el.child(footer(left, freshness, now, theme)))
}

#[allow(clippy::too_many_arguments)]
fn top_card(m: &Model, top_by: TopBy, height: f32, stacked: bool, wide: bool, ruler: &Ruler, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let muted = theme.muted_foreground;
    let (row, gap) = if stacked { STACKED_TOP_ROW } else { TOP_ROW };
    let (count, row_height) = dashboard::fit(height - 2. * TOP_PAD - HEADER - HEADER_GAP, row, gap);
    let rows = {
        let table = m.connections.borrow();
        if table.session == m.runtime.session { table.top(top_by, count) } else { Vec::new() }
    };
    let max = rows.first().map_or(1, |u| u.total().max(1));
    let rank_width = ruler.widest(["99"], 11., FontWeight::SEMIBOLD);
    let count_width = ruler.widest(rows.iter().map(|u| format!("{} 条", u.connections)).chain(["9999 条".to_owned()]), 11., FontWeight::NORMAL);
    let header = h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(glyph(AppIcon::ChartBar, 15., icon_ink(theme)))
        .child(title("流量排行", theme))
        .child(div().flex_1())
        .child(TabStrip::new(
            "top-by",
            TOP_BY.map(|(_, label)| label),
            TOP_BY.iter().position(|(b, _)| *b == top_by).unwrap_or(0),
            TabStyle::Pills,
            cx.listener(|this, index: &usize, _, cx| {
                this.top_by = TOP_BY[*index].0;
                cx.notify();
            }),
        ));
    let empty = rows.is_empty().then(|| if top_by == TopBy::Process { "暂无进程信息" } else { "暂无连接" });
    let (lead, rest) = if theme.is_dark() {
        (accent_color().opacity(0.18), gpui_kit::white().opacity(0.06))
    } else {
        (accent_color().opacity(0.085), secondary_ink(theme).opacity(0.08))
    };
    let ranked = rows.into_iter().enumerate().map(|(i, u)| {
        let total = u.total();
        let fraction = total as f32 / max as f32;
        div()
            .id(("top", i))
            .role(Role::ListItem)
            .aria_label(SharedString::from(u.name.clone()))
            .relative()
            .flex_shrink_0()
            .h(px(row_height))
            .rounded(px(TILE_RADIUS))
            .overflow_hidden()
            .bg(inset_background(theme))
            .when(total > 0, |el| {
                el.child(div().absolute().left_0().top_0().h_full().w(relative(fraction.clamp(0.06, 1.))).rounded(px(TILE_RADIUS)).bg(if i == 0 { lead } else { rest }))
            })
            .child(
                h_flex()
                    .relative()
                    .size_full()
                    .pl(px(10.))
                    .pr(px(12.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(rank_width))
                            .flex_shrink_0()
                            .text_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_features(tabular())
                            .text_color(if i == 0 { accent_color() } else { muted })
                            .child((i + 1).to_string()),
                    )
                    .child(div().flex_1().min_w_0().text_size(px(12.5)).truncate().child(u.name.clone()))
                    .when(wide, |el| {
                        el.child(div().w(px(count_width)).flex_shrink_0().text_right().font_features(tabular()).text_size(px(11.)).text_color(muted).child(format!("{} 条", u.connections)))
                    })
                    .child(div().flex_shrink_0().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).child(format::bytes(total))),
            )
    });
    let list = v_flex().id("top-list").role(Role::List).aria_label("流量排行").flex_1().min_h_0().gap(px(gap)).children(ranked);
    card(theme)
        .id("top")
        .role(Role::Group)
        .aria_label("流量排行")
        .p(px(TOP_PAD))
        .gap(px(HEADER_GAP))
        .child(header)
        .map(|el| match empty {
            Some(text) => el.child(placeholder(text, theme)),
            None => el.child(list),
        })
}

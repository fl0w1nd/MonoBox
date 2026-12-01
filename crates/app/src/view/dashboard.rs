//! The overview while the core runs: the cards that have data, in their preset rows. A row keeps its
//! height; its cards share the page's width.

use std::collections::VecDeque;

use app_state::core::connections::TopBy;
use app_state::core::{Group, Item, Modes, Provider, Rate, SessionId};
use app_state::subscription::{Standing, SubscriptionInfo};
use app_state::dashboard::{self, Card, GAP, SourceFact, SourceSummary};
use app_state::profiles::Profile;
use app_state::{format, process};
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, BoxShadow, ClipboardItem, Context, Div, ElementId, Entity, Font, FontWeight, HighlightStyle, Hsla, InteractiveElement,
    IntoElement, ParentElement, PathBuilder, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText, TextRun, Window, canvas, div, linear_color_stop,
    linear_gradient, point, px, relative,
};

use super::MainView;
use super::picker::{Picker, PickerItem};
use super::widgets::{
    ALERT_HEIGHT, CARD_RADIUS, CHIP_RADIUS, CONTROL_RADIUS, FOCUS_RING_ROOM, Pressable, RingRoom, Segmented, TILE_RADIUS,
    TabFocus, TactileSwitch, avatar, bad_color, card, centered_top, control_border, control_border_hover, control_hover, control_press,
    delay_color, down_color, fair_color, focus_halo, good_color, hairline, halo_dot, metric, node_background,
    quiet_button, raised_background, raised_hover, raised_shadow, rate_chart, recessed_border, sky_color,
    tab_key, tabular, tag, tint_ink, untested_color, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;
use helper_api::proto::CoreState;

/// Inside every card, on every side.
const PAD: f32 = 18.;
/// A card's title row, and the space under it.
const HEADER: f32 = 24.;
const HEADER_GAP: f32 = 10.;
const TOP_ROW_HEIGHT: f32 = 28.;
const TOP_ROW_GAP: f32 = 6.;
const GROUP_ROW_HEIGHT: f32 = 56.;
const GROUP_ROW_GAP: f32 = 8.;
/// The narrowest a mode block may be for four to share one row.
const MODE_ROW_WIDTH: f32 = 72.;
/// Between the mode blocks, across and down.
const MODE_GAP: f32 = 6.;
/// The picker value and test key of the nodes the profile defines itself.
const STATIC: &str = "\u{0}static";
/// The name of the nodes the profile defines itself.
const STATIC_NAME: &str = "静态节点";
/// A source's name on the profile card, a step under the profile's.
const SOURCE_NAME: f32 = 14.;
const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Process, "进程")];
/// Between the facts of a card.
const FACT_GAP: f32 = 6.;
const AVATAR: f32 = 18.;
/// The share of the traffic quota tile against its neighbor.
const TRAFFIC_GROW: f32 = 1.45;
const NODE_ROW_HEIGHT: f32 = 30.;
const NODE_ROW_GAP: f32 = 6.;

/// Inset surfaces share one radius and a quiet edge against their parent card.
fn tile(theme: &Theme) -> Div {
    super::widgets::tile(theme).border_1().border_color(recessed_border(theme))
}

/// What the overview keeps between frames.
pub struct Ui<'a> {
    /// The page's width.
    pub width: f32,
    pub top_by: TopBy,
    pub groups_scroll: &'a ScrollHandle,
    pub providers_scroll: &'a ScrollHandle,
    /// The source picked on the profile card: a provider, or [`STATIC`]; the first one when none.
    pub provider: Option<&'a SharedString>,
    /// The IP address picked on the LAN card; the first one when none.
    pub lan_address: Option<&'a SharedString>,
    pub mode_focus: &'a TabFocus,
}

/// The height left under the title row of a card `height` high.
fn body_height(height: f32) -> f32 {
    height - 2. * PAD - 2. - HEADER - HEADER_GAP
}

/// Text measured as the cards draw it.
struct Ruler<'a> {
    window: &'a Window,
    font: Font,
}

impl Ruler<'_> {
    /// The widest of `texts` at `size` and `weight`, with tabular figures when `figures`.
    fn widest<S: AsRef<str>>(&self, texts: impl IntoIterator<Item = S>, size: f32, weight: FontWeight, figures: bool) -> f32 {
        let mut font = self.font.clone();
        font.weight = weight;
        if figures {
            font.features = tabular();
        }
        texts
            .into_iter()
            .map(|text| {
                let text = text.as_ref();
                let run = TextRun { len: text.len(), font: font.clone(), color: gpui_kit::black(), background_color: None, underline: None, strikethrough: None };
                f32::from(self.window.text_system().shape_line(SharedString::from(text.to_owned()), px(size), &[run], None).width).ceil()
            })
            .fold(0., f32::max)
    }
}

/// Columns of fixed width that the data does not move.
#[derive(Clone, Copy)]
struct Columns {
    /// The traffic ranking's rank and connection count.
    rank: f32,
    count: f32,
}

impl Columns {
    fn new(r: &Ruler) -> Self {
        Self { rank: r.widest(["99"], 11., FontWeight::NORMAL, true), count: r.widest(["999 条"], 11., FontWeight::NORMAL, true) }
    }
}

pub fn dashboard(model: &Entity<Model>, m: &Model, ui: Ui, theme: &Theme, window: &Window, cx: &Context<MainView>) -> AnyElement {
    let ruler = Ruler { window, font: window.text_style().font() };
    let fixed = Columns::new(&ruler);
    let rows = dashboard::rows(&m.runtime, m.card_profile().is_some());

    let traffic = m.runtime.traffic;
    // `rows` lists a card only when what it shows is in `m`; each `?` below reads the same value.
    let render = |which: Card, width: f32, height: f32| -> Option<Stateful<Div>> {
        Some(match which {
            Card::Upload => {
                let t = traffic?;
                rate_card("upload", "upload-chart", AppIcon::Upload, up_color(), "上传", t.up, t.up_total, |r| r.up, &m.runtime.history, theme)
            }
            Card::Download => {
                let t = traffic?;
                rate_card("download", "download-chart", AppIcon::Download, down_color(), "下载", t.down, t.down_total, |r| r.down, &m.runtime.history, theme)
            }
            Card::Groups => groups_card(model, m.runtime.session, &m.runtime.groups, ui.groups_scroll, theme, cx),
            Card::Lan => lan_card(model, m, m.running_overrides()?, ui.lan_address, theme, cx),
            Card::Profile => profile_card(model, m, m.card_profile()?, ui.provider, ui.providers_scroll, theme, cx),
            Card::Mode => mode_card(model, m.runtime.session, m.runtime.modes.as_ref()?, width, ui.mode_focus, theme, cx),
            Card::System => system_card(traffic.map(|t| t.memory), process::resident_memory_bytes(), theme),
            Card::Top => top_card(m, ui.top_by, height, fixed, theme, cx),
        })
    };
    v_flex()
        .flex_shrink_0()
        .gap(px(GAP))
        .children(rows.into_iter().map(|row| {
            let widths = row.widths(ui.width);
            h_flex()
                .flex_shrink_0()
                .h(px(row.height))
                .gap(px(GAP))
                .children(row.cards.iter().zip(widths).filter_map(|(&(which, _), width)| Some(render(which, width, row.height)?.flex_shrink_0().w(px(width)).h_full())))
        }))
        .into_any_element()
}

/// A card's 24px header row: a muted 15px icon and a 15px semibold title.
fn card_header(icon: impl Into<Icon>, text: impl Into<SharedString>, theme: &Theme) -> Div {
    h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(15.))))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(text.into()))
}

fn sky_accent(theme: &Theme) -> (Hsla, Hsla) {
    if theme.is_dark() { (sky_color().opacity(0.2), sky_color()) } else { (gpui_kit::rgb(0xe0f2fb).into(), gpui_kit::rgb(0x0b85ba).into()) }
}

/// `tone` washed over white at `alpha`, for a fill behind dark text.
fn wash(tone: Hsla, alpha: f32, theme: &Theme) -> Hsla {
    if theme.is_dark() { tone.opacity(alpha + 0.06) } else { gpui_kit::white().blend(tone.opacity(alpha)) }
}

/// Amber and red text on their washes, and their quieter second lines.
fn amber_ink(theme: &Theme) -> (Hsla, Hsla) {
    if theme.is_dark() { (fair_color(), fair_color().opacity(0.8)) } else { (gpui_kit::rgb(0xb45309).into(), gpui_kit::rgb(0xc2741a).into()) }
}

fn red_ink(theme: &Theme) -> (Hsla, Hsla) {
    if theme.is_dark() { (bad_color(), bad_color().opacity(0.8)) } else { (gpui_kit::rgb(0xc9262c).into(), gpui_kit::rgb(0xb5585b).into()) }
}

/// A 26px raised square action at the top right of a card; spinning while `busy`.
fn square_button(id: impl Into<ElementId>, label: &'static str, icon: impl Into<Icon>, busy: bool, theme: &Theme) -> Stateful<Div> {
    let (busy_fill, busy_ink) = sky_accent(theme);
    let hover_bg = raised_hover(theme);
    let hover_border = control_border_hover(theme);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex_shrink_0()
        .size(px(26.))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if busy {
                el.bg(busy_fill)
                    .border_color(busy_ink.opacity(0.24))
                    .text_color(busy_ink)
                    .child(Spinner::new().color(busy_ink).with_size(px(13.)))
            } else {
                el.bg(raised_background(theme))
                    .border_color(control_border(theme))
                    .shadow(raised_shadow(theme))
                    .text_color(theme.foreground.opacity(0.84))
                    .pressable(theme)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg).border_color(hover_border).text_color(theme.foreground))
                    .active(|s| s.bg(control_press(theme)))
                    .child(Icon::new(icon).size(px(13.)))
            }
        })
}

/// A chevron at the top right of a card, opening the page the card summarizes.
fn open_page(id: &'static str, label: &'static str, page: super::Page, cx: &Context<MainView>) -> Button {
    quiet_button(id, cx)
        .accessibility_label(label)
        .xsmall()
        .icon(Icon::new(AppIcon::CaretRight))
        .on_click(cx.listener(move |this, _, window, cx| this.show_page(page, window, cx)))
}

/// A card name with an up-down chevron, opening the list it is picked from.
fn switcher(id: &'static str, label: &'static str, name: SharedString, theme: &Theme) -> AnyElement {
    let muted = theme.muted_foreground;
    h_flex()
        .id(id)
        .role(Role::ComboBox)
        .aria_label(SharedString::from(format!("{label} {name}")))
        .min_w_0()
        .gap_1()
        .rounded(px(CHIP_RADIUS))
        .pressable(theme)
        .cursor_pointer()
        .child(div().min_w_0().text_size(px(SOURCE_NAME)).font_weight(FontWeight::SEMIBOLD).truncate().child(name))
        .child(div().flex_shrink_0().text_color(muted).child(Icon::new(AppIcon::CaretUpDown).size(px(13.))))
        .into_any_element()
}

/// The single-line header of a provider card: icon, name, optional subtitle and trailing action.
fn source_header(icon: AppIcon, name: AnyElement, second: Option<AnyElement>, action: Option<AnyElement>, theme: &Theme) -> Div {
    h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(15.))))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .child(div().min_w_0().max_w(px(190. + 2. * FOCUS_RING_ROOM)).ring_room().overflow_hidden().child(name))
                .children(second),
        )
        .children(action)
}

fn second_line(text: impl Into<SharedString>, color: Hsla) -> Option<AnyElement> {
    let text: SharedString = text.into();
    (!text.is_empty()).then(|| {
        div().flex_1().min_w_0().text_xs().text_color(color).truncate().child(format!("· {text}")).into_any_element()
    })
}

/// The white card of the LAN, profile, mode and system cards: [`PAD`] in, parts 8px apart.
fn panel(id: &'static str, label: &'static str, theme: &Theme) -> Stateful<Div> {
    card(theme).id(id).role(Role::Group).aria_label(label).p(px(PAD)).gap_2()
}

/// A fact on a tile: its name over the value.
fn fact(value: impl Into<SharedString>, label: impl Into<SharedString>, theme: &Theme) -> Div {
    fact_in(value, label, (node_background(theme), theme.foreground, theme.muted_foreground), theme)
}

/// A [`fact`] on `fill`, its name in `quiet` over the value in `ink`.
fn fact_in(value: impl Into<SharedString>, label: impl Into<SharedString>, (fill, ink, quiet): (Hsla, Hsla, Hsla), theme: &Theme) -> Div {
    let value: SharedString = value.into();
    let figure = if value.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        metric(&value, 16., ink, theme).into_any_element()
    } else {
        div().text_size(px(15.)).line_height(px(19.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(ink).truncate().child(value).into_any_element()
    };
    tile(theme)
        .bg(fill)
        .flex_1()
        .min_w_0()
        .h_full()
        .px_3()
        .py(px(9.))
        .flex()
        .flex_col()
        .justify_between()
        .child(div().text_size(px(11.)).text_color(quiet).truncate().child(label.into()))
        .child(figure)
}

/// Live upload or download rate: the peak in the title row, the session total under the rate,
/// and the curve of the last two minutes under them.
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
    let muted = theme.muted_foreground;
    let peak = format!("峰值 {}", format::rate(history.iter().copied().map(select).max().unwrap_or(0).max(rate)));
    let note = |text: String| div().text_xs().text_color(muted).font_features(tabular()).truncate().child(text);
    let name = h_flex()
        .h(px(20.))
        .gap_1p5()
        .child(div().text_color(color).child(Icon::new(icon).size(px(14.))))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(label));
    let value = div().font_features(tabular()).child(metric(&format::rate(rate), 26., theme.foreground, theme));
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
                .pt(px(PAD))
                .gap_1()
                .child(name.child(div().flex_1()).child(note(peak)))
                .child(value)
                .child(note(format!("累计 {}", format::bytes(total)))),
        )
        .child(div().flex_1().min_h_0().w_full().px(px(10.)).pb(px(8.)).child(rate_chart(chart_id, label, color, history, select)))
}

/// Every proxy group in one column, scrolling inside the card. The header's chevron opens the
/// proxies page, a group opens its node selection dialog.
/// The groups of core session `session`.
fn groups_card(model: &Entity<Model>, session: Option<SessionId>, groups: &[Group], scroll: &ScrollHandle, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let muted = theme.muted_foreground;
    let header = h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(div().text_color(muted).child(Icon::new(AppIcon::Proxies).size(px(15.))))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("策略组"))
        .child(
            div()
                .flex_shrink_0()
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
                .text_color(muted)
                .child(groups.len().to_string()),
        )
        .child(div().flex_1())
        .child(open_page("open-proxies", "打开策略组", super::Page::Proxies, cx).mr(px(-4.)));
    let row = |i: usize, group: &Group| {
        let (model, tag) = (model.clone(), group.tag.clone());
        let fill = node_background(theme);
        h_flex()
            .id(("overview-group", i))
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{} {}", group.tag, group.selected)))
            .flex_shrink_0()
            .h(px(GROUP_ROW_HEIGHT))
            .px_3()
            .gap_2p5()
            .rounded(px(TILE_RADIUS))
            .bg(fill)
            .border_1()
            .border_color(theme.foreground.opacity(0.045))
            .pressable_row(theme)
            .cursor_pointer()
            .hover(|s| s.bg(fill.blend(control_hover(theme))))
            .active(|s| s.bg(fill.blend(control_press(theme))))
            .on_click(move |_, window, cx| super::proxies::open_dialog(model.clone(), session, tag.clone(), window, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(group.tag.clone()))
                    .child(
                        h_flex().gap_1p5()
                            .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(match group.kind.as_str() {
                                "selector" => good_color(),
                                "urltest" => sky_color(),
                                _ => muted,
                            }))
                            .child(div().min_w_0().text_xs().text_color(muted).truncate().child(group.selected.clone())),
                    ),
            )
            .child(div().flex_shrink_0().text_color(muted).child(Icon::new(AppIcon::CaretRight).size(px(15.))))
    };
    card(theme)
        .id("groups-card")
        .role(Role::Group)
        .aria_label("策略组")
        .p(px(PAD))
        .gap(px(HEADER_GAP))
        .child(header)
        .child(
            v_flex()
                .id("overview-groups")
                .role(Role::List)
                .aria_label("策略组列表")
                .flex_1()
                .min_h_0()
                .gap(px(GROUP_ROW_GAP))
                .overflow_y_scroll()
                .track_scroll(scroll)
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .children(groups.iter().enumerate().map(|(i, group)| row(i, group))),
        )
}

/// Asks before replacing the running core to listen on the LAN, or to stop listening there.
fn confirm_allow_lan(model: Entity<Model>, on: bool, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title(if on { "是否立即重载配置允许局域网访问" } else { "是否立即重载配置禁止局域网访问" })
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

/// Where other devices reach the local proxy, as the running core listens, with the switch that
/// lets it listen on the LAN.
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
    let (label, address): (SharedString, Option<String>) = match shown {
        _ if !allow_lan => ("HTTP · SOCKS5 · 仅本机".into(), Some(format!("127.0.0.1:{port}"))),
        Some(shown) => (format!("HTTP · SOCKS5 · {}", shown.name).into(), Some(format!("{}:{port}", shown.ip))),
        None => ("无局域网地址".into(), None),
    };
    let value = match (&address, shown) {
        (None, _) => div().text_size(px(15.)).line_height(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(muted).child("—").into_any_element(),
        // More than one: the address switches to another interface's, as the profile card's sources do.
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
                        .child(metric(&text, 16., trigger_theme.foreground, &trigger_theme).min_w_0())
                        .child(div().flex_shrink_0().text_color(trigger_theme.muted_foreground).child(Icon::new(AppIcon::CaretUpDown).size(px(13.))))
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
            .items(lan.iter().map(|address| PickerItem::new(address.ip.to_string()).label(format!("{}:{port}", address.ip)).trailing(address.name.clone(), None)))
            .into_any_element()
        }
        (Some(text), _) => metric(text, 16., theme.foreground, theme).into_any_element(),
    };
    let address_text = SharedString::from(address.clone().unwrap_or_else(|| "—".into()));
    let copy = address.map(|address| {
        square_button("dashboard-copy-address", "复制地址", AppIcon::Copy, false, theme)
            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(address.clone())))
    });
    panel("lan-card", "局域网访问", theme)
        .gap(px(HEADER_GAP))
        .child(
            h_flex()
                .h(px(HEADER))
                .flex_shrink_0()
                .gap_2()
                .child(div().flex_shrink_0().text_color(muted).child(Icon::new(AppIcon::Network).size(px(15.))))
                .child(div().flex_1().min_w_0().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child("局域网访问"))
                .child(toggle),
        )
        .child(
            tile(theme)
                .flex_1()
                .min_h_0()
                .pl_3()
                .pr_2()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    v_flex()
                        .id("dashboard-lan-address")
                        .role(Role::Label)
                        .aria_label(label.clone())
                        .aria_value(address_text)
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_size(px(11.)).text_color(muted).truncate().child(label))
                        .child(value),
                )
                .children(copy),
        )
}

/// A profile in the profile list: where it comes from and, for a remote one, how fresh.
fn profile_detail(profile: &Profile, now: i64) -> String {
    let kind = format::profile_kind(profile);
    match profile.remote() {
        _ if profile.builtin => format!("{kind} · 只读"),
        Some(remote) => format!("{kind} · {}", format::updated_ago(now - remote.last_updated)),
        None => kind.to_owned(),
    }
}

/// The facts after a profile's name on its card: when a remote one was updated, when a local one
/// was modified, or that it is built in.
fn profile_meta(profile: &Profile, now: i64) -> String {
    match profile.remote() {
        _ if profile.builtin => "内置".to_owned(),
        Some(remote) => format::updated_ago(now - remote.last_updated),
        None => match profile.file_metadata.and_then(|file| file.modified) {
            Some(at) => format!("本地 · {}修改", format::ago(now - at)),
            None => "本地".to_owned(),
        },
    }
}

/// `剩余 N 天`, or `已到期`.
fn days_left(now: i64, at: i64) -> String {
    match format::days_left(now, at) {
        0 => "已到期".into(),
        days => format!("剩余 {days} 天"),
    }
}

/// The profile's name, opening the list of profiles with each one's subscription.
fn profile_picker(model: &Entity<Model>, m: &Model, profile: &Profile, now: i64, theme: &Theme) -> AnyElement {
    let name: SharedString = profile.name.clone().into();
    let picker_theme = theme.clone();
    let pick = model.clone();
    let items = m.list.iter().map(|p| {
        let mut item = PickerItem::new(p.id.to_string()).label(p.name.clone()).detail(profile_detail(p, now));
        if let Some(subscription) = p.remote().and_then(|r| r.subscription.as_ref()) {
            let standing = subscription.standing(now);
            if let Some(at) = subscription.expire_time_ms {
                item = item.trailing(days_left(now, at), standing_ink(standing, theme));
            }
            if let Some(fraction) = subscription.fraction() {
                item = item.meter(fraction, standing_tone(standing).unwrap_or(sky_color()));
            }
        }
        item
    });
    Picker::new(
        "dashboard-profile",
        move |open, _| {
            h_flex()
                .id("dashboard-profile-name")
                .role(Role::ComboBox)
                .aria_label(SharedString::from(format!("切换配置：{name}")))
                .aria_expanded(open)
                .h(px(HEADER))
                .min_w_0()
                .gap_1p5()
                .rounded(px(CHIP_RADIUS))
                .pressable(&picker_theme)
                .cursor_pointer()
                .when(open, |el| el.text_color(picker_theme.primary))
                .hover(|s| s.text_color(picker_theme.primary))
                .child(div().flex_initial().min_w_0().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(picker_theme.muted_foreground)
                        .child(Icon::new(if open { AppIcon::CaretUp } else { AppIcon::CaretDown }).size(px(13.))),
                )
                .into_any_element()
        },
        move |value, window, cx| {
            if let Ok(id) = value.parse() {
                super::request_switch_profile(&pick, id, window, cx);
            }
        },
    )
    .title("配置")
    .width(px(300.))
    .selected(Some(m.selected_profile_id().to_string()))
    .items(items.collect::<Vec<_>>())
    .into_any_element()
}

/// A subscription in the profile's row: a short meter of the traffic used and its brief.
fn subscription_brief(subscription: &SubscriptionInfo, now: i64, theme: &Theme) -> Stateful<Div> {
    let standing = subscription.standing(now);
    let facts = format::subscription_facts(subscription, now);
    h_flex()
        .id("dashboard-profile-usage")
        .role(Role::Group)
        .aria_label(SharedString::from(facts.clone()))
        .flex_shrink_0()
        .gap_1p5()
        .tooltip(move |window, cx| Tooltip::new(facts.clone()).build(window, cx))
        .children(subscription.fraction().map(|fraction| {
            div()
                .w(px(28.))
                .h(px(4.))
                .rounded_full()
                .bg(theme.foreground.opacity(if theme.is_dark() { 0.12 } else { 0.08 }))
                .child(div().h_full().rounded_full().w(relative(fraction.clamp(0.03, 1.))).bg(standing_tone(standing).unwrap_or(sky_color())))
        }))
        .child(
            div()
                .text_size(px(11.))
                .font_features(tabular())
                .text_color(standing_ink(standing, theme).unwrap_or(theme.muted_foreground))
                .child(format::subscription_brief(subscription, now)),
        )
}

/// A failed update across its card: what failed, and why.
fn failure_strip(id: &'static str, title: impl Into<SharedString>, error: impl Into<SharedString>, theme: &Theme) -> Stateful<Div> {
    let (ink, quiet) = red_ink(theme);
    let (title, error): (SharedString, SharedString) = (title.into(), error.into());
    tile(theme)
        .id(id)
        .role(Role::Status)
        .aria_label(title.clone())
        .aria_description(error.clone())
        .bg(super::widgets::alert_fill(bad_color()))
        .border_color(bad_color().opacity(if theme.is_dark() { 0.28 } else { 0.20 }))
        .flex_shrink_0()
        .h(px(28.))
        .px(px(11.))
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_shrink_0().text_color(bad_color()).child(Icon::new(AppIcon::Warning).size(px(13.))))
        .child(div().flex_shrink_0().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(ink).child(title))
        .child(div().flex_1().min_w_0().text_size(px(11.)).text_color(quiet).truncate().child(error))
}

/// `· 正在更新` after a name.
fn updating_line(theme: &Theme) -> AnyElement {
    div().flex_1().min_w_0().text_xs().font_weight(FontWeight::MEDIUM).text_color(sky_accent(theme).1).truncate().child("· 正在更新").into_any_element()
}

/// The profile the core runs and the nodes it runs. Without providers, one level: the profile's
/// row over its own nodes, their tiles showing the profile's subscription. With providers, two:
/// the profile's row with its subscription, then one node source at a time (a provider with the
/// core's report of its subscription, or the profile's own nodes), picked from the source's name.
/// Each level has its own update and its own failure.
fn profile_card(
    model: &Entity<Model>,
    m: &Model,
    profile: &Profile,
    picked: Option<&SharedString>,
    scroll: &ScrollHandle,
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
    // Until the core is running, the runtime data is a previous process's, not this profile's.
    if m.core_state() != Some(CoreState::Running) {
        let (state, _) = app_state::helper::status_line(&m.connection);
        return panel("profile-card", "配置", theme)
            .child(source_header(icon, profile_picker(model, m, profile, now, theme), None, None, theme))
            .child(placeholder(state, false, theme));
    }
    let updating = m.updates.is_updating(id);
    let layered = dashboard::layered(&m.runtime);
    let own = remote.and_then(|r| r.subscription.as_ref());
    let statics = m.runtime.static_nodes();

    let meta = if updating { Some(updating_line(theme)) } else { second_line(profile_meta(profile, now), theme.muted_foreground) };
    let usage = own.filter(|_| layered).map(|subscription| subscription_brief(subscription, now, theme));
    let test = (!layered && !statics.is_empty()).then(|| static_test(model, m, &statics, theme));
    let update = remote.map(|_| {
        let model = model.clone();
        square_button("dashboard-profile-update", "更新配置", AppIcon::Refresh, updating, theme)
            .when(layered, |el| el.size(px(24.)))
            .when(!updating, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.update_remote(id, true, cx))))
    });
    let actions = h_flex()
        .flex_shrink_0()
        .gap_1p5()
        .children(usage)
        .children(test)
        .children(update)
        .child(open_page("open-profiles", "打开配置", super::Page::Profiles, cx))
        .into_any_element();
    let header = source_header(icon, profile_picker(model, m, profile, now, theme), meta, Some(actions), theme);
    let failed = m
        .updates
        .error(id)
        .filter(|_| !updating)
        .map(|error| failure_strip("dashboard-profile-failure", format!("配置更新失败 · {}", format::hour_minute(error.at)), error.error.text(), theme));
    let compact = failed.is_some();
    let card = panel("profile-card", "配置", theme).child(header).children(failed);

    if layered {
        return card
            .child(div().flex_shrink_0().h(px(1.)).my(px(3.)).bg(hairline(theme)))
            .child(source_section(model, m, picked, compact, scroll, theme, cx));
    }
    if statics.is_empty() {
        return card.child(profile_facts(profile, own, m.updates.error(id).map(|e| e.at), now, theme)).child(node_area("", true, &[], Room::Full, false, scroll, theme));
    }
    let summary = dashboard::summarize_source(own, &statics, now);
    let ordered = dashboard::ordered_nodes(statics.iter().copied());
    card.child(source_facts(&summary.facts, if compact { 54. } else { 56. }, theme))
        .child(spectrum_bar(&summary, if compact { 30. } else { 32. }, theme))
        .child(node_area("", true, &ordered, if compact { Room::Compact } else { Room::Full }, false, scroll, theme))
}

/// Tests the profile's own nodes.
fn static_test(model: &Entity<Model>, m: &Model, nodes: &[&Item], theme: &Theme) -> AnyElement {
    let tags: Vec<String> = nodes.iter().map(|i| i.tag.clone()).collect();
    let testing = m.runtime.testing.contains_key(STATIC);
    let (model, session) = (model.clone(), m.runtime.session);
    square_button("dashboard-static-test", "测速", AppIcon::Lightning, testing, theme)
        .when(!testing, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.test_nodes(session, STATIC, STATIC_NAME, tags.clone(), cx))))
        .into_any_element()
}

/// The tiles of a profile without nodes: its subscription when it has one, else its file and, for
/// a remote one, its next update after the last success or the failure since (`failed_at`).
fn profile_facts(profile: &Profile, subscription: Option<&SubscriptionInfo>, failed_at: Option<i64>, now: i64, theme: &Theme) -> Div {
    if subscription.is_some() {
        return source_facts(&dashboard::summarize_source(subscription, &[], now).facts, 56., theme);
    }
    let size = profile.file_metadata.map(|file| fact(format::bytes(file.size), "大小", theme));
    let second = match profile.remote() {
        _ if profile.builtin => Some(fact("只读", "权限", theme)),
        Some(remote) => remote.next_update(failed_at).map(|at| fact(format::hour_minute(at), "下次更新", theme)),
        None => None,
    };
    h_flex().flex_shrink_0().h(px(56.)).gap(px(FACT_GAP)).children(size).children(second)
}

/// One entry of the profile card's sources.
enum Source<'a> {
    /// A provider of the running core; its subscription is what the core reported for the
    /// provider's URL.
    Provider(&'a Provider),
    /// The nodes the profile defines itself; the profile's row shows its subscription.
    Static(Vec<&'a Item>),
}

impl<'a> Source<'a> {
    fn value(&self) -> SharedString {
        match self {
            Source::Provider(p) => p.tag.clone().into(),
            Source::Static(_) => STATIC.into(),
        }
    }

    fn subscription(&self) -> Option<&'a SubscriptionInfo> {
        match self {
            Source::Provider(p) => p.subscription.as_ref(),
            Source::Static(_) => None,
        }
    }

    fn node_count(&self) -> usize {
        match self {
            Source::Provider(p) => p.items.len(),
            Source::Static(nodes) => nodes.len(),
        }
    }
}

/// The profile card's lower level: one node source at a time, a constant two-tile summary band
/// (quota and expiry when reported, filled in by node scale and delay otherwise), a proportional
/// delay spectrum bar, and full-width node rows below.
fn source_section(
    model: &Entity<Model>,
    m: &Model,
    picked: Option<&SharedString>,
    profile_failed: bool,
    scroll: &ScrollHandle,
    theme: &Theme,
    cx: &Context<MainView>,
) -> Stateful<Div> {
    let now = format::now_ms();
    let muted = theme.muted_foreground;
    let mut sources: Vec<Source> = m.runtime.providers.iter().map(Source::Provider).collect();
    let statics = m.runtime.static_nodes();
    if !statics.is_empty() {
        sources.push(Source::Static(statics));
    }
    let section = v_flex().id("profile-sources").role(Role::Group).aria_label("订阅源").flex_1().min_h_0().gap_2();
    let index = picked.and_then(|v| sources.iter().position(|s| s.value() == *v)).unwrap_or(0);
    let count = sources.len();
    let Some(source) = sources.get(index) else { return section };
    let position = (count > 1).then(|| format!("{} / {count}", index + 1));

    let name: SharedString = match source {
        Source::Provider(p) => p.tag.clone().into(),
        Source::Static(_) => STATIC_NAME.into(),
    };
    let name = if count > 1 {
        let picker_theme = theme.clone();
        let view = cx.entity();
        let items = sources.iter().enumerate().map(|(i, s)| {
            let mut item = match s {
                Source::Provider(p) => PickerItem::new(p.tag.clone()),
                Source::Static(_) => PickerItem::new(STATIC).label(STATIC_NAME),
            };
            let mut facts = vec![format!("{} 节点", s.node_count())];
            let mut tone = None;
            if let Some(sub) = s.subscription() {
                if let Some(at) = sub.expire_time_ms {
                    facts.push(days_left(now, at));
                }
                let standing = sub.standing(now);
                tone = standing_ink(standing, theme);
                if let Some(fraction) = sub.fraction() {
                    item = item.meter(fraction, standing_tone(standing).unwrap_or(sky_color()));
                }
            }
            let item = item.trailing(facts.join(" · "), tone);
            if i > 0 && matches!(s, Source::Static(_)) { item.apart() } else { item }
        });
        Picker::new(
            "dashboard-provider",
            move |_, _| switcher("dashboard-provider-name", "订阅源", name, &picker_theme),
            move |value, _, cx| {
                view.update(cx, |this, cx| {
                    this.provider = Some(value.clone());
                    this.providers_scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                })
            },
        )
        .title("订阅源")
        .width(px(300.))
        .selected(Some(source.value()))
        .items(items.collect::<Vec<_>>())
        .into_any_element()
    } else {
        div().text_size(px(SOURCE_NAME)).font_weight(FontWeight::SEMIBOLD).truncate().child(name).into_any_element()
    };

    match source {
        Source::Provider(provider) => {
            let provider_tag = provider.tag.clone();
            let updating = provider.updating;
            let second = if updating {
                Some(updating_line(theme))
            } else {
                let updated = provider.updated_at.map(|at| format::updated_ago(now - at));
                let text = [updated, position].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                second_line(text, muted)
            };
            let tags: Vec<String> = provider.items.iter().map(|i| i.tag.clone()).collect();
            let testing = m.runtime.testing.contains_key(&provider_tag);
            let test = (!tags.is_empty()).then(|| {
                let (model, session, key, label) = (model.clone(), m.runtime.session, provider_tag.clone(), provider_tag.clone());
                square_button("dashboard-provider-test", "测速", AppIcon::Lightning, testing, theme)
                    .when(!testing, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.test_nodes(session, &key, &label, tags.clone(), cx))))
            });
            let (refresh_model, session) = (model.clone(), m.runtime.session);
            let refresh = square_button("dashboard-provider-update", "更新订阅源", AppIcon::Refresh, updating, theme)
                .when(!updating, |el| {
                    let tag = provider_tag.clone();
                    el.on_click(move |_, _, cx| refresh_model.update(cx, |m, cx| m.update_provider(session, &tag, cx)))
                });
            let actions = h_flex().flex_shrink_0().gap_1p5().children(test).child(refresh).into_any_element();
            let failed = provider.error.as_ref().filter(|_| !updating).map(|error| failure_strip("dashboard-provider-failure", "订阅源更新失败", error.clone(), theme));
            let nodes: Vec<&Item> = provider.items.iter().collect();
            let summary = dashboard::summarize_source(source.subscription(), &nodes, now);
            let ordered = dashboard::ordered_nodes(provider.items.iter());
            let header = source_header(AppIcon::Rss, name, second, Some(actions), theme);
            let facts = source_facts(&summary.facts, 54., theme).when(updating, |el| el.opacity(0.45));
            // Under two failure strips the nodes get the spectrum's height, and their rows only.
            let squeezed = profile_failed && failed.is_some();
            let spectrum = (!ordered.is_empty() && !squeezed).then(|| spectrum_bar(&summary, 30., theme).when(updating, |el| el.opacity(0.45)));
            let room = if squeezed { Room::Rows } else { Room::Compact };
            let list = node_area(&provider.tag, false, &ordered, room, updating, scroll, theme);
            section.child(header).children(failed).child(facts).children(spectrum).child(list)
        }
        Source::Static(nodes) => {
            let summary = dashboard::summarize_source(None, nodes, now);
            let ordered = dashboard::ordered_nodes(nodes.iter().copied());
            let test = static_test(model, m, nodes, theme);
            let header = source_header(AppIcon::Server, name, second_line(position.unwrap_or_default(), muted), Some(test), theme);
            section
                .child(header)
                .child(source_facts(&summary.facts, 54., theme))
                .child(spectrum_bar(&summary, 30., theme))
                .child(node_area("", true, &ordered, Room::Compact, false, scroll, theme))
        }
    }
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

fn delay_ink(ms: u32, theme: &Theme) -> Hsla {
    let tone = delay_color(ms);
    if theme.is_dark() { tone } else { tint_ink(tone, theme) }
}

fn delay_colors(theme: &Theme) -> [Hsla; 4] {
    [good_color(), fair_color(), bad_color(), untested_color(theme)]
}

/// Two constant-height summary tiles of a node source on the profile card.
fn source_facts(facts: &[SourceFact; 2], height: f32, theme: &Theme) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(height))
        .gap(px(FACT_GAP))
        .children(facts.iter().map(|f| source_fact_tile(f, theme)))
}

fn source_fact_tile(fact_item: &SourceFact, theme: &Theme) -> Div {
    let muted = theme.muted_foreground;
    match fact_item {
        SourceFact::Quota { used_percent, value, fraction, standing } => {
            let (fill, edge, label_ink, pct_ink, val_ink, bar, track) = match standing {
                Standing::Fine => (
                    node_background(theme),
                    recessed_border(theme),
                    muted,
                    if theme.is_dark() { sky_color() } else { gpui_kit::rgb(0x0284c7).into() },
                    theme.foreground,
                    sky_color(),
                    theme.foreground.opacity(if theme.is_dark() { 0.12 } else { 0.08 }),
                ),
                Standing::Low => {
                    let (ink, _) = amber_ink(theme);
                    (
                        wash(fair_color(), 0.11, theme),
                        fair_color().opacity(if theme.is_dark() { 0.34 } else { 0.28 }),
                        ink,
                        ink,
                        if theme.is_dark() { ink } else { gpui_kit::rgb(0x92400e).into() },
                        fair_color(),
                        fair_color().opacity(0.20),
                    )
                }
                Standing::Out => {
                    let (ink, _) = red_ink(theme);
                    (
                        wash(bad_color(), 0.09, theme),
                        bad_color().opacity(if theme.is_dark() { 0.34 } else { 0.26 }),
                        ink,
                        ink,
                        ink,
                        bad_color(),
                        bad_color().opacity(0.18),
                    )
                }
            };
            let mut el = tile(theme)
                .bg(fill)
                .border_color(edge)
                .min_w_0()
                .h_full()
                .px_3()
                .pt(px(7.))
                .pb(px(8.))
                .flex()
                .flex_col()
                .justify_between();
            el.style().flex_grow = Some(TRAFFIC_GROW);
            el.style().flex_basis = Some(relative(0.).into());
            el.child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(div().text_size(px(11.)).text_color(label_ink).truncate().child("已用流量"))
                    .child(div().flex_shrink_0().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(pct_ink).child(format!("{used_percent}%"))),
            )
            .child(div().text_size(px(14.)).line_height(px(17.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(val_ink).truncate().child(value.clone()))
            .child(
                div()
                    .h(px(3.5))
                    .w_full()
                    .rounded_full()
                    .bg(track)
                    .overflow_hidden()
                    .when(*fraction > 0., |el| el.child(div().h_full().w(relative(fraction.clamp(0.03, 1.))).rounded_full().bg(bar))),
            )
        }
        SourceFact::UsedTraffic { value } => fact(value.clone(), "已用流量", theme),
        SourceFact::Expiry { date, value, standing } => {
            let (fill, edge, (ink, quiet)) = match standing {
                Standing::Fine => (node_background(theme), recessed_border(theme), (theme.foreground, muted)),
                Standing::Low => (
                    wash(fair_color(), 0.11, theme),
                    fair_color().opacity(if theme.is_dark() { 0.34 } else { 0.28 }),
                    amber_ink(theme),
                ),
                Standing::Out => (
                    wash(bad_color(), 0.09, theme),
                    bad_color().opacity(if theme.is_dark() { 0.34 } else { 0.26 }),
                    red_ink(theme),
                ),
            };
            tile(theme)
                .bg(fill)
                .border_color(edge)
                .flex_1()
                .min_w_0()
                .h_full()
                .px_3()
                .py(px(8.))
                .flex()
                .flex_col()
                .justify_between()
                .child(div().text_size(px(11.)).text_color(quiet).font_features(tabular()).truncate().child(date.clone()))
                .child(div().text_size(px(14.5)).line_height(px(19.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(ink).truncate().child(value.clone()))
        }
        SourceFact::Scale { protocol_note, lowest_note, count } => {
            let note = if let Some(ms) = lowest_note {
                Some(div().flex_shrink_0().text_size(px(11.)).font_weight(FontWeight::MEDIUM).font_features(tabular()).text_color(delay_ink(*ms, theme)).child(format!("{ms} ms")))
            } else if !protocol_note.is_empty() {
                Some(div().min_w_0().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(muted).truncate().child(protocol_note.clone()))
            } else {
                None
            };
            tile(theme)
                .flex_1()
                .min_w_0()
                .h_full()
                .px_3()
                .py(px(8.))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .child(div().flex_shrink_0().text_size(px(11.)).text_color(muted).child("节点规模"))
                        .children(note),
                )
                .child(metric(&format!("{count} 节点"), 16., theme.foreground, theme))
        }
        SourceFact::Delay { label, reachable, untested_note, lowest } => {
            let note = if let Some((ok, total)) = reachable {
                let color = if *ok > 0 { delay_ink(200, theme) } else { delay_ink(1000, theme) };
                Some(div().flex_shrink_0().text_size(px(11.)).font_weight(FontWeight::MEDIUM).font_features(tabular()).text_color(color).child(format!("{ok} / {total} 可达")))
            } else if *untested_note {
                Some(div().flex_shrink_0().text_size(px(11.)).text_color(muted.opacity(0.75)).child("未测速"))
            } else {
                None
            };
            let figure = match lowest {
                Some(ms) => {
                    let ink = if *label == "当前延迟" { delay_ink(*ms, theme) } else { theme.foreground };
                    metric(&format!("{ms} ms"), 16., ink, theme).into_any_element()
                }
                None => div().text_size(px(15.)).line_height(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(muted).child("—").into_any_element(),
            };
            tile(theme)
                .flex_1()
                .min_w_0()
                .h_full()
                .px_3()
                .py(px(8.))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .child(div().flex_shrink_0().text_size(px(11.)).text_color(muted).child(*label))
                        .children(note),
                )
                .child(figure)
        }
    }
}

/// A dot and count for each delay bucket that some node falls in.
fn legend(delay_bucket_counts: [usize; 4], theme: &Theme) -> Div {
    let alpha = if theme.is_dark() { 0.85 } else { 0.82 };
    h_flex().flex_shrink_0().gap_2().children(delay_bucket_counts.into_iter().zip(delay_colors(theme)).filter(|(n, _)| *n > 0).map(|(n, color)| {
        h_flex()
            .gap_1()
            .child(div().size(px(5.5)).rounded_full().bg(color.opacity(alpha)))
            .child(div().text_size(px(11.)).text_color(theme.muted_foreground).font_features(tabular()).child(n.to_string()))
    }))
}

/// Proportional delay health spectrum across all nodes of the source.
fn spectrum_bar(summary: &SourceSummary, height: f32, theme: &Theme) -> Div {
    let muted = theme.muted_foreground;
    let segments = summary.delay_bucket_counts.into_iter().zip(delay_colors(theme)).filter(|(n, _)| *n > 0).map(|(n, color)| {
        let mut seg = div().h_full().min_w(px(4.)).rounded_full().bg(color);
        seg.style().flex_grow = Some(n as f32);
        seg.style().flex_basis = Some(relative(0.).into());
        seg
    });
    let trailing = if summary.spectrum_count.is_some() {
        match summary.spectrum_lowest {
            Some(ms) => div().flex_shrink_0().text_size(px(11.)).text_color(muted).font_features(tabular()).child(format!("最低 {ms} ms")).into_any_element(),
            None => div().flex_shrink_0().text_size(px(11.)).text_color(muted).child("未测速").into_any_element(),
        }
    } else {
        legend(summary.delay_bucket_counts, theme).into_any_element()
    };
    tile(theme)
        .flex_shrink_0()
        .h(px(height))
        .px(px(11.))
        .flex()
        .items_center()
        .gap(px(10.))
        .children(summary.spectrum_count.map(|n| {
            div().flex_shrink_0().text_xs().font_weight(FontWeight::SEMIBOLD).font_features(tabular()).child(format!("{n} 节点"))
        }))
        .child(h_flex().flex_1().min_w(px(24.)).h(px(6.)).gap(px(2.5)).rounded_full().overflow_hidden().children(segments))
        .child(trailing)
}

/// Renders `node_tag` on one truncated line, dimming a leading `source_prefix/` when present.
fn node_label(source_prefix: &str, node_tag: &str, size: f32, weight: FontWeight, theme: &Theme) -> Div {
    let el = div().flex_1().min_w_0().text_size(px(size)).truncate();
    match dashboard::split_prefix(source_prefix, node_tag) {
        Some(end) => {
            let quiet = HighlightStyle {
                color: Some(theme.muted_foreground.opacity(if theme.is_dark() { 0.72 } else { 0.78 })),
                font_weight: Some(FontWeight::NORMAL),
                ..Default::default()
            };
            let main = HighlightStyle { font_weight: Some(weight), ..Default::default() };
            let styled = StyledText::new(SharedString::from(node_tag.to_owned()))
                .with_highlights([(0..end, quiet), (end..node_tag.len(), main)]);
            el.child(styled)
        }
        None => el.font_weight(weight).child(node_tag.to_owned()),
    }
}

/// A node area's tile with one line of text in place of nodes.
fn placeholder(text: &'static str, dimmed: bool, theme: &Theme) -> AnyElement {
    tile(theme)
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .text_color(theme.muted_foreground)
        .when(dimmed, |el| el.opacity(0.45))
        .child(text)
        .into_any_element()
}

/// How much height a node area has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    /// Under the profile's own header and tiles alone.
    Full,
    /// Less: a single node's block is tighter, and two nodes go in the list.
    Compact,
    /// Too little for a single node's block: any number of nodes go in the list.
    Rows,
}

/// Adaptive full-width node area: an empty placeholder, a single rich node block when `N == 1`
/// and there is room, two two-line rows when `N == 2` with full room, or a scrollable list of
/// `30px` rows.
fn node_area(
    source_prefix: &str,
    is_static: bool,
    ordered: &[&Item],
    room: Room,
    dimmed: bool,
    scroll: &ScrollHandle,
    theme: &Theme,
) -> AnyElement {
    let muted = theme.muted_foreground;
    let dot_color = |node: &Item| node.delay.map_or(untested_color(theme), delay_color);
    let delay_str = |node: &Item| node.delay.map_or_else(|| "—".to_owned(), |d| format!("{d} ms"));

    if ordered.is_empty() {
        return placeholder("暂无节点", dimmed, theme);
    }

    let compact = room != Room::Full;
    if let [node] = ordered
        && room != Room::Rows
    {
        let kind = format::outbound_kind(&node.kind);
        let origin = if is_static { "配置内置出站" } else { "订阅出站" };
        let badge_el = match node.delay {
            Some(ms) => tag(format!("{ms} ms"), delay_color(ms), theme).font_features(tabular()),
            None => div().text_xs().text_color(muted).child("—"),
        };
        return tile(theme)
            .id("provider-nodes")
            .role(Role::Group)
            .aria_label(SharedString::from(format!("{} {}", node.tag, delay_str(node))))
            .flex_1()
            .min_h_0()
            .px(px(14.))
            .py(px(if compact { 9. } else { 12. }))
            .flex()
            .flex_col()
            .justify_between()
            .when(dimmed, |el| el.opacity(0.45))
            .child(
                h_flex()
                    .gap_2()
                    .child(halo_dot(dot_color(node)))
                    .child(node_label(source_prefix, &node.tag, 13.5, FontWeight::SEMIBOLD, theme))
                    .child(div().flex_shrink_0().child(badge_el)),
            )
            .when(!compact, |el| el.child(div().h(px(1.)).bg(hairline(theme))))
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .text_xs()
                    .text_color(muted)
                    .child(div().truncate().child(format!("协议 · {kind}")))
                    .child(div().flex_shrink_0().child(origin)),
            )
            .into_any_element();
    }

    if ordered.len() == 2 && !compact {
        let fill = node_background(theme);
        return v_flex()
            .id("provider-nodes")
            .role(Role::List)
            .aria_label("2 节点")
            .flex_1()
            .min_h_0()
            .gap(px(NODE_ROW_GAP))
            .when(dimmed, |el| el.opacity(0.45))
            .children(ordered.iter().enumerate().map(|(i, node)| {
                let d_str = delay_str(node);
                let d_ink = node.delay.map_or(muted, |ms| delay_ink(ms, theme));
                h_flex()
                    .id(("provider-node", i))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{} {d_str}", node.tag)))
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .gap_2p5()
                    .rounded(px(TILE_RADIUS))
                    .bg(fill)
                    .border_1()
                    .border_color(theme.foreground.opacity(0.045))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(node_label(source_prefix, &node.tag, 13., FontWeight::SEMIBOLD, theme))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(div().flex_shrink_0().size(px(5.5)).rounded_full().bg(dot_color(node)))
                                    .child(div().min_w_0().text_size(px(11.)).text_color(muted).truncate().child(format::outbound_kind(&node.kind))),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(12.5))
                            .font_weight(if node.delay.is_some() { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .font_features(tabular())
                            .text_color(d_ink)
                            .child(d_str),
                    )
            }))
            .into_any_element();
    }

    let fill = node_background(theme);
    let chip_bg = theme.foreground.opacity(if theme.is_dark() { 0.07 } else { 0.05 });
    v_flex()
        .id("provider-nodes")
        .role(Role::List)
        .aria_label(SharedString::from(format!("{} 节点", ordered.len())))
        .flex_1()
        .min_h_0()
        .gap(px(NODE_ROW_GAP))
        .when(dimmed, |el| el.opacity(0.45))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .children(ordered.iter().enumerate().map(|(i, node)| {
            let d_str = delay_str(node);
            let d_ink = node.delay.map_or(muted.opacity(0.8), |ms| delay_ink(ms, theme));
            h_flex()
                .id(("provider-node", i))
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("{} {d_str}", node.tag)))
                .flex_shrink_0()
                .h(px(NODE_ROW_HEIGHT))
                .px(px(10.))
                .gap_2()
                .rounded(px(TILE_RADIUS))
                .bg(fill)
                .child(div().flex_shrink_0().size(px(6.5)).rounded_full().bg(dot_color(node)))
                .child(node_label(source_prefix, &node.tag, 12.5, FontWeight::MEDIUM, theme))
                .child(
                    div()
                        .flex_shrink_0()
                        .h(px(18.))
                        .px(px(6.))
                        .rounded(px(5.))
                        .bg(chip_bg)
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(format::outbound_kind(&node.kind)),
                )
                .child(
                    div()
                        .min_w(px(42.))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_right()
                        .text_xs()
                        .font_weight(if node.delay.is_some() { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                        .font_features(tabular())
                        .text_color(d_ink)
                        .child(d_str),
                )
        }))
        .into_any_element()
}

fn mode_icon(mode: &str) -> Icon {
    match mode.to_ascii_lowercase().as_str() {
        "rule" => Icon::new(AppIcon::ListChecks),
        "global" => Icon::new(AppIcon::Globe),
        "direct" => Icon::new(AppIcon::ArrowRight),
        _ => Icon::new(AppIcon::Route),
    }
}

/// The routing modes the profile defines, the selected one lit, on a card `width` wide. Up to
/// three, or four of at least [`MODE_ROW_WIDTH`] each: one row of blocks, each icon over name.
/// More: two rows of chips, each icon beside name.
/// The modes of core session `session`.
fn mode_card(model: &Entity<Model>, session: Option<SessionId>, modes: &Modes, width: f32, focus: &TabFocus, theme: &Theme, cx: &App) -> Stateful<Div> {
    let selected = sky_color();
    let (active_bg, active_border, active_icon, active_ink): (Hsla, Hsla, Hsla, Hsla) = if theme.is_dark() {
        (selected.opacity(0.18), selected.opacity(0.42), selected.blend(gpui_kit::white().opacity(0.22)), selected.blend(gpui_kit::white().opacity(0.32)))
    } else {
        (gpui_kit::rgb(0xeaf5fc).into(), selected.opacity(0.36), gpui_kit::rgb(0x097fb8).into(), gpui_kit::rgb(0x075985).into())
    };
    let ink: Hsla = if theme.is_dark() { theme.foreground.opacity(0.8) } else { gpui_kit::rgb(0x4b525e).into() };
    let icon_muted: Hsla = if theme.is_dark() { theme.muted_foreground } else { gpui_kit::rgb(0x6d7480).into() };
    let fill = node_background(theme);
    let count = modes.list.len();
    let focus = focus.handles(count, modes.list.iter().position(|m| *m == modes.current).unwrap_or(0), cx);
    let ring = theme.ring;
    let one_row = count <= 3 || (count == 4 && (width - 2. * PAD - 2.) / 4. >= MODE_ROW_WIDTH);
    let blocks = modes.list.iter().enumerate().map(|(i, mode)| {
        let current = *mode == modes.current;
        let (model, value) = (model.clone(), mode.clone());
        let (key_model, list, keys) = (model.clone(), modes.list.clone(), focus.clone());
        let name = div()
            .min_w_0()
            .text_xs()
            .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
            .text_color(if current { active_ink } else { ink })
            .truncate()
            .child(mode.clone());
        let icon = div()
            .flex_shrink_0()
            .text_color(if current { active_icon } else { icon_muted })
            .child(mode_icon(mode).size(px(if one_row { 16. } else { 12. })));
        let block = if one_row {
            v_flex().items_center().justify_center().gap_1().child(icon).child(name.max_w_full().px_1())
        } else {
            h_flex().items_center().justify_center().px_2().gap_1().child(icon).child(name)
        };
        block
            .id(("mode", i))
            .track_focus(&focus[i])
            .focus_visible(move |s| s.shadow(focus_halo(ring)))
            .on_key_down(move |event, window, cx| {
                let Some(next) = tab_key(&event.keystroke.key, i, count, false) else { return };
                cx.stop_propagation();
                // Focus stays on the current mode: a key that lands on it switches nothing.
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
            .rounded(px(TILE_RADIUS))
            .bg(if current { active_bg } else { fill })
            .border_1()
            .border_color(if current { active_border } else { theme.foreground.opacity(0.045) })
            .when(current, |el| {
                el.shadow(vec![BoxShadow::new(px(0.), px(1.), selected.opacity(0.08)).blur_radius(px(2.))])
            })
            .when(!current, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(fill.blend(control_hover(theme))))
                    .active(|s| s.bg(fill.blend(control_press(theme))))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.set_mode(session, &value, cx)))
            })
    });
    let across = if one_row { count.max(1) } else { count.div_ceil(2) };
    let mut blocks = blocks.peekable();
    let mut lines = Vec::new();
    while blocks.peek().is_some() {
        let line: Vec<_> = blocks.by_ref().take(across).collect();
        // A short last row keeps the blocks' width.
        let short = across - line.len();
        lines.push(h_flex().flex_1().min_h_0().gap(px(MODE_GAP)).children(line).children((0..short).map(|_| div().flex_1().flex_basis(px(0.)))));
    }
    panel("mode-card", "出站模式", theme)
        .gap(px(HEADER_GAP))
        .child(card_header(AppIcon::Route, "出站模式", theme))
        .child(v_flex().id("modes").role(Role::TabList).aria_label("出站模式").flex_1().min_h_0().gap(px(MODE_GAP)).children(lines))
}

/// Memory of the core and of this app, each on a tile over a wave of its color.
fn system_card(core: Option<u64>, app: Option<u64>, theme: &Theme) -> Stateful<Div> {
    panel("system-card", "系统信息", theme).gap(px(HEADER_GAP)).child(card_header(AppIcon::Cpu, "系统信息", theme)).child(
        h_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(memory_tile("核心内存", core, sky_color(), &CORE_WAVE, theme))
            .child(memory_tile("应用内存", app, down_color(), &APP_WAVE, theme)),
    )
}

fn memory_tile(label: &'static str, bytes: Option<u64>, color: Hsla, shape: &'static Wave, theme: &Theme) -> Div {
    let value = bytes.map_or_else(|| "—".to_owned(), format::bytes);
    tile(theme)
        .relative()
        .overflow_hidden()
        .flex_1()
        .min_w_0()
        .h_full()
        .px_3()
        .py(px(9.))
        .flex()
        .flex_col()
        .justify_between()
        .child(wave(color, shape))
        .child(div().relative().text_size(px(11.)).text_color(theme.muted_foreground).child(label))
        .child(div().relative().child(metric(&value, 16., theme.foreground, theme)))
}

/// Two swells across the bottom of a memory tile, on a 100-wide box of `height`: each a start and
/// cubic segments of two controls and an end, at an opacity.
struct Wave {
    height: f32,
    layers: [Swell; 2],
}

/// Opacity, start, and three cubic segments.
type Swell = (f32, (f32, f32), [[(f32, f32); 3]; 3]);

const CORE_WAVE: Wave = Wave {
    height: 26.,
    layers: [
        (0.10, (0., 12.), [[(12., 4.), (25., 4.), (37., 12.)], [(49., 20.), (62., 20.), (75., 12.)], [(88., 4.), (92., 4.), (100., 9.)]]),
        (0.14, (0., 16.), [[(14., 10.), (28., 22.), (44., 16.)], [(60., 10.), (70., 8.), (84., 15.)], [(98., 22.), (96., 20.), (100., 16.)]]),
    ],
};

const APP_WAVE: Wave = Wave {
    height: 30.,
    layers: [
        (0.10, (0., 10.), [[(14., 2.), (26., 2.), (40., 10.)], [(54., 18.), (66., 18.), (80., 10.)], [(94., 2.), (94., 4.), (100., 7.)]]),
        (0.15, (0., 15.), [[(12., 9.), (26., 21.), (42., 15.)], [(58., 9.), (68., 7.), (82., 14.)], [(96., 21.), (95., 19.), (100., 15.)]]),
    ],
};

/// The band at the foot of a memory tile that its wave fills, under the label and the figure.
const WAVE_BAND: f32 = 10.;

/// `shape` in `color` across the bottom of its tile, stretched to the tile's width and pressed
/// into [`WAVE_BAND`].
fn wave(color: Hsla, shape: &'static Wave) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (x, y, w) = (bounds.origin.x, bounds.origin.y, bounds.size.width);
            let at = |(u, v): (f32, f32)| point(x + w * (u / 100.), y + px(v * WAVE_BAND / shape.height));
            for (alpha, start, segments) in shape.layers {
                let mut path = PathBuilder::fill();
                path.move_to(at(start));
                for [a, b, to] in segments {
                    path.cubic_bezier_to(at(to), at(a), at(b));
                }
                path.line_to(at((100., shape.height)));
                path.line_to(at((0., shape.height)));
                path.close();
                if let Ok(path) = path.build() {
                    // Strongest at the crest, fading toward the tile's foot.
                    window.paint_path(path, linear_gradient(180., linear_color_stop(color.opacity(alpha * 1.1), 0.), linear_color_stop(color.opacity(alpha * 0.3), 1.)));
                }
            }
        },
    )
    .absolute()
    .left_0()
    .bottom_0()
    .w_full()
    .h(px(WAVE_BAND))
}

/// Traffic grouped by host, outbound or process, with each share filled proportionally across its
/// row: as many of the top ones as a card `height` high has rows for.
fn top_card(m: &Model, top_by: TopBy, height: f32, columns: Columns, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let muted = theme.muted_foreground;
    let (count, row_height) = dashboard::fit(body_height(height), TOP_ROW_HEIGHT, TOP_ROW_GAP);
    let rows = {
        // Only the connections of the session whose snapshot the overview shows.
        let table = m.connections.borrow();
        if table.session == m.runtime.session { table.top(top_by, count) } else { Vec::new() }
    };
    let max = rows.first().map_or(1, |u| u.total().max(1));
    let header = h_flex()
        .h(px(HEADER))
        .flex_shrink_0()
        .gap_2()
        .child(div().flex_shrink_0().text_color(muted).child(Icon::new(AppIcon::ChartBar).size(px(15.))))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("流量排行"))
        .child(div().flex_1())
        .child(
            Segmented::new(
                "top-by",
                TOP_BY.map(|(_, label)| label),
                TOP_BY.iter().position(|(b, _)| *b == top_by).unwrap_or(0),
                cx.listener(|this, index: &usize, _, cx| {
                    this.top_by = TOP_BY[*index].0;
                    cx.notify();
                }),
            )
            .compact(),
        );
    let empty = rows.is_empty().then(|| if top_by == TopBy::Process { "暂无进程信息" } else { "暂无连接" });
    let base = node_background(theme);
    let (bar_start, bar_end) = if theme.is_dark() {
        (down_color().opacity(0.18), down_color().opacity(0.10))
    } else {
        (down_color().opacity(0.105), down_color().opacity(0.065))
    };
    let bar_fill = linear_gradient(90., linear_color_stop(bar_start, 0.), linear_color_stop(bar_end, 1.));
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
            .bg(base)
            .when(total > 0, |el| {
                el.child(div().absolute().left_0().top_0().h_full().w(relative(fraction.clamp(0.06, 1.))).rounded(px(TILE_RADIUS)).bg(bar_fill))
            })
            .child(
                h_flex()
                    .relative()
                    .size_full()
                    .pl_2()
                    .pr(px(10.))
                    .gap_2()
                    .child(div().w(px(columns.rank)).flex_shrink_0().text_center().text_size(px(11.)).text_color(muted).font_features(tabular()).child((i + 1).to_string()))
                    .child(avatar(&u.name, AVATAR))
                    .child(div().flex_1().min_w_0().text_xs().truncate().child(u.name.clone()))
                    .child(div().flex_shrink_0().text_xs().font_weight(FontWeight::SEMIBOLD).font_features(tabular()).child(format::bytes(total)))
                    .child(div().w(px(columns.count)).flex_shrink_0().text_right().font_features(tabular()).text_size(px(11.)).text_color(muted).child(format!("{} 条", u.connections))),
            )
    });
    let list = v_flex().id("top-list").role(Role::List).aria_label("流量排行").flex_1().min_h_0().gap(px(TOP_ROW_GAP)).children(ranked);
    card(theme)
        .id("top")
        .role(Role::Group)
        .aria_label("流量排行")
        .p(px(PAD))
        .gap(px(HEADER_GAP))
        .rounded(px(CARD_RADIUS))
        .child(header)
        .map(|el| match empty {
            Some(text) => el.child(div().flex_1().flex().items_center().justify_center().text_xs().text_color(muted).child(text)),
            None => el.child(list),
        })
}

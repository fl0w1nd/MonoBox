use std::collections::VecDeque;
use std::time::Duration;

use app_state::columns::{Columns, Table};
use app_state::core::connections::TopBy;
use app_state::core::dns::QueryLog;
use app_state::core::{Group, Rate, SessionId, Traffic};
use app_state::dashboard::{self, CARD_GAP, CARD_HEADER, CARD_PAD, Card, GAP, Shown, WIDE_HEIGHT};
use app_state::{format, process};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::Spring;
use gpui_kit::base::motion::spring;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, Div, ElementId, Entity, Font, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, ScrollHandle, SharedString, Size, Stateful,
    StatefulInteractiveElement, Styled, TextRun, Window, div, px, relative,
};
use helper_api::proto::Overrides;

use super::activity::{self, Activity};
use super::application_icon::ApplicationIcon;
use super::columns::{self, Layout};
use super::picker::{Picker, PickerItem};
use super::press::PressButton;
use super::widgets::{
    ALERT_HEIGHT, CHIP_RADIUS, CONTROL_RADIUS, Pressable, Segmented, TactileSwitch, accent_color, blend, card, centered_top, control_hover, copy, copy_icon, down_color, fair_color,
    flagged, hairline, icon_ink, layer, middle_text, node_background, quiet_button, row_stripe, tabular, traffic_chart, up_color,
};
use super::{MainView, controls, profile_card, service_status};
use crate::assets::AppIcon;
use crate::model::Model;

pub(super) const FULL_HEIGHT: f32 = controls::BAR_HEIGHT + GAP + WIDE_HEIGHT;
const FEED_ROW: f32 = 28.;
const FEED_HEAD: f32 = 24.;
const FEED_PAD: f32 = 8.;
const FEED_COLUMN_GAP: f32 = 12.;
pub(super) const FEED_GAP: f32 = 6.;
const ADDRESS_SIZES: [f32; 4] = [20., 18., 16., 14.];
const COPY_BUTTON: f32 = 26.;
const COPY_GAP: f32 = 4.;
const CARET: f32 = 17.;
const LINK_NODE: f32 = 28.;
const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Application, "应用")];

pub struct Ui<'a> {
    pub space: Size<f32>,
    pub top_by: TopBy,
    pub groups_scroll: &'a ScrollHandle,
    pub provider: Option<&'a SharedString>,
    pub lan_address: Option<&'a SharedString>,
    pub activity: Activity,
    pub columns: &'a Columns,
    pub dns_log: Option<&'a QueryLog>,
}

pub(super) struct Ruler<'a> {
    window: &'a Window,
    font: Font,
}

impl Ruler<'_> {
    pub(super) fn widest<S: AsRef<str>>(&self, texts: impl IntoIterator<Item = S>, size: f32, weight: FontWeight) -> f32 {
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

pub(super) fn section(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().min_w_0().truncate().text_size(px(13.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(text.into())
}

pub(super) fn note(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().min_w_0().truncate().text_size(px(12.)).line_height(px(16.)).font_features(tabular()).text_color(theme.muted_foreground).child(text.into())
}

pub(super) fn number(text: &str, size: f32, theme: &Theme) -> Div {
    let (value, unit) = text.split_once(' ').unwrap_or((text, ""));
    h_flex()
        .flex_shrink_0()
        .items_baseline()
        .gap(px(4.))
        .child(div().text_size(px(size)).line_height(px(size * 1.2)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).child(value.to_owned()))
        .when(!unit.is_empty(), |el| el.child(div().text_size(px(13.)).text_color(theme.muted_foreground).child(unit.to_owned())))
}

pub(super) fn glyph(icon: impl Into<Icon>, size: f32, color: Hsla) -> Div {
    div().flex_shrink_0().text_color(color).child(Icon::new(icon).size(px(size)))
}

pub(super) fn panel(id: &'static str, label: &'static str, theme: &Theme) -> Stateful<Div> {
    card(theme).id(id).role(Role::Group).aria_label(label).p(px(CARD_PAD)).gap(px(CARD_GAP))
}

pub(super) fn shares(mut parts: Vec<(f32, Hsla)>) -> Div {
    parts.retain(|(share, _)| *share > 0.);
    let last = parts.len().saturating_sub(1);
    h_flex().size_full().gap(px(2.)).children(parts.into_iter().enumerate().map(|(i, (share, color))| {
        let mut part = div().h_full().min_w(px(3.)).when(i == 0, |el| el.rounded_l_full()).when(i == last, |el| el.rounded_r_full()).bg(color);
        part.style().flex_grow = Some(share);
        part.style().flex_basis = Some(relative(0.).into());
        part
    }))
}

pub(super) fn placeholder(text: &'static str, theme: &Theme) -> Div {
    div().flex_1().min_h_0().flex().items_center().justify_center().text_xs().text_color(theme.muted_foreground).child(text)
}

fn shown(m: &Model) -> Shown {
    Shown {
        traffic: m.current_metrics().is_some_and(|metrics| metrics.traffic.is_some()),
        groups: !m.runtime.groups.is_empty(),
        profile: m.card_profile().is_some(),
        lan: m.running_overrides().is_some(),
    }
}

fn cards_height(m: &Model, space: Size<f32>) -> f32 {
    space.height - controls::bar_height(m, space.width) - GAP
}

pub(super) fn service_grid(m: &Model, space: Size<f32>) -> dashboard::ServiceGrid {
    dashboard::service_grid(shown(m), space.width, cards_height(m, space))
}

pub fn dashboard(model: &Entity<Model>, m: &Model, ui: Ui, theme: &Theme, window: &Window, cx: &Context<MainView>) -> AnyElement {
    let ruler = Ruler { window, font: window.text_style().font() };
    let (traffic, history) = m.current_metrics().map_or((None, VecDeque::new()), |s| (s.traffic, s.history.clone()));
    let entering = m.launch_entering();
    let mut index = 0;
    let render = |which: Card, width: f32, height: f32| -> Option<Stateful<Div>> {
        Some(match which {
            Card::Traffic => traffic_card(traffic?, &history, theme),
            Card::Activity => activity::card(m, ui.activity, ui.columns, ui.dns_log, width, height, theme, cx),
            Card::Groups => groups_card(model, m.runtime.session, &m.runtime.groups, height, ui.groups_scroll, theme, cx),
            Card::Top => top_card(m, ui.top_by, ui.columns, width, height, theme, cx),
            Card::Services => service_status::card(model, m, ui.space, theme, cx),
            Card::Profile => profile_card::card(model, m, m.card_profile()?, ui.provider, width, &ruler, theme, cx),
            Card::Lan => lan_card(model, m, m.running_overrides()?, ui.lan_address, width, &ruler, theme, cx),
            Card::Memory => memory_card(traffic.map(|t| t.memory), process::resident_memory_bytes(), theme),
        })
    };
    v_flex()
        .flex_shrink_0()
        .gap(px(GAP))
        .children(dashboard::rows(shown(m), ui.space.width, cards_height(m, ui.space)).into_iter().map(|row| {
            let widths = row.widths(ui.space.width);
            h_flex().flex_shrink_0().h(px(row.height)).gap(px(GAP)).children(row.cards.iter().zip(widths).filter_map(|(&(which, _), width)| {
                let card = render(which, width, row.height)?.flex_shrink_0().w(px(width)).h(px(row.height));
                index += 1;
                Some(super::launch::entering(card, entering, index - 1))
            }))
        }))
        .into_any_element()
}

fn traffic_card(traffic: Traffic, history: &VecDeque<Rate>, theme: &Theme) -> Stateful<Div> {
    let stat = |label: &'static str, color: Hsla, rate: u64, total: u64| {
        v_flex()
            .flex_1()
            .min_w_0()
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(div().flex_shrink_0().w(px(10.)).h(px(3.)).rounded_full().bg(color))
                    .child(note(label, theme).flex_shrink_0())
                    .child(note(format!("累计 {}", format::bytes(total)), theme)),
            )
            .child(number(&format::rate(rate), 24., theme))
    };
    let peak = history.iter().map(|r| r.down.max(r.up)).max().unwrap_or(0);
    panel("traffic", "流量", theme)
        .child(
            h_flex()
                .h(px(CARD_HEADER))
                .flex_shrink_0()
                .gap(px(12.))
                .justify_between()
                .child(section("流量", theme).flex_shrink_0())
                .child(note(format!("2 分钟峰值 {}", format::rate(peak)), theme)),
        )
        .child(h_flex().flex_shrink_0().gap(px(12.)).child(stat("下载", down_color(), traffic.down, traffic.down_total)).child(stat("上传", up_color(theme), traffic.up, traffic.up_total)))
        .child(div().flex_1().min_h_0().child(traffic_chart(history, theme)))
}

pub(super) fn feed_rows(card_height: f32) -> (usize, f32) {
    dashboard::fit(card_height - 2. * CARD_PAD - CARD_HEADER - FEED_GAP - FEED_HEAD, FEED_ROW)
}

pub(super) fn feed_layout(columns: &Columns, table: Table, card_width: f32) -> Layout {
    Layout::new(columns, table, 0..3, FEED_PAD, FEED_COLUMN_GAP, card_width - 2. * (CARD_PAD + FEED_PAD))
}

pub(super) fn feed_head(id: &'static str, layout: &Layout, titles: [Div; 3], theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    layout.resizable(columns::head(id, FEED_HEAD, FEED_PAD, FEED_COLUMN_GAP, theme).children(titles), theme, cx)
}

pub(super) fn feed_row(id: impl Into<ElementId>, index: usize, height: f32, theme: &Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(height))
        .gap(px(FEED_COLUMN_GAP))
        .px(px(FEED_PAD))
        .rounded(px(CONTROL_RADIUS))
        .text_size(px(13.))
        .font_features(tabular())
        .when(!index.is_multiple_of(2), |el| el.bg(row_stripe(theme)))
}

pub(super) fn feed(id: &'static str, label: &'static str) -> Stateful<Div> {
    v_flex().id(id).role(Role::List).aria_label(label).flex_1().min_h_0().mx(px(-8.)).overflow_hidden().px(px(8.))
}

fn open_groups(model: &Entity<Model>, session: Option<SessionId>, cx: &Context<MainView>) -> PressButton {
    let model = model.clone();
    quiet_button("open-proxies", cx)
        .accessibility_label("打开策略组")
        .xsmall()
        .mr(px(-4.))
        .icon(Icon::new(AppIcon::CaretRight))
        .on_click(move |_, window, cx| super::proxies::open_drawer(model.clone(), session, None, window, cx))
}

fn list_row(id: impl Into<ElementId>, height: f32, last: bool, theme: &Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(height))
        .gap(px(12.))
        .when(!last, |el| el.border_b_1().border_color(hairline(theme)))
}

fn groups_card(model: &Entity<Model>, session: Option<SessionId>, groups: &[Group], height: f32, scroll: &ScrollHandle, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let (_, row) = dashboard::list_rows(height);
    let own = scroll.clone();
    let rows = groups.iter().enumerate().map(|(i, group)| {
        let (model, tag) = (model.clone(), group.tag.clone());
        let hover = control_hover(theme);
        list_row(("overview-group", i), row, i + 1 == groups.len(), theme)
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{} {}", group.tag, group.selected)))
            .pressable_row(theme)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(move |_, window, cx| super::proxies::open_drawer(model.clone(), session, Some(tag.clone()), window, cx))
            .child(div().flex_1().min_w_0().child(flagged(&group.tag, 14.).text_size(px(13.))))
            .child(div().min_w_0().max_w(relative(0.6)).child(flagged(&group.selected, 14.).text_size(px(13.)).text_color(theme.muted_foreground)))
            .child(glyph(AppIcon::CaretRight, 12., theme.muted_foreground))
    });
    panel("groups-card", "策略组", theme)
        .child(h_flex().h(px(CARD_HEADER)).flex_shrink_0().justify_between().child(section("策略组", theme)).child(open_groups(model, session, cx)))
        .child(v_flex().id("overview-groups").role(Role::List).aria_label("策略组列表").flex_1().min_h_0().track_scroll(scroll).overflow_y_scroll().on_scroll(move |_, _, cx| if own.max_offset().y > px(0.) { cx.stop_propagation() }).children(rows))
}

fn top_card(m: &Model, top_by: TopBy, columns: &Columns, width: f32, height: f32, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let (count, row) = feed_rows(height);
    let by = TOP_BY.iter().find(|(b, _)| *b == top_by).map_or("", |(_, label)| label);
    let layout = feed_layout(columns, Table::Ranking, width);
    let rows = {
        let table = m.connections.borrow();
        if table.session == m.runtime.session { table.top(top_by, count) } else { Vec::new() }
    };
    let max = rows.first().map_or(1, |u| u.total().max(1));
    let empty = rows.is_empty().then(|| if top_by == TopBy::Application { "暂无应用信息" } else { "暂无连接" });
    let track = node_background(theme);
    let ranked = rows.into_iter().enumerate().map(|(i, u)| {
        let total = u.total();
        feed_row(("top", i), i, row, theme)
            .role(Role::ListItem)
            .aria_label(SharedString::from(u.name.clone()))
            .child(
                layout.cell(0).child(
                    h_flex()
                        .gap(px(8.))
                        .when(top_by == TopBy::Application, |el| el.child(ApplicationIcon { path: u.app_path, muted: theme.muted_foreground }))
                        .child(div().flex_1().min_w_0().child(middle_text(u.name.clone()))),
                ),
            )
            .child(layout.cell(1).text_right().text_color(theme.muted_foreground).child(u.connections.to_string()))
            .child(
                layout
                    .cell(2)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().h(px(4.)).rounded_full().bg(track).child(div().h_full().rounded_full().w(relative(total as f32 / max as f32)).bg(accent_color())))
                    .child(div().flex_shrink_0().w(px(60.)).text_right().child(format::bytes(total))),
            )
    });
    panel("top", "流量排行", theme)
        .gap(px(FEED_GAP))
        .child(
            h_flex().h(px(CARD_HEADER)).flex_shrink_0().justify_between().child(section("流量排行", theme)).child(Segmented::new(
                "top-by",
                TOP_BY.map(|(_, label)| label),
                TOP_BY.iter().position(|(b, _)| *b == top_by).unwrap_or(0),
                cx.listener(|this, index: &usize, _, cx| {
                    this.top_by = TOP_BY[*index].0;
                    cx.notify();
                }),
            )),
        )
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .child(feed_head("top-columns", &layout, [layout.cell(0).child(by), layout.cell(1).text_right().child("连接"), layout.cell(2).text_right().child("流量")], theme, cx))
                .map(|el| match empty {
                    Some(text) => el.child(placeholder(text, theme)),
                    None => el.child(feed("top-list", "流量排行").children(ranked)),
                }),
        )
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

#[derive(IntoElement)]
struct LanLink(bool);

impl RenderOnce for LanLink {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let quiet = node_background(&theme);
        let reach = spring("lan-link", if self.0 { 1_f32 } else { 0. }, Spring::new(Duration::from_millis(420)), window, cx).clamp(0., 1.);
        let node = |icon: AppIcon, lit: f32| {
            div()
                .flex_shrink_0()
                .size(px(LINK_NODE))
                .rounded_full()
                .bg(blend(layer(theme.background, quiet), accent_color(), lit * 0.14))
                .text_color(blend(theme.muted_foreground, accent_color(), lit))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(LINK_NODE / 2.)))
        };
        let dots = (0..5).map(|i| {
            let lit = (reach * 7. - i as f32).clamp(0., 1.);
            div().size(px(3.)).rounded_full().bg(blend(layer(theme.background, theme.foreground.opacity(0.12)), accent_color(), lit))
        });
        h_flex().flex_shrink_0().gap(px(6.)).child(node(AppIcon::Desktop, 1.)).child(h_flex().gap(px(4.)).children(dots)).child(node(AppIcon::DeviceMobile, ((reach - 0.7) / 0.3).clamp(0., 1.)))
    }
}

#[allow(clippy::too_many_arguments)]
fn lan_card(model: &Entity<Model>, m: &Model, running: &Overrides, picked: Option<&SharedString>, width: f32, ruler: &Ruler, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let (allow, port) = (running.allow_lan, running.proxy_port as u16);
    let lan = if allow { m.lan_addresses() } else { Vec::new() };
    let shown = dashboard::shown_lan_address(&lan, picked.map(SharedString::as_ref));
    let (ip, place): (Option<String>, SharedString) = match shown {
        _ if !allow => (Some("127.0.0.1".into()), "仅本机".into()),
        Some(shown) => (Some(shown.ip.to_string()), shown.name.clone().into()),
        None => (None, "无局域网地址".into()),
    };
    let toggle = {
        let model = model.clone();
        TactileSwitch::new("dashboard-proxy-lan").checked(allow).accessibility_label("系统代理允许局域网连接").on_click(move |on: &bool, window, cx| confirm_allow_lan(model.clone(), *on, window, cx))
    };
    let several = lan.len() > 1;
    let room = width - 2. * CARD_PAD - COPY_BUTTON - COPY_GAP - if several { CARET } else { 0. };
    let size = ip.as_ref().map_or(ADDRESS_SIZES[0], |ip| {
        let text = format!("{ip}:{port}");
        ADDRESS_SIZES.into_iter().find(|&size| ruler.widest([&text], size, FontWeight::SEMIBOLD) <= room).unwrap_or(ADDRESS_SIZES[ADDRESS_SIZES.len() - 1])
    });
    let figure = move |ip: String, theme: &Theme| {
        h_flex()
            .min_w_0()
            .items_baseline()
            .text_size(px(size))
            .line_height(px(28.))
            .font_features(tabular())
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(ip))
            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(format!(":{port}")))
    };
    let value = match (&ip, shown) {
        (None, _) => number("—", 22., theme).into_any_element(),
        (Some(text), Some(shown)) if several => {
            let (trigger_theme, text, view) = (theme.clone(), text.clone(), cx.entity());
            Picker::new(
                "dashboard-lan-address-picker",
                move |_, _| {
                    h_flex()
                        .id("dashboard-lan-address-switch")
                        .role(Role::ComboBox)
                        .aria_label(SharedString::from(format!("局域网地址 {text}:{port}")))
                        .min_w_0()
                        .gap(px(4.))
                        .rounded(px(CHIP_RADIUS))
                        .pressable(&trigger_theme)
                        .cursor_pointer()
                        .child(figure(text.clone(), &trigger_theme))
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
            .width(px(300.))
            .selected(Some(shown.ip.to_string()))
            .items(lan.iter().map(|address| PickerItem::new(address.ip.to_string()).label(format!("{}:{port}", address.ip)).detail(address.name.clone())))
            .into_any_element()
        }
        (Some(text), _) => figure(text.clone(), theme).into_any_element(),
    };
    let spoken = SharedString::from(ip.as_ref().map_or_else(|| "—".to_owned(), |ip| format!("{ip}:{port}")));
    let copy_button = ip.map(|ip| {
        let (address, hover) = (format!("{ip}:{port}"), control_hover(theme));
        div()
            .id("dashboard-copy-address")
            .test_support()
            .role(Role::Button)
            .aria_label("复制地址")
            .flex_shrink_0()
            .size(px(COPY_BUTTON))
            .rounded(px(CONTROL_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .pressable(theme)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .text_color(icon_ink(theme))
            .child(Icon::new(copy_icon("dashboard-copy-address", cx)).size(px(15.)))
            .on_click(move |_, _, cx| copy("dashboard-copy-address", address.clone(), cx))
    });
    panel("lan-card", "局域网代理", theme)
        .child(h_flex().h(px(CARD_HEADER)).flex_shrink_0().justify_between().child(section("局域网代理", theme)).child(toggle))
        .child(div().flex_1())
        .child(
            v_flex()
                .id("dashboard-lan-address")
                .role(Role::Label)
                .aria_label(place.clone())
                .aria_value(spoken)
                .flex_shrink_0()
                .gap(px(4.))
                .child(h_flex().gap(px(COPY_GAP)).child(value).children(copy_button))
                .child(h_flex().justify_between().gap(px(CARD_GAP)).child(note(place, theme)).child(LanLink(allow && shown.is_some()))),
        )
}

fn memory_card(core: Option<u64>, app: Option<u64>, theme: &Theme) -> Stateful<Div> {
    let total = (app.is_some() || core.is_some()).then(|| app.unwrap_or(0) + core.unwrap_or(0));
    let core_ink = accent_color().opacity(if theme.is_dark() { 0.45 } else { 0.35 });
    let legend = |color: Hsla, label: &'static str, bytes: Option<u64>| {
        h_flex()
            .flex_shrink_0()
            .gap(px(5.))
            .child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(color))
            .child(note(label, theme))
            .child(div().text_size(px(12.)).line_height(px(16.)).font_features(tabular()).child(bytes.map_or_else(|| "—".to_owned(), format::bytes)))
    };
    panel("memory", "内存", theme)
        .gap(px(6.))
        .child(h_flex().h(px(CARD_HEADER)).flex_shrink_0().child(section("内存", theme)))
        .child(div().flex_1())
        .child(number(&total.map_or_else(|| "—".to_owned(), format::bytes), 22., theme))
        .child(div().flex_shrink_0().h(px(6.)).rounded_full().bg(node_background(theme)).child(shares([(app, accent_color()), (core, core_ink)].into_iter().filter_map(|(bytes, color)| Some((bytes? as f32, color))).collect())))
        .child(h_flex().flex_shrink_0().h(px(16.)).gap(px(14.)).child(legend(accent_color(), "应用", app)).child(legend(core_ink, "核心", core)))
}

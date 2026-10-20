//! The overview page (design: docs/design/overview.md): live speed and a pinned proxy group up
//! top, three small facts below, the traffic ranking last. While the core is stopped, one card
//! with the profile it will start and the button.

use app_state::core::connections::TopBy;
use app_state::core::Group;
use app_state::format;
use app_state::helper::Connection;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use helper_api::proto::CoreState;

use super::widgets::{
    amber_color, avatar, badge, bar, big_button, card, card_title, down_color, metric, sky_color, tag, teal_color,
    traffic_chart, up_color,
};
use super::picker::{Picker, PickerItem};
use super::{MainView, endpoint_chip, profile_picker, state_text};
use crate::model::Model;

const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Process, "进程")];
const TOP_ROWS: usize = 8;
/// The pinned group's width; the speed card takes the rest.
const SIDE_WIDTH: f32 = 280.;
/// The stopped state's panel of profile, address and Start.
const PANEL_WIDTH: f32 = 340.;

pub fn overview(model: &Entity<Model>, m: &Model, top_by: TopBy, theme: &Theme, cx: &Context<MainView>) -> AnyElement {
    let mut page = v_flex().flex_1().gap_4();
    if let Some(notice) = helper_notice(model, m, theme) {
        page = page.child(notice);
    }
    let Some(t) = m.runtime.traffic else {
        return page.children(stopped(model, m, theme)).into_any_element();
    };
    if let Some(notice) = core_notice(m, theme) {
        page = page.child(notice);
    }
    let (active, closed) = {
        let table = m.connections.borrow();
        (table.active().max(t.connections as usize), table.len() - table.active())
    };

    page.child(
        h_flex()
            .gap_4()
            .items_stretch()
            .child(speed(m, t, theme))
            .children(m.pinned_group().map(|group| pinned(model, m, group, theme, cx))),
    )
        .child(
            h_flex()
                .gap_4()
                .items_stretch()
                .child(fact_tile(
                    IconName::Network,
                    teal_color(),
                    "活跃连接",
                    active.to_string(),
                    Some(div().text_xs().text_color(theme.muted_foreground).child(format!("已关闭 {closed}")).into_any_element()),
                    theme,
                ))
                .child(traffic_tile(t.down_total, t.up_total, theme))
                .child(fact_tile(IconName::Cpu, amber_color(), "核心内存", format::bytes(t.memory), None, theme)),
        )
        .child(top(m, top_by, theme, cx))
        .into_any_element()
}

/// Live download and upload over the curve of the last two minutes.
fn speed(m: &Model, t: app_state::core::Traffic, theme: &Theme) -> impl IntoElement {
    let readout = |icon: IconName, color: Hsla, label: &'static str, rate: u64| {
        v_flex()
            .gap_1()
            .child(h_flex().gap_2().child(badge(icon, color, 22.)).child(card_title(label, theme)))
            .child(metric(&format::rate(rate), 28., theme.foreground, theme))
    };
    card(theme)
        .id("speed")
        .role(Role::Group)
        .aria_label("实时网速")
        .flex_1()
        .min_w_0()
        .p_5()
        .gap_4()
        .child(
            h_flex()
                .items_start()
                .gap_10()
                .child(readout(IconName::ArrowDown, down_color(), "下载", t.down))
                .child(readout(IconName::ArrowUp, up_color(), "上传", t.up))
                .child(div().flex_1())
                .child(div().text_xs().text_color(theme.muted_foreground).child("最近 2 分钟")),
        )
        .child(traffic_chart(&m.runtime.history, 150.))
}

/// Delay thresholds of the official clients, with a word for each.
fn delay_grade(delay: u32, theme: &Theme) -> (Hsla, &'static str) {
    match delay {
        0..800 => (theme.success, "良好"),
        800..1500 => (theme.warning, "一般"),
        _ => (theme.danger, "较差"),
    }
}

/// A proxy group pinned to the overview: switch the group shown from its title, switch its
/// node from the big block, test it. Its delay is the only number.
fn pinned(model: &Entity<Model>, m: &Model, group: &Group, theme: &Theme, cx: &App) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let outlet = m.runtime.outlet(&group.tag);
    let testing = m.runtime.testing.contains(&group.tag);

    let model_ = model.clone();
    let group_title = group.tag.clone();
    let group_picker = Picker::new(
        "pinned-group",
        move |open, cx| {
            let theme = cx.theme();
            h_flex()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .when(open, |el| el.bg(theme.list_hover))
                .hover(|s| s.bg(theme.list_hover))
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(group_title))
                .child(div().text_color(theme.muted_foreground).child(Icon::new(IconName::ChevronDown).size(px(12.))))
                .into_any_element()
        },
        move |tag, _, cx| model_.update(cx, |m, cx| m.pin_group(tag, cx)),
    )
    .title("固定的策略组")
    .selected(Some(group.tag.clone()))
    .items(m.runtime.groups.iter().map(|g| PickerItem::new(g.tag.clone()).detail(g.kind.clone())));

    let model_ = model.clone();
    let group_tag = group.tag.clone();
    let test = Button::new("pinned-test")
        .ghost()
        .xsmall()
        .icon(IconName::RefreshCw)
        .tooltip("测速")
        .loading(testing)
        .disabled(testing)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.url_test(&group_tag, cx)));

    let header = h_flex()
        .gap_1p5()
        .child(badge(IconName::Globe, sky_color(), 22.))
        .child(div().flex_1().min_w_0().child(group_picker))
        .child(test);

    let node = outlet.as_ref().map_or_else(|| group.selected.clone(), |o| o.node.clone());
    let kind = outlet.as_ref().map(|o| o.kind.clone()).unwrap_or_default();
    // The group picked something that is itself a group: say which.
    let via = outlet.as_ref().and_then(|o| o.groups.get(1).cloned());
    let selectable = group.selectable;
    let block = move |open: bool, cx: &App| {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .p_3()
            .gap_3()
            .rounded_xl()
            .border_1()
            .border_color(if open { theme.ring } else { theme.border.opacity(0.7) })
            .bg(theme.secondary.opacity(0.35))
            .when(selectable, |el| el.cursor_pointer().hover(|s| s.bg(theme.secondary.opacity(0.7))))
            .child(avatar(&node, 36.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).truncate().child(node.clone()))
                    .child(
                        h_flex()
                            .gap_1()
                            .when(!kind.is_empty(), |el| el.child(tag(kind.clone(), theme.muted_foreground)))
                            .children(via.clone().map(|g| tag(format!("经 {g}"), sky_color()))),
                    ),
            )
            .when(selectable, |el| {
                el.child(div().text_color(theme.muted_foreground).child(Icon::new(IconName::ChevronsUpDown).size(px(14.))))
            })
            .into_any_element()
    };
    let node_block = if selectable {
        let model_ = model.clone();
        let group_tag = group.tag.clone();
        Picker::new("pinned-node", block, move |item, _, cx| model_.update(cx, |m, cx| m.select_outbound(&group_tag, item, cx)))
            .title(group.tag.clone())
            .width(px(SIDE_WIDTH - 40.))
            .selected(Some(group.selected.clone()))
            .items(group.items.iter().map(|i| {
                let item = PickerItem::new(i.tag.clone()).detail(i.kind.clone());
                match i.delay {
                    Some(d) => item.trailing(format!("{d} ms"), delay_grade(d, theme).0),
                    None => item,
                }
            }))
            .into_any_element()
    } else {
        block(false, cx)
    };

    let delay = match outlet.as_ref().and_then(|o| o.delay) {
        Some(d) => metric(&format!("{d} ms"), 20., delay_grade(d, theme).0, theme).into_any_element(),
        None => div().text_sm().text_color(muted).child("未测速").into_any_element(),
    };

    card(theme)
        .id("pinned")
        .role(Role::Group)
        .aria_label("固定的策略组")
        .w(px(SIDE_WIDTH))
        .flex_shrink_0()
        .p_5()
        .gap_4()
        .child(header)
        .child(div().flex_1())
        .child(node_block)
        .child(div().flex_1())
        .child(h_flex().items_baseline().child(div().flex_1().text_xs().text_color(muted).child("延迟")).child(delay))
}

/// The session's traffic: the total, how it splits into download and upload as one two-colored
/// bar, and each side's amount at its end of the bar.
fn traffic_tile(down: u64, up: u64, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let total = down + up;
    let track = h_flex().w_full().h(px(6.)).gap(px(2.)).rounded_full().overflow_hidden();
    let track = if total == 0 {
        track.bg(theme.secondary)
    } else {
        // Each side keeps a sliver, so a one-sided session still shows both colors.
        let share = (down as f32 / total as f32).clamp(0.03, 0.97);
        track
            .child(div().h_full().rounded_full().bg(down_color()).w(gpui_kit::relative(share)))
            .child(div().h_full().rounded_full().bg(up_color()).flex_1())
    };
    let side = |arrow: &'static str, color: Hsla, amount: u64| {
        h_flex().gap_1().child(div().text_color(color).child(arrow)).child(format::bytes(amount))
    };
    card(theme)
        .id("traffic")
        .role(Role::Group)
        .aria_label("本次流量")
        .flex_1()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap_3()
        .child(badge(IconName::ChartPie, down_color(), 36.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .child(
                    h_flex()
                        .items_baseline()
                        .child(div().flex_1().text_xs().text_color(muted).child("本次流量"))
                        .child(metric(&format::bytes(total), 18., theme.foreground, theme)),
                )
                .child(track)
                .child(
                    h_flex()
                        .text_xs()
                        .text_color(muted)
                        .child(side("↓", down_color(), down))
                        .child(div().flex_1())
                        .child(side("↑", up_color(), up)),
                ),
        )
}

/// A compact card: tinted icon, label, value and an optional quiet detail.
fn fact_tile(
    icon: IconName,
    color: Hsla,
    label: &'static str,
    value: String,
    detail: Option<AnyElement>,
    theme: &Theme,
) -> impl IntoElement {
    card(theme)
        .flex_1()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap_3()
        .child(badge(icon, color, 36.))
        .child(
            v_flex()
                .min_w_0()
                .gap_0p5()
                .child(div().text_xs().text_color(theme.muted_foreground).child(label))
                .child(
                    h_flex()
                        .items_baseline()
                        .gap_2()
                        .child(metric(&value, 18., theme.foreground, theme))
                        .children(detail.map(|d| div().min_w_0().overflow_hidden().child(d))),
                ),
        )
}

/// Traffic of the kept connections grouped by host, outbound or process.
fn top(m: &Model, top_by: TopBy, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let rows = m.connections.borrow().top(top_by, TOP_ROWS);
    let max = rows.first().map_or(1, |u| u.total().max(1));
    let header = h_flex()
        .gap_3()
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("流量排行"))
        .child(div().flex_1())
        .child(
            TabBar::new("top-by")
                .segmented()
                .xsmall()
                .selected_index(TOP_BY.iter().position(|(b, _)| *b == top_by).unwrap_or(0))
                .children(TOP_BY.map(|(_, label)| Tab::new().label(label)))
                .on_click(cx.listener(|this, index: &usize, _, cx| {
                    this.top_by = TOP_BY[*index].0;
                    cx.notify();
                })),
        );
    let body = if rows.is_empty() {
        let text = if top_by == TopBy::Process {
            "没有进程信息：配置的 route 里开启 find_process 后才有。"
        } else {
            "还没有连接。"
        };
        div().py_4().text_sm().text_color(muted).child(text).into_any_element()
    } else {
        v_flex()
            .id("top-list")
            .role(Role::List)
            .aria_label("流量排行")
            .gap_1()
            .children(rows.into_iter().enumerate().map(|(i, u)| {
                // The leader in full color, the rest fading.
                let strength = (1.0 - i as f32 * 0.12).max(0.35);
                h_flex()
                    .id(("top", i))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(u.name.clone()))
                    .h(px(36.))
                    .gap_3()
                    .child(div().w(px(14.)).flex_shrink_0().text_xs().text_color(muted).child((i + 1).to_string()))
                    .child(avatar(&u.name, 24.))
                    .child(div().w(px(220.)).flex_shrink_0().text_sm().truncate().child(u.name.clone()))
                    .child(div().flex_1().min_w_0().child(bar(u.total() as f32 / max as f32, down_color().opacity(strength), theme)))
                    .child(
                        div()
                            .w(px(72.))
                            .flex_shrink_0()
                            .text_right()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format::bytes(u.total())),
                    )
                    .child(
                        div()
                            .w(px(44.))
                            .flex_shrink_0()
                            .text_right()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{} 条", u.connections)),
                    )
            }))
            .into_any_element()
    };
    card(theme).id("top").role(Role::Group).aria_label("流量排行").p_5().child(header).child(body)
}

/// A strip tinted with `color`: icon, text, and an optional action.
fn banner(color: Hsla, text: impl Into<SharedString>, theme: &Theme) -> gpui_kit::Div {
    h_flex()
        .gap_3()
        .px_4()
        .py_3()
        .rounded_xl()
        .border_1()
        .border_color(color.opacity(0.35))
        .bg(color.opacity(0.08))
        .child(div().flex_shrink_0().text_color(color).child(IconName::TriangleAlert))
        .child(div().flex_1().min_w_0().text_sm().text_color(theme.foreground).child(text.into()))
}

/// helperd missing, unreachable or different from the bundled one.
fn helper_notice(model: &Entity<Model>, m: &Model, theme: &Theme) -> Option<impl IntoElement> {
    let (text, action) = match &m.connection {
        Connection::NotInstalled => ("需要先安装 helperd：它以 root 运行，负责启停 sing-box 和设置系统代理。", "安装 helperd"),
        Connection::Unreachable(_) => ("连不上 helperd，可以重新安装试试。", "重新安装 helperd"),
        Connection::Connected { .. } if m.outdated => ("已安装的 helperd 或 sing-box 与本 app 内置的不同。", "更新 helperd"),
        _ => return None,
    };
    let model = model.clone();
    Some(
        banner(theme.warning, text, theme).id("helper-notice").role(Role::Group).aria_label("helperd").child(
            Button::new("install-helper")
                .flex_shrink_0()
                .primary()
                .small()
                .label(action)
                .loading(m.installing)
                .disabled(m.installing || m.bundled.is_none())
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.install_helper(cx))),
        ),
    )
}

/// The running core works around something: errors it recovered from, profile rewrites.
fn core_notice(m: &Model, theme: &Theme) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    let mut lines: Vec<String> = Vec::new();
    if !status.last_error.is_empty() {
        lines.push(status.last_error.clone());
    }
    lines.extend(status.rewrites.iter().map(|r| format!("配置改写：{r}")));
    if lines.is_empty() {
        return None;
    }
    let color = if status.last_error.is_empty() { theme.muted_foreground } else { theme.warning };
    Some(banner(color, lines.join("\n"), theme).id("core-notice").role(Role::Group).aria_label("核心提示"))
}

/// The core is not running: why it stopped, which profile it will start with, and the button.
fn stopped(model: &Entity<Model>, m: &Model, theme: &Theme) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    let muted = theme.muted_foreground;
    let failed = matches!(status.state(), CoreState::Fatal | CoreState::Backoff) || !status.last_error.is_empty();
    let busy = !matches!(status.state(), CoreState::Stopped | CoreState::Fatal);
    let (title, color) = if failed {
        (state_text(status), theme.danger)
    } else if busy {
        (state_text(status), theme.warning)
    } else {
        ("核心未运行".into(), sky_color())
    };

    let mut details = v_flex().gap_2().w_full().max_w(px(560.));
    if !status.last_error.is_empty() {
        details = details.child(div().text_sm().text_color(theme.danger).child(status.last_error.clone()));
    }
    if let Some(exit) = status.last_exit.as_ref().filter(|e| failed && !e.stderr_tail.is_empty()) {
        details = details.child(
            div()
                .p_3()
                .rounded_lg()
                .bg(theme.secondary)
                .text_xs()
                .font_family("Menlo")
                .text_color(muted)
                .whitespace_normal()
                .child(exit.stderr_tail.clone()),
        );
    }

    let can_start = m.connected() && !m.busy && !busy && m.settings.selected.is_some();
    let label = if m.busy || busy { "启动中…" } else if failed { "重新启动" } else { "启动" };
    let model_ = model.clone();
    let start = big_button(IconName::Play, label, can_start)
        .id("start-core")
        .role(Role::Button)
        .aria_label(label)
        .when(can_start, |el| el.on_click(move |_, _, cx| model_.update(cx, |m, cx| m.start(cx))));

    // What will start, set apart on its own panel: the profile, where it listens, the button.
    let panel = v_flex()
        .w(px(PANEL_WIDTH))
        .p_4()
        .gap_3()
        .rounded_xl()
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .bg(theme.secondary.opacity(0.35))
        .child(profile_picker("stopped-profile", model, m, px(PANEL_WIDTH - 32.)))
        .children(endpoint_chip("stopped-endpoint", false, model, m, theme).map(|chip| {
            h_flex().gap_2().child(div().flex_1().text_xs().text_color(muted).child("本地代理")).child(chip)
        }))
        .child(start);

    Some(
        card(theme)
            .id("core")
            .role(Role::Group)
            .aria_label("核心状态")
            // Over the whole pane: an empty state, not a card that ran out of content.
            .flex_1()
            .min_h(px(400.))
            .items_center()
            .justify_center()
            .py_12()
            .gap_5()
            .child(
                v_flex()
                    .items_center()
                    .gap_3()
                    .child(badge(if failed { IconName::TriangleAlert } else { IconName::Globe }, color, 56.).rounded_full())
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title)),
            )
            .child(details)
            .child(panel),
    )
}

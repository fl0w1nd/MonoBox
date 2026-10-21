//! The overview page (design: docs/design/overview.md): live speed and a pinned proxy group up
//! top, three small facts below, the traffic ranking last. While the core is stopped, what Start
//! will use: the profile and its proxy inbound.

use app_state::core::connections::TopBy;
use app_state::core::Group;
use app_state::format;
use app_state::helper::Connection;
use app_state::profiles::ProxyKind;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    ScrollHandle, StatefulInteractiveElement, Styled, div, px,
};
use helper_api::proto::CoreState;

use super::widgets::{
    AnyIcon, amber_color, avatar, badge, bar, big_button, card, card_title, down_color, metric, node_background, sky_color,
    tag, teal_color, tile_icon, traffic_chart, up_color,
};
use super::picker::{Picker, PickerItem};
use super::{MainView, profile_picker, state_text};
use crate::assets::AppIcon;
use crate::model::Model;

const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Process, "进程")];
const TOP_ROWS: usize = 8;
/// The pinned group's width; the speed card takes the rest.
const SIDE_WIDTH: f32 = 280.;
/// The speed card and the pinned group.
const MAIN_HEIGHT: f32 = 300.;
/// The onboarding panel of what the helper does and Install.
const PANEL_WIDTH: f32 = 340.;
/// The icons of the stopped state's rows.
const ROW_ICON: f32 = 28.;
/// The controls at the end of those rows.
const CONTROL_WIDTH: f32 = 240.;

pub fn overview(model: &Entity<Model>, m: &Model, top_by: TopBy, pinned_scroll: &ScrollHandle, theme: &Theme, cx: &Context<MainView>) -> AnyElement {
    let mut page = v_flex().flex_1().gap_4();
    if matches!(m.connection, Connection::NotInstalled | Connection::Unreachable(_)) {
        return page.child(onboarding(model, m, theme)).into_any_element();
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
        // A fixed height: the pinned group's list scrolls inside instead of stretching the row.
        h_flex()
            .h(px(MAIN_HEIGHT))
            .gap_4()
            .items_stretch()
            .child(speed(m, t, theme))
            .children(m.pinned_group().map(|group| pinned(model, m, group, pinned_scroll, theme))),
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
    let readout = |icon: Icon, color: Hsla, label: &'static str, rate: u64| {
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
                .child(readout(Icon::new(AppIcon::Download), down_color(), "下载", t.down))
                .child(readout(Icon::new(AppIcon::Upload), up_color(), "上传", t.up))
                .child(div().flex_1())
                .child(div().text_xs().text_color(theme.muted_foreground).child("最近 2 分钟")),
        )
        .child(div().flex_1().min_h_0().child(traffic_chart(&m.runtime.history)))
}

/// The local proxy inbound.
fn inbound_color() -> Hsla {
    gpui_kit::hsla(145. / 360., 0.58, 0.42, 1.)
}

/// Delay thresholds of the official clients.
fn delay_color(delay: u32, theme: &Theme) -> Hsla {
    match delay {
        0..800 => theme.success,
        800..1500 => theme.warning,
        _ => theme.danger,
    }
}

/// A proxy group pinned to the overview, laid out like the official clients' group: its name
/// (which switches the group shown), type, member count and ⚡ test, then every member as a tile
/// with its type and delay, scrolling inside the card. A click on a tile selects it.
fn pinned(model: &Entity<Model>, m: &Model, group: &Group, scroll: &ScrollHandle, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let testing = m.runtime.testing.contains(&group.tag);

    let model_ = model.clone();
    let group_title = group.tag.clone();
    let group_picker = Picker::new(
        "pinned-group",
        move |open, cx| {
            let theme = cx.theme();
            h_flex()
                .gap_1()
                .px_1()
                .ml(px(-4.))
                .rounded_md()
                .cursor_pointer()
                .when(open, |el| el.bg(theme.list_hover))
                .hover(|s| s.bg(theme.list_hover))
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).truncate().child(group_title))
                .child(div().text_color(theme.muted_foreground).child(Icon::new(IconName::ChevronDown).size(px(12.))))
                .into_any_element()
        },
        move |tag, _, cx| model_.update(cx, |m, cx| m.pin_group(tag, cx)),
    )
    .title("固定的策略组")
    .selected(Some(group.tag.clone()))
    .items(m.runtime.groups.iter().map(|g| PickerItem::new(g.tag.clone()).detail(format::outbound_kind(&g.kind))));

    let model_ = model.clone();
    let group_tag = group.tag.clone();
    let test = div()
        .id("pinned-test")
        .role(Role::Button)
        .aria_label("测速")
        .flex_shrink_0()
        .p_1()
        .rounded_md()
        .text_color(theme.primary)
        .child(Icon::new(gpui_kit::assets::IconName::Zap).size(px(16.)))
        .when(testing, |el| el.opacity(0.35))
        .when(!testing, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.url_test(&group_tag, cx)))
        });

    let header = h_flex()
        .gap_2()
        .child(div().min_w_0().child(group_picker))
        .child(div().flex_shrink_0().text_sm().text_color(muted).child(format::outbound_kind(&group.kind)))
        .child(div().flex_1())
        .child(
            div()
                .flex_shrink_0()
                .px_2()
                .rounded_full()
                .bg(theme.secondary)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(group.items.len().to_string()),
        )
        .child(test);

    let tiles = group.items.iter().enumerate().map(|(i, item)| {
        let current = item.tag == group.selected;
        let (model, group_tag, item_tag) = (model.clone(), group.tag.clone(), item.tag.clone());
        v_flex()
            .id(("pinned-node", i))
            .role(Role::RadioButton)
            .aria_label(SharedString::from(item.tag.clone()))
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_0p5()
            .rounded_lg()
            .border_1()
            .when(current, |el| el.border_color(theme.primary).bg(theme.primary.opacity(0.06)))
            .when(!current, |el| el.border_color(theme.border.opacity(0.7)).bg(node_background(theme)))
            .when(group.selectable && !current, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(theme.secondary))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.select_outbound(&group_tag, &item_tag, cx)))
            })
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(item.tag.clone()))
            .child(
                h_flex()
                    .text_xs()
                    .child(div().flex_1().text_color(sky_color().opacity(0.75)).child(format::outbound_kind(&item.kind)))
                    .children(item.delay.map(|d| {
                        div().font_weight(FontWeight::MEDIUM).text_color(delay_color(d, theme)).child(format!("{d}ms"))
                    })),
            )
    });

    card(theme)
        .id("pinned")
        .role(Role::Group)
        .aria_label("固定的策略组")
        .w(px(SIDE_WIDTH))
        .flex_shrink_0()
        .p_4()
        .gap_3()
        .child(header)
        .child(
            v_flex()
                .id("pinned-nodes")
                .role(Role::RadioGroup)
                .aria_label(SharedString::from(group.tag.clone()))
                .flex_1()
                .min_h_0()
                .gap_2()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .children(tiles),
        )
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
            super::widgets::Segmented::new("top-by", TOP_BY.map(|(_, label)| label),
                TOP_BY.iter().position(|(b, _)| *b == top_by).unwrap_or(0),
                cx.listener(|this, index: &usize, _, cx| {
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

/// GPUI-Box Helper is not installed (first run, or after uninstalling) or does not answer: what
/// it is for, and the one button that installs it.
fn onboarding(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let unreachable = match &m.connection {
        Connection::Unreachable(error) => Some(error.clone()),
        _ => None,
    };
    let (icon, color, title, action) = match unreachable {
        Some(_) => (AnyIcon::TriangleAlert, theme.warning, "连不上 GPUI-Box Helper", "重新安装"),
        None => (AnyIcon::ShieldCheck, sky_color(), "安装 GPUI-Box Helper", "安装"),
    };
    let label = if m.installing { "安装中…" } else { action };
    let can_install = !m.installing && m.bundled.is_some();
    let model = model.clone();
    let install = big_button(AnyIcon::Download, label, can_install)
        .id("install-helper")
        .role(Role::Button)
        .aria_label(label)
        .when(can_install, |el| el.active(|s| s.bg(super::widgets::sky_pressed().blend(gpui_kit::black().opacity(0.08)))))
        .when(can_install, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.install_helper(cx))));

    let point = |icon: Icon, text: &'static str| {
        h_flex()
            .gap_2p5()
            .text_sm()
            .child(div().flex_shrink_0().text_color(sky_color()).child(icon.size(px(15.))))
            .child(text)
    };
    let panel = v_flex()
        .w(px(PANEL_WIDTH))
        .p_4()
        .gap_3()
        .rounded_xl()
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .bg(theme.secondary.opacity(0.35))
        .child(
            v_flex()
                .gap_2()
                .px_1()
                .pb_1()
                .child(point(Icon::new(IconName::Play), "启动、停止和切换 sing-box"))
                .child(point(Icon::new(IconName::Globe), "设置系统代理，退出时原样还原"))
                .child(point(Icon::new(AppIcon::Authorize), "只需授权一次，可在「系统」页卸载")),
        )
        .child(install)
        .when(m.bundled.is_none(), |el| {
            el.child(div().text_xs().text_color(theme.danger).child("要从 gpui-box.app 运行才能安装（scripts/macos/bundle.sh）"))
        });

    card(theme)
        .id("onboarding")
        .role(Role::Group)
        .aria_label(title)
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
                .child(badge(icon, color, 56.).rounded_full())
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(
                    div()
                        .max_w(px(400.))
                        .text_sm()
                        .text_color(muted)
                        .text_center()
                        .child("Helper 以管理员权限在后台运行，负责内核和系统代理。"),
                ),
        )
        .children(unreachable.map(|error| {
            div()
                .max_w(px(560.))
                .p_3()
                .rounded_lg()
                .bg(theme.secondary)
                .text_xs()
                .font_family("Menlo")
                .text_color(muted)
                .child(error)
        }))
        .child(panel)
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

/// The core is not running: why, if it failed, then what Start will use. Start itself is in the
/// page header, as on every other page.
fn stopped(model: &Entity<Model>, m: &Model, theme: &Theme) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    Some(v_flex().gap_4().children(failure(status, theme)).child(launch(model, m, theme)))
}

/// What went wrong with the last start or run: the state, the error and the core's last words.
fn failure(status: &helper_api::proto::Status, theme: &Theme) -> Option<impl IntoElement> {
    let failed = matches!(status.state(), CoreState::Fatal | CoreState::Backoff) || !status.last_error.is_empty();
    if !failed {
        return None;
    }
    let danger = theme.danger;
    let stderr = status.last_exit.as_ref().map(|e| e.stderr_tail.clone()).filter(|tail| !tail.is_empty());
    Some(
        v_flex()
            .id("core-failure")
            .role(Role::Group)
            .aria_label("核心错误")
            .p_4()
            .gap_2()
            .rounded_xl()
            .border_1()
            .border_color(danger.opacity(0.3))
            .bg(danger.opacity(0.05))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_color(danger).child(Icon::new(AnyIcon::TriangleAlert).size(px(15.))))
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(state_text(status))),
            )
            .when(!status.last_error.is_empty(), |el| {
                el.child(div().pl(px(23.)).text_sm().text_color(theme.foreground).child(status.last_error.clone()))
            })
            .children(stderr.map(|tail| {
                div()
                    .ml(px(23.))
                    .p_3()
                    .rounded_lg()
                    .bg(theme.background.opacity(0.7))
                    .border_1()
                    .border_color(danger.opacity(0.12))
                    .text_xs()
                    .font_family("Menlo")
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(tail)
            })),
    )
}

/// What Start will use, as rows of a settings group: the profile, and the inbound its local
/// proxy listens on (a click copies the address).
fn launch(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let row = |icon: Icon, color: Hsla, title: &'static str, detail: &'static str, control: AnyElement| {
        h_flex()
            .min_h(px(64.))
            .px_4()
            .py_3()
            .gap_3()
            .child(tile_icon(icon, color, ROW_ICON))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().text_xs().text_color(muted).truncate().child(detail)),
            )
            .child(div().flex_shrink_0().child(control))
    };

    let profile = div().w(px(CONTROL_WIDTH)).child(profile_picker("stopped-profile", model, m, px(CONTROL_WIDTH))).into_any_element();
    let inbound = m.selected_profile().and_then(|p| p.proxy_inbound.clone());
    let (detail, address) = match inbound {
        Some(inbound) => {
            let address = format!("{}:{}", inbound.host, inbound.port);
            let model = model.clone();
            let kind = match inbound.kind {
                ProxyKind::Mixed => "MIXED",
                ProxyKind::Http => "HTTP",
                ProxyKind::Socks => "SOCKS",
            };
            // The same field as the profile's above it, so the two controls line up.
            let chip = h_flex()
                .id("stopped-endpoint")
                .role(Role::Button)
                .aria_label(SharedString::from(format!("复制本地代理地址 {address}")))
                .w(px(CONTROL_WIDTH))
                .h(px(34.))
                .pl_1p5()
                .pr_2p5()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(theme.foreground.opacity(0.08))
                .bg(theme.foreground.opacity(0.035))
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary.opacity(0.6)))
                .active(|s| s.bg(theme.foreground.opacity(0.08)))
                .child(tag(kind, sky_color()).text_size(px(10.)).font_weight(FontWeight::BOLD))
                .child(div().flex_1().min_w_0().text_sm().font_family("Menlo").truncate().child(address.clone()))
                .child(div().flex_shrink_0().text_color(muted).child(Icon::new(IconName::Copy).size(px(13.))))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(address.clone()));
                    model.update(cx, |m, cx| m.copied(&address, cx));
                });
            ("系统代理默认入站", chip.into_any_element())
        }
        None => ("配置里没有 mixed、http 或 socks 入站", div().text_sm().text_color(muted).child("无").into_any_element()),
    };

    card(theme)
        .id("launch")
        .role(Role::Group)
        .aria_label("启动设置")
        .p_0()
        .gap_0()
        .child(row(Icon::new(AppIcon::LocalProfile), sky_color(), "当前配置", "启动核心时使用", profile))
        // Inset to the text, as the system's grouped lists do.
        .child(div().h(px(1.)).ml(px(16. + ROW_ICON + 12.)).bg(theme.border.opacity(0.6)))
        .child(row(Icon::new(AnyIcon::EthernetPort), inbound_color(), "代理入站", detail, address))
}

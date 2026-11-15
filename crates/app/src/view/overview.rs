//! The overview page: live upload and download cards and the proxy groups up
//! top, two small facts below, the traffic ranking last. While the core is stopped, what a switch
//! starts it with: the profile and the local proxy's port, then what the profile holds.

use std::collections::VecDeque;

use app_state::core::connections::TopBy;
use app_state::core::{Group, Rate};
use app_state::{format, installer};
use app_state::helper::Connection;
use app_state::profiles::Profile;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::component::{Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    ScrollHandle, StatefulInteractiveElement, Styled, div, px,
};

use super::widgets::{
    AnyIcon, amber_color, avatar, badge, bar, big_button, card, down_color, inbound_color, metric, node_background,
    rate_chart, sky_color, tabular, teal_color, tile_icon, up_color,
};
use super::preview::PreviewView;
use super::{MainView, Page, details, profile_picker};
use crate::assets::AppIcon;
use crate::model::Model;

const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Process, "进程")];
const TOP_ROWS: usize = 8;
/// The upload, download, and proxy groups cards at the top.
const MAIN_HEIGHT: f32 = 216.;
/// The onboarding panel of what the helper does and Install.
const PANEL_WIDTH: f32 = 340.;
/// The icons of the stopped state's rows.
const ROW_ICON: f32 = 28.;
/// The controls at the end of those rows.
const CONTROL_WIDTH: f32 = 240.;

pub fn overview(
    model: &Entity<Model>,
    m: &Model,
    top_by: TopBy,
    groups_scroll: &ScrollHandle,
    preview: &Entity<PreviewView>,
    theme: &Theme,
    cx: &Context<MainView>,
) -> AnyElement {
    let page = v_flex().flex_1().min_h_0().gap_4();
    if !m.connected() {
        return page.child(onboarding(model, m, theme)).into_any_element();
    }
    let Some(t) = m.runtime.traffic else {
        return page.children(stopped(model, m, preview, theme, cx)).into_any_element();
    };
    let (active, closed) = {
        let table = m.connections.borrow();
        (table.active().max(t.connections as usize), table.len() - table.active())
    };

    page.child(
        // A fixed height: the groups card scrolls inside instead of stretching the row.
        h_flex()
            .h(px(MAIN_HEIGHT))
            .gap_4()
            .items_stretch()
            .child(rate_card("upload", "upload-chart", AppIcon::Upload, up_color(), "上传", t.up, t.up_total, |r| r.up, &m.runtime.history, theme))
            .child(rate_card("download", "download-chart", AppIcon::Download, down_color(), "下载", t.down, t.down_total, |r| r.down, &m.runtime.history, theme))
            .children((!m.runtime.groups.is_empty()).then(|| groups_card(model, &m.runtime.groups, groups_scroll, theme, cx))),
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
                .child(fact_tile(IconName::Cpu, amber_color(), "核心内存", format::bytes(t.memory), None, theme)),
        )
        .child(top(m, top_by, theme, cx))
        .into_any_element()
}

/// Live upload or download rate, peak, session total, and the curve of the last two minutes.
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
) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let peak = history.iter().copied().map(select).max().unwrap_or(0).max(rate);
    card(theme)
        .id(id)
        .role(Role::Group)
        .aria_label(label)
        .flex_1()
        .min_w_0()
        .p_0()
        .gap_0()
        .overflow_hidden()
        .child(
            v_flex()
                .px_4()
                .pt_4()
                .pb_2()
                .gap_2()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(div().text_color(color).child(Icon::new(icon).size(px(14.))))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .font_features(tabular())
                                .child(format!("峰值 {}", format::rate(peak))),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().font_features(tabular()).child(metric(&format::rate(rate), 26., theme.foreground, theme)))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .font_features(tabular())
                                .child(format!("累计 {}", format::bytes(total))),
                        ),
                ),
        )
        .child(div().flex_1().min_h_0().w_full().child(rate_chart(chart_id, label, color, history, select)))
}

/// Every proxy group on the overview, scrolling inside the card: the `>` header button opens the
/// proxies page, and a click on a group opens a centered node selection dialog.
fn groups_card(
    model: &Entity<Model>,
    groups: &[Group],
    scroll: &ScrollHandle,
    theme: &Theme,
    cx: &Context<MainView>,
) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let header = h_flex()
        .gap_2()
        .child(div().text_color(muted).child(Icon::new(AnyIcon::Layers).size(px(15.))))
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("策略组"))
        .child(
            div()
                .flex_shrink_0()
                .min_w(px(22.))
                .px_2()
                .rounded_full()
                .bg(theme.foreground.opacity(0.06))
                .text_xs()
                .text_center()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(groups.len().to_string()),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("open-proxies")
                .role(Role::Button)
                .aria_label("打开策略组")
                .flex_shrink_0()
                .p_1()
                .mr(px(-4.))
                .rounded_md()
                .cursor_pointer()
                .text_color(muted)
                .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                .active(|s| s.bg(theme.foreground.opacity(0.1)))
                .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Proxies, window, cx)))
                .child(Icon::new(IconName::ChevronRight).size(px(15.))),
        );

    let rows = groups.iter().enumerate().map(|(i, group)| {
        let letter: String = group
            .tag
            .chars()
            .find(|c| !c.is_whitespace())
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default();
        let (model, tag) = (model.clone(), group.tag.clone());
        h_flex()
            .id(("overview-group", i))
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{} {}", group.tag, group.selected)))
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_2p5()
            .rounded_xl()
            .bg(node_background(theme))
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .active(|s| s.bg(theme.foreground.opacity(0.08)))
            .on_click(move |_, window, cx| super::proxies::open_dialog(model.clone(), tag.clone(), window, cx))
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(28.))
                    .rounded_lg()
                    .bg(theme.foreground.opacity(0.06))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(letter),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(group.tag.clone()))
                    .child(div().text_xs().text_color(muted).truncate().child(group.selected.clone())),
            )
    });

    card(theme)
        .id("groups-card")
        .role(Role::Group)
        .aria_label("策略组")
        .flex_1()
        .min_w_0()
        .p_4()
        .gap_2p5()
        .child(header)
        .child(
            v_flex()
                .id("overview-groups")
                .role(Role::List)
                .aria_label("策略组列表")
                .flex_1()
                .min_h_0()
                .gap_2()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .children(rows),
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
            "暂无进程信息"
        } else {
            "暂无连接"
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

/// GPUI-Box Helper is not installed (first run, or after uninstalling), does not answer, or is not
/// the bundled build: what it is for, and the one button that installs it.
fn onboarding(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let unreachable = match &m.connection {
        Connection::Unreachable(error) => Some(error.clone()),
        _ => None,
    };
    let (icon, color, title, action, operation) = match &m.connection {
        Connection::Connecting => (AnyIcon::ShieldCheck, sky_color(), "GPUI-Box Helper 连接中…", "重新安装", "重新安装 GPUI-Box Helper"),
        Connection::Unreachable(_) => (AnyIcon::TriangleAlert, theme.warning, "GPUI-Box Helper 未连接", "重新安装", "重新安装 GPUI-Box Helper"),
        Connection::Outdated { .. } => (AnyIcon::TriangleAlert, theme.warning, "GPUI-Box Helper 版本不符", "更新", "更新 GPUI-Box Helper"),
        _ => (AnyIcon::ShieldCheck, sky_color(), "安装 GPUI-Box Helper", "安装", "安装 GPUI-Box Helper"),
    };
    let label = if m.helper_action == Some(crate::model::HelperAction::Install) { "安装中…" } else { action };
    let can_install = m.helper_action.is_none() && m.bundled.is_some() && !matches!(m.connection, Connection::Connecting);
    let model = model.clone();
    let install = big_button(AnyIcon::Download, label, can_install)
        .id("install-helper")
        .role(Role::Button)
        .aria_label(label)
        .when(can_install, |el| el.active(|s| s.bg(super::widgets::sky_pressed().blend(gpui_kit::black().opacity(0.08)))))
        .when(can_install, |el| el.on_click(move |_, _, cx| model.update(cx, |m, cx| m.install_helper(operation, cx))));

    let panel = v_flex()
        .w(px(PANEL_WIDTH))
        .p_4()
        .gap_3()
        .rounded_xl()
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .bg(theme.secondary.opacity(0.35))
        .child(install)
        .when(m.bundled.is_none(), |el| {
            el.child(div().text_xs().text_color(theme.danger).child(installer::NOT_SHIPPED))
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
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title)),
        )
        .children(unreachable.map(|error| {
            div()
                .max_w(px(560.))
                .p_3()
                .rounded_lg()
                .bg(theme.secondary)
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(muted)
                .child(error)
        }))
        .child(panel)
}

/// The core is not running: why, if it failed, then what a switch starts it with. The switches are
/// in the page header, as on every other page.
fn stopped(
    model: &Entity<Model>,
    m: &Model,
    preview: &Entity<PreviewView>,
    theme: &Theme,
    cx: &Context<MainView>,
) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    // Not a cached view: the page fades in, and a cached view would replay its first, faded frame.
    let preview = m.preview.is_some().then(|| preview.clone());
    Some(v_flex().flex_1().min_h_0().gap_4()
        .children(failure(model, status, theme, cx).map(|failure| div().flex_shrink_0().child(failure)))
        .child(div().flex_shrink_0().child(launch(model, m, theme, cx)))
        .children(preview))
}

/// What went wrong with the last start or run, on one line; the details open in a dialog.
fn failure(model: &Entity<Model>, status: &helper_api::proto::Status, theme: &Theme, cx: &Context<MainView>) -> Option<impl IntoElement> {
    let details = super::failure(status)?;
    let danger = theme.danger;
    let dismiss = model.clone();
    let model = model.clone();
    let open = details.clone();
    Some(
        h_flex()
            .id("core-failure")
            .role(Role::Group)
            .aria_label(details.title.clone())
            .px_4()
            .py_3()
            .gap_3()
            .rounded_xl()
            .border_1()
            .border_color(danger.opacity(0.3))
            .bg(danger.opacity(0.05))
            .child(div().flex_shrink_0().text_color(danger).child(Icon::new(AnyIcon::TriangleAlert).size(px(16.))))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(details.title.clone()))
                    .when(!details.reason.is_empty(), |el| {
                        let line = details.reason.lines().next().unwrap_or_default().to_owned();
                        el.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(line))
                    }),
            )
            .child(
                super::widgets::action_button("core-failure-details", cx)
                    .label("详情")
                    .on_click(move |_, window, cx| details::open(model.clone(), open.clone(), window, cx)),
            )
            .child(
                div()
                    .id("core-failure-close")
                    .role(Role::Button)
                    .aria_label("关闭")
                    .flex_shrink_0()
                    .p_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.foreground.opacity(0.08)))
                    .on_click(move |_, _, cx| dismiss.update(cx, |m, cx| m.dismiss_failure(cx)))
                    .child(Icon::new(IconName::Close).size(px(14.))),
            ),
    )
}

/// What a switch starts the core with, as rows of a settings group: the profile, and the address of the local
/// proxy the system proxy points at (a click on the icon copies it; the row leads to its settings
/// on the core page).
fn launch(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let row = |icon: Icon, color: Hsla, title: &'static str, detail: SharedString, control: AnyElement| {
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

    let check = m.preview.as_ref().filter(|p| p.outline.is_ok()).map(|p| super::summary::check_capsule(p.check.as_ref(), theme));
    let profile = h_flex()
        .gap_3()
        .children(check)
        .child(div().w(px(CONTROL_WIDTH)).child(profile_picker("stopped-profile", model, m, px(CONTROL_WIDTH))))
        .into_any_element();
    let summary = m.selected_profile().map(summary).unwrap_or_default();

    let address = format!("127.0.0.1:{}", m.preferred_proxy_port());
    let detail: SharedString = if m.overrides().proxy_lan {
        match m.lan_ip {
            Some(ip) => format!("HTTP · SOCKS5 · 局域网 {ip}:{}", m.preferred_proxy_port()).into(),
            None => "HTTP · SOCKS5 · 局域网".into(),
        }
    } else {
        "HTTP · SOCKS5".into()
    };
    let copy = {
        let address = address.clone();
        div()
            .id("copy-proxy-address")
            .role(Role::Button)
            .aria_label(SharedString::from(format!("复制系统代理地址 {address}")))
            .flex_shrink_0()
            .p_1()
            .rounded_sm()
            .cursor_pointer()
            .text_color(muted)
            .hover(|s| s.bg(theme.foreground.opacity(0.06)))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(address.clone()));
            })
            .child(Icon::new(IconName::Copy).size(px(13.)))
    };
    // Same width and height as the profile trigger above it, recessed to read as a value slot.
    let port = h_flex()
        .w(px(CONTROL_WIDTH))
        .h(px(34.))
        .pl_3()
        .pr_1p5()
        .rounded_lg()
        .border_1()
        .border_color(theme.border.opacity(0.6))
        .bg(theme.foreground.opacity(0.03))
        .text_sm()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.foreground.opacity(0.9))
        .child(div().flex_1().min_w_0().truncate().child(address))
        .child(copy)
        .into_any_element();
    let proxy = row(Icon::new(AnyIcon::EthernetPort), inbound_color(), "系统代理", detail, port)
        .id("local-proxy")
        .role(Role::Button)
        .aria_label("系统代理设置")
        .cursor_pointer()
        .rounded_b(px(12.))
        .hover(|s| s.bg(theme.foreground.opacity(0.025)))
        .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Network, window, cx)));

    card(theme)
        .id("launch")
        .role(Role::Group)
        .aria_label("启动设置")
        .p_0()
        .gap_0()
        .child(row(Icon::new(AppIcon::LocalProfile), sky_color(), "当前配置", summary, profile))
        .child(div().h(px(1.)).bg(theme.border.opacity(0.55)))
        .child(proxy)
}

/// Where a profile comes from and, for a remote one, how fresh.
fn summary(profile: &Profile) -> SharedString {
    let kind = format::profile_kind(profile);
    match profile.remote() {
        Some(remote) => format!("{kind} · {}", format::updated_ago(format::now_ms() - remote.last_updated)).into(),
        None => kind.into(),
    }
}

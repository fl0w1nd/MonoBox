//! The overview page: helperd and core problems, the running core's facts and mode, traffic cards
//! and chart, and the traffic ranking by host, outbound or process.

use app_state::core::connections::TopBy;
use app_state::core::Modes;
use app_state::format;
use app_state::helper::Connection;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Disableable, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled,
    div, px,
};
use helper_api::proto::CoreState;

use super::widgets::{bar, card, card_title, dot, fact, sparkline, traffic_chart};
use super::{MainView, state_text};
use crate::model::Model;

const TOP_BY: [(TopBy, &str); 3] = [(TopBy::Host, "域名"), (TopBy::Outbound, "出站"), (TopBy::Process, "进程")];
const TOP_ROWS: usize = 8;

pub fn overview(model: &Entity<Model>, m: &Model, top_by: TopBy, theme: &Theme, cx: &Context<MainView>) -> AnyElement {
    let mut page = v_flex().gap_4();
    if let Some(notice) = helper_notice(model, m, theme) {
        page = page.child(notice);
    }
    if let Some(problem) = core_problem(model, m, theme) {
        page = page.child(problem);
    }
    let Some(t) = m.runtime.traffic else {
        return page.into_any_element();
    };
    let (up, down) = (theme.chart_2, theme.chart_1);
    let history = &m.runtime.history;

    let stat = |label: &'static str, color: Option<gpui_kit::Hsla>, value: String, sub: String| {
        card(theme)
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(h_flex().gap_1p5().children(color.map(dot)).child(card_title(label, theme)))
            .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(value))
            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(sub))
    };
    let (active, kept) = {
        let table = m.connections.borrow();
        (table.active(), table.len())
    };
    let stats = h_flex()
        .id("traffic")
        .role(Role::Group)
        .aria_label("流量")
        .gap_3()
        .items_start()
        .child(
            stat("上传", Some(up), format::rate(t.up), format!("共 {}", format::bytes(t.up_total)))
                .child(sparkline(history, |r| r.up, up)),
        )
        .child(
            stat("下载", Some(down), format::rate(t.down), format!("共 {}", format::bytes(t.down_total)))
                .child(sparkline(history, |r| r.down, down)),
        )
        .child(stat("活跃连接", None, active.max(t.connections as usize).to_string(), format!("连接页保留 {kept} 条")))
        .child(stat(
            "总流量",
            None,
            format::bytes(t.up_total + t.down_total),
            format!("核心内存 {}", format::bytes(t.memory)),
        ));

    let chart = card(theme)
        .id("traffic-history")
        .role(Role::Group)
        .aria_label("流量曲线")
        .child(
            h_flex()
                .gap_3()
                .child(card_title("流量", theme))
                .child(div().flex_1())
                .child(legend("下载", down, theme))
                .child(legend("上传", up, theme))
                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("最近 {} 秒", app_state::core::HISTORY))),
        )
        .child(traffic_chart(history, up, down));

    page.child(facts(model, m, theme)).child(stats).child(chart).child(top(m, top_by, theme, cx)).into_any_element()
}

fn legend(label: &'static str, color: gpui_kit::Hsla, theme: &Theme) -> impl IntoElement {
    h_flex().gap_1().text_xs().text_color(theme.muted_foreground).child(dot(color)).child(label)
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
        card(theme)
            .id("helper-notice")
            .role(Role::Group)
            .aria_label("helperd")
            .flex_row()
            .items_center()
            .border_color(theme.warning)
            .child(div().flex_1().min_w_0().text_sm().child(text))
            .child(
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

/// The core is stopped, failing, or runs a rewritten profile: say so, with a way out.
fn core_problem(model: &Entity<Model>, m: &Model, theme: &Theme) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    let crashed = matches!(status.state(), CoreState::Fatal | CoreState::Backoff);
    let stopped = status.state() == CoreState::Stopped;
    if !crashed && !stopped && status.last_error.is_empty() && status.rewrites.is_empty() {
        return None;
    }
    let muted = theme.muted_foreground;
    let mut card = card(theme).id("core").role(Role::Group).aria_label("核心状态").gap_2();
    if crashed || !status.last_error.is_empty() {
        card = card.border_color(theme.danger);
    }
    let headline = match (stopped, m.settings.selected.as_deref()) {
        (true, Some(profile)) => format!("核心未运行 · 将使用配置“{profile}”"),
        (true, None) => "核心未运行 · 先在“配置”页导入一个配置".into(),
        _ => state_text(status),
    };
    let model_ = model.clone();
    card = card.child(
        h_flex()
            .gap_3()
            .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(headline))
            .when(stopped, |el| {
                el.child(
                    Button::new("start-core")
                        .primary()
                        .small()
                        .label("启动")
                        .loading(m.busy)
                        .disabled(!m.connected() || m.busy || m.settings.selected.is_none())
                        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.start(cx))),
                )
            }),
    );
    if !status.last_error.is_empty() {
        card = card.child(div().text_sm().text_color(theme.danger).child(status.last_error.clone()));
    }
    if let (true, Some(exit)) = (crashed, &status.last_exit)
        && !exit.stderr_tail.is_empty()
    {
        card = card.child(
            div()
                .p_2()
                .rounded_md()
                .bg(theme.secondary)
                .text_xs()
                .font_family("Menlo")
                .text_color(muted)
                .whitespace_normal()
                .child(exit.stderr_tail.clone()),
        );
    }
    for rewrite in &status.rewrites {
        card = card.child(div().text_xs().text_color(muted).child(format!("配置改写：{rewrite}")));
    }
    Some(card)
}

/// Profile, mode, core version and endpoint of the running core.
fn facts(model: &Entity<Model>, m: &Model, theme: &Theme) -> impl IntoElement {
    let Connection::Connected { status, .. } = &m.connection else { return div().into_any_element() };
    let profile = m.settings.selected.clone().unwrap_or_else(|| "—".into());
    let api = status.api.as_ref().map_or("—".into(), |api| format!("127.0.0.1:{}", api.port));
    card(theme)
        .id("facts")
        .role(Role::Group)
        .aria_label("运行信息")
        .flex_row()
        .items_center()
        .gap_8()
        .child(fact("配置", profile, theme))
        .children(m.runtime.modes.as_ref().map(|modes| {
            v_flex()
                .gap_0p5()
                .child(div().text_xs().text_color(theme.muted_foreground).child("模式"))
                .child(mode_picker(model, modes))
        }))
        .child(fact("核心", format!("sing-box {}", status.core_version), theme))
        .child(fact("进程", status.pid.to_string(), theme))
        .child(fact("API", api, theme))
        .into_any_element()
}

fn mode_picker(model: &Entity<Model>, modes: &Modes) -> impl IntoElement {
    let list = modes.list.clone();
    let model = model.clone();
    TabBar::new("mode")
        .segmented()
        .xsmall()
        .selected_index(modes.list.iter().position(|m| *m == modes.current).unwrap_or(0))
        .children(modes.list.iter().map(|mode| Tab::new().label(mode.clone())))
        .on_click(move |index, _, cx| {
            if let Some(mode) = list.get(*index) {
                model.update(cx, |m, cx| m.set_mode(mode, cx));
            }
        })
}

/// Traffic of the kept connections grouped by host, outbound or process.
fn top(m: &Model, top_by: TopBy, theme: &Theme, cx: &Context<MainView>) -> impl IntoElement {
    let rows = m.connections.borrow().top(top_by, TOP_ROWS);
    let max = rows.first().map_or(1, |u| u.total().max(1));
    let header = h_flex()
        .gap_3()
        .child(card_title("流量排行", theme))
        .child(div().text_xs().text_color(theme.muted_foreground).child("按连接页保留的连接统计"))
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
        div().text_sm().text_color(theme.muted_foreground).child(text).into_any_element()
    } else {
        v_flex()
            .id("top-list")
            .role(Role::List)
            .aria_label("流量排行")
            .gap_2()
            .children(rows.into_iter().enumerate().map(|(i, u)| {
                h_flex()
                    .id(("top", i))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(u.name.clone()))
                    .gap_3()
                    .text_sm()
                    .child(div().w(px(220.)).flex_shrink_0().truncate().child(u.name.clone()))
                    .child(div().flex_1().min_w_0().child(bar(u.total() as f32 / max as f32, theme.chart_1, theme)))
                    .child(div().w(px(80.)).flex_shrink_0().text_right().child(format::bytes(u.total())))
                    .child(
                        div()
                            .w(px(56.))
                            .flex_shrink_0()
                            .text_right()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} 条", u.connections)),
                    )
            }))
            .into_any_element()
    };
    card(theme).id("top").role(Role::Group).aria_label("流量排行").child(header).child(body)
}

//! The main window, in tabs: overview (helperd and core status, start/stop, the system proxy
//! switch, mode and traffic), proxy groups, connections, log, and profiles.

mod connections;
mod logs;

use app_state::core::{self as core_state, Group, Item, Rate, Snapshot};
use app_state::format;
use app_state::helper::Connection;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use helper_api::proto::{self, CoreState};

use self::connections::ConnectionsView;
use self::logs::LogsView;
use crate::model::Model;

const TABS: [&str; 5] = ["概览", "代理", "连接", "日志", "配置"];

pub struct MainView {
    model: Entity<Model>,
    tab: usize,
    connections: Entity<ConnectionsView>,
    logs: Entity<LogsView>,
}

impl MainView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let connections = cx.new(|cx| ConnectionsView::new(model.clone(), window, cx));
        let logs = cx.new(|cx| LogsView::new(model.clone(), window, cx));
        Self { model, tab: 0, connections, logs }
    }
}

fn state_text(status: &proto::Status) -> String {
    match status.state() {
        CoreState::Stopped => "已停止".into(),
        CoreState::Checking => "检查配置…".into(),
        CoreState::Starting => "启动中…".into(),
        CoreState::Started => "运行中".into(),
        CoreState::Replacing => "切换配置…".into(),
        CoreState::Stopping => "停止中…".into(),
        CoreState::Backoff => {
            format!("已崩溃，{} 秒后第 {} 次重启", status.retry_in_ms.div_ceil(1000), status.backoff_attempt)
        }
        CoreState::Fatal => "已失败".into(),
    }
}

fn connection_text(connection: &Connection) -> String {
    match connection {
        Connection::Connecting => "正在连接 helperd…".into(),
        Connection::NotInstalled => "helperd 未安装".into(),
        Connection::Unreachable(error) => format!("连不上 helperd：{error}"),
        Connection::Connected { version, .. } => format!("helperd {version}"),
    }
}

/// The official clients' thresholds: under 800 ms good, under 1500 ms medium.
fn delay_color(delay: u32, theme: &Theme) -> Hsla {
    match delay {
        0..800 => theme.success,
        800..1500 => theme.warning,
        _ => theme.danger,
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        // The lists scroll themselves; the other tabs scroll as a whole.
        let scrolling = |content: AnyElement| div().id("content").size_full().overflow_y_scroll().child(content).into_any_element();
        let content = match self.tab {
            0 => scrolling(overview(&self.model, m, theme)),
            1 => scrolling(groups(&self.model, &m.runtime, theme)),
            2 => self.connections.clone().into_any_element(),
            3 => self.logs.clone().into_any_element(),
            _ => scrolling(profiles(&self.model, m, theme)),
        };
        let message = m.message.clone().map(|msg| {
            div()
                .id("message")
                .text_sm()
                .text_color(if msg.error { theme.danger } else { theme.muted_foreground })
                .role(Role::Status)
                .aria_label(msg.text.clone())
                .child(msg.text)
        });

        v_flex()
            .id("main")
            .role(Role::Application)
            .aria_label("gpui-box")
            .size_full()
            .p_5()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xl().font_weight(FontWeight::BOLD).child("gpui-box"))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(connection_text(&m.connection))),
            )
            .child(
                TabBar::new("tabs")
                    .underline()
                    .selected_index(self.tab)
                    .children(TABS.map(|t| Tab::new().label(t)))
                    .on_click(cx.listener(|this, index, _, cx| {
                        this.tab = *index;
                        cx.notify();
                    })),
            )
            .children(message)
            .child(div().flex_1().min_h_0().child(content))
    }
}

fn overview(model: &Entity<Model>, m: &Model, theme: &Theme) -> AnyElement {
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let status = match &m.connection {
        Connection::Connected { status, .. } => Some(status.clone()),
        _ => None,
    };

    // helperd missing, unreachable or different from the bundled one.
    let helper_notice: Option<(&str, &str)> = match &m.connection {
        Connection::NotInstalled => {
            Some(("需要先安装 helperd：它以 root 运行，负责启停 sing-box 和设置系统代理。", "安装 helperd"))
        }
        Connection::Unreachable(_) => Some(("连不上 helperd，可以重新安装试试。", "重新安装 helperd")),
        Connection::Connected { .. } if m.outdated => {
            Some(("已安装的 helperd 或 sing-box 与本 app 内置的不同。", "更新 helperd"))
        }
        _ => None,
    };
    let helper_notice = helper_notice.map(|(text, action)| {
        let model = model.clone();
        h_flex()
            .id("helper-notice")
            .role(Role::Group)
            .aria_label("helperd")
            .gap_3()
            .p_3()
            .rounded_md()
            .bg(theme.secondary)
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
            )
    });

    // Core status.
    let mut core = v_flex().gap_1().id("core").role(Role::Group).aria_label("核心状态");
    match &status {
        Some(status) => {
            core = core.child(
                div()
                    .id("core-state")
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .role(Role::Label)
                    .aria_label(state_text(status))
                    .child(state_text(status)),
            );
            if let Some(api) = &status.api {
                core = core.child(div().text_sm().text_color(muted).child(format!(
                    "sing-box {} · pid {} · API 127.0.0.1:{}",
                    status.core_version, status.pid, api.port
                )));
            }
            if !status.last_error.is_empty() {
                core = core.child(div().text_sm().text_color(danger).child(status.last_error.clone()));
            }
            let crashed = matches!(status.state(), CoreState::Fatal | CoreState::Backoff);
            if let (true, Some(exit)) = (crashed, &status.last_exit)
                && !exit.stderr_tail.is_empty()
            {
                core = core.child(
                    div()
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(muted)
                        .whitespace_normal()
                        .child(exit.stderr_tail.clone()),
                );
            }
            for rewrite in &status.rewrites {
                core = core.child(div().text_xs().text_color(muted).child(format!("配置改写：{rewrite}")));
            }
        }
        None => core = core.child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("—")),
    }

    // Controls.
    let can_act = m.connected() && !m.busy;
    let running = m.running();
    let start_label = if running { "应用所选配置" } else { "启动" };
    let model_ = model.clone();
    let start = Button::new("start")
        .primary()
        .label(start_label)
        .loading(m.busy)
        .disabled(!can_act || m.settings.selected.is_none())
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.start(cx)));
    let model_ = model.clone();
    let restart = Button::new("restart")
        .label("重启")
        .disabled(!can_act || !running)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.restart(cx)));
    let model_ = model.clone();
    let stop = Button::new("stop")
        .danger()
        .label("停止")
        .disabled(!can_act || !running)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.stop(cx)));

    let model_ = model.clone();
    let proxy_switch = Switch::new("system-proxy")
        .label("系统代理")
        .checked(m.settings.system_proxy)
        .on_click(move |on, _, cx| model_.update(cx, |m, cx| m.set_system_proxy(*on, cx)));
    let proxy_detail: Option<(String, bool)> = match (m.settings.system_proxy, &m.proxy) {
        (false, _) => None,
        (true, None) => Some(("等待 helperd…".into(), false)),
        (true, Some(state)) if !state.error.is_empty() => Some((state.error.clone(), true)),
        (true, Some(state)) if !state.applied.is_empty() => Some((format!("已设置：{}", state.applied.join("、")), false)),
        (true, Some(_)) => Some(("核心运行后生效".into(), false)),
    };
    let proxy = v_flex().gap_1().child(proxy_switch).children(
        proxy_detail.map(|(text, error)| div().text_sm().text_color(if error { danger } else { muted }).child(text)),
    );

    v_flex()
        .gap_4()
        .children(helper_notice)
        .child(core)
        .child(h_flex().gap_2().child(start).child(restart).child(stop))
        .child(proxy)
        .children(m.runtime.modes.as_ref().map(|modes| mode_picker(model, modes, theme)))
        .children(m.runtime.traffic.map(|t| traffic(t, theme)))
        .when(m.runtime.traffic.is_some(), |el| el.child(traffic_chart(&m.runtime, theme)))
        .into_any_element()
}

fn mode_picker(model: &Entity<Model>, modes: &app_state::core::Modes, theme: &Theme) -> impl IntoElement {
    let list = modes.list.clone();
    let model = model.clone();
    v_flex()
        .gap_1()
        .child(div().text_sm().text_color(theme.muted_foreground).child("模式"))
        .child(
            TabBar::new("mode")
                .segmented()
                .small()
                .selected_index(modes.list.iter().position(|m| *m == modes.current).unwrap_or(0))
                .children(modes.list.iter().map(|mode| Tab::new().label(mode.clone())))
                .on_click(move |index, _, cx| {
                    if let Some(mode) = list.get(*index) {
                        model.update(cx, |m, cx| m.set_mode(mode, cx));
                    }
                }),
        )
}

fn traffic(t: app_state::core::Traffic, theme: &Theme) -> impl IntoElement {
    let stat = |label: &'static str, value: String, total: Option<String>| {
        v_flex()
            .flex_1()
            .gap_0p5()
            .p_3()
            .rounded_md()
            .bg(theme.secondary)
            .child(div().text_xs().text_color(theme.muted_foreground).child(label))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(value))
            .children(total.map(|t| div().text_xs().text_color(theme.muted_foreground).child(t)))
    };
    h_flex()
        .id("traffic")
        .role(Role::Group)
        .aria_label("流量")
        .gap_2()
        .child(stat("上传", format::rate(t.up), Some(format!("共 {}", format::bytes(t.up_total)))))
        .child(stat("下载", format::rate(t.down), Some(format!("共 {}", format::bytes(t.down_total)))))
        .child(stat("连接", t.connections.to_string(), Some(format!("内存 {}", format::bytes(t.memory)))))
}

/// Upload and download over the last [`core_state::HISTORY`] seconds, newest on the right.
fn traffic_chart(runtime: &Snapshot, theme: &Theme) -> impl IntoElement {
    // Zeros before the history starts, so the newest point is always on the right.
    let padding = core_state::HISTORY.saturating_sub(runtime.history.len());
    let rates = std::iter::repeat_n(Rate::default(), padding).chain(runtime.history.iter().copied());
    let points: Vec<(usize, Rate)> = rates.enumerate().map(|(i, r)| (core_state::HISTORY - 1 - i, r)).collect();
    let (up, down) = (theme.chart_2, theme.chart_1);
    let chart = AreaChart::new(points)
        .id("traffic-chart")
        .appear(false)
        .x(|(ago, _)| SharedString::from(format!("{ago}")))
        .x_axis(false)
        .y(|(_, r)| r.down as f64)
        .stroke(down)
        .fill(down.opacity(0.15))
        .name("下载")
        .y(|(_, r)| r.up as f64)
        .stroke(up)
        .fill(up.opacity(0.15))
        .name("上传")
        .linear()
        .y_axis(true)
        .y_tick_count(3)
        .y_tick_format(|v| format::rate(v.max(0.0) as u64))
        .tooltip_title(|(ago, _)| SharedString::from(if *ago == 0 { "现在".into() } else { format!("{ago} 秒前") }))
        .tooltip_value(|_, _, v| SharedString::from(format::rate(v.max(0.0) as u64)));
    v_flex()
        .id("traffic-history")
        .role(Role::Group)
        .aria_label("流量曲线")
        .gap_1()
        .child(
            h_flex()
                .gap_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("最近 {} 秒", core_state::HISTORY))
                .child(h_flex().gap_1().child(div().size(px(8.)).rounded_full().bg(down)).child("下载"))
                .child(h_flex().gap_1().child(div().size(px(8.)).rounded_full().bg(up)).child("上传")),
        )
        .child(div().h(px(140.)).child(chart))
}

fn groups(model: &Entity<Model>, runtime: &Snapshot, theme: &Theme) -> AnyElement {
    if runtime.groups.is_empty() {
        let text = if runtime.traffic.is_some() { "这个配置没有代理组。" } else { "核心运行后显示代理组。" };
        return div().text_sm().text_color(theme.muted_foreground).child(text).into_any_element();
    }
    v_flex()
        .id("groups")
        .role(Role::List)
        .aria_label("代理组")
        .gap_3()
        .children(runtime.groups.iter().enumerate().map(|(i, g)| group(model, i, g, runtime, theme)))
        .into_any_element()
}

fn group(model: &Entity<Model>, i: usize, g: &Group, runtime: &Snapshot, theme: &Theme) -> impl IntoElement {
    let testing = runtime.testing.contains(&g.tag);
    let (toggle_model, test_model) = (model.clone(), model.clone());
    let (toggle_tag, test_tag) = (g.tag.clone(), g.tag.clone());
    let header = h_flex()
        .id(("group-header", i))
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{} {}", if g.expanded { "收起" } else { "展开" }, g.tag)))
        .gap_2()
        .cursor_pointer()
        .on_click(move |_, _, cx| toggle_model.update(cx, |m, cx| m.toggle_group(&toggle_tag, cx)))
        .child(if g.expanded { IconName::ChevronDown } else { IconName::ChevronRight })
        .child(div().font_weight(FontWeight::SEMIBOLD).child(g.tag.clone()))
        .child(div().text_xs().text_color(theme.muted_foreground).child(g.kind.clone()))
        .child(div().flex_1().min_w_0().truncate().text_sm().text_color(theme.muted_foreground).child(g.selected.clone()))
        .child(
            Button::new(("url-test", i))
                .ghost()
                .xsmall()
                .label("测速")
                .loading(testing)
                .disabled(testing)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    test_model.update(cx, |m, cx| m.url_test(&test_tag, cx))
                }),
        );
    v_flex()
        .id(("group", i))
        .role(Role::ListItem)
        .aria_label(SharedString::from(g.tag.clone()))
        .gap_2()
        .child(header)
        .when(g.expanded, |el| {
            el.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(g.items.iter().enumerate().map(|(j, item)| group_item(model, (i, j), g, item, theme))),
            )
        })
}

fn group_item(model: &Entity<Model>, id: (usize, usize), g: &Group, item: &Item, theme: &Theme) -> impl IntoElement {
    let selected = item.tag == g.selected;
    let clickable = g.selectable && !selected;
    let (model, group_tag, item_tag) = (model.clone(), g.tag.clone(), item.tag.clone());
    v_flex()
        .id(SharedString::from(format!("item-{}-{}", id.0, id.1)))
        .role(Role::Button)
        .aria_label(SharedString::from(item.tag.clone()))
        .w(px(156.))
        .gap_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(if selected { theme.primary } else { theme.border })
        .when(selected, |el| el.bg(theme.list_active))
        .when(clickable, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.select_outbound(&group_tag, &item_tag, cx)))
        })
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(item.tag.clone()))
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .child(div().text_color(theme.muted_foreground).child(item.kind.clone()))
                .children(item.delay.map(|d| {
                    div().font_weight(FontWeight::SEMIBOLD).text_color(delay_color(d, theme)).child(format!("{d}ms"))
                })),
        )
}

fn profiles(model: &Entity<Model>, m: &Model, theme: &Theme) -> AnyElement {
    let muted = theme.muted_foreground;
    let selected = m.settings.selected.clone();
    let model_ = model.clone();
    let import = Button::new("import").small().label("导入…").on_click(move |_, _, cx| model_.update(cx, |m, cx| m.import(cx)));
    let rows: Vec<AnyElement> = m
        .list
        .iter()
        .enumerate()
        .map(|(i, profile)| {
            let is_selected = selected.as_deref() == Some(profile.name.as_str());
            let name: SharedString = profile.name.clone().into();
            let subtitle = profile.proxy_inbound.clone().unwrap_or_else(|| "没有 mixed/http/socks 入站，不能设系统代理".into());
            let (select_model, remove_model) = (model.clone(), model.clone());
            let (select_name, remove_name) = (name.clone(), name.clone());
            h_flex()
                .id(("profile", i))
                .role(Role::ListItem)
                .aria_label(name.clone())
                .px_3()
                .py_2()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .when(is_selected, |el| el.bg(theme.list_active))
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, _, cx| select_model.update(cx, |m, cx| m.select(&select_name, cx)))
                .child(
                    v_flex()
                        .flex_1()
                        .child(div().font_weight(FontWeight::MEDIUM).child(name))
                        .child(div().text_xs().text_color(muted).child(subtitle)),
                )
                .child(
                    Button::new(("remove", i))
                        .ghost()
                        .xsmall()
                        .label("删除")
                        .on_click(move |_, _, cx| remove_model.update(cx, |m, cx| m.remove(&remove_name, cx))),
                )
                .into_any_element()
        })
        .collect();
    let empty = rows.is_empty().then(|| div().text_sm().text_color(muted).child("还没有配置。点“导入…”选择 sing-box JSON 文件。"));
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .child(div().text_sm().text_color(muted).child("选中的配置在下次启动或“应用所选配置”时生效。"))
                .child(import),
        )
        .child(v_flex().id("profiles").role(Role::List).aria_label("配置列表").gap_1().children(rows).children(empty))
        .into_any_element()
}

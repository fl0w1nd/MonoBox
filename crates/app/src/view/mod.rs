//! The main window: a sidebar of pages (overview, connections, log, proxy groups, profiles) with
//! the core's controls at its foot, and the page under a header with status pills.

mod connections;
mod logs;
mod overview;
mod profiles;
mod proxies;
mod widgets;

use app_state::core::connections::TopBy;
use app_state::helper::Connection;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use helper_api::proto::{self, CoreState};

use self::connections::ConnectionsView;
use self::logs::LogsView;
use self::widgets::pill;
use crate::model::Model;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Overview,
    Connections,
    Logs,
    Proxies,
    Profiles,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Overview => "概览",
            Page::Connections => "连接",
            Page::Logs => "日志",
            Page::Proxies => "策略组",
            Page::Profiles => "配置",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Page::Overview => IconName::LayoutDashboard,
            Page::Connections => IconName::Network,
            Page::Logs => IconName::SquareTerminal,
            Page::Proxies => IconName::Globe,
            Page::Profiles => IconName::FileText,
        }
    }
}

/// The sidebar's sections.
const NAV: [(&str, &[Page]); 3] = [
    ("活动", &[Page::Overview, Page::Connections, Page::Logs]),
    ("代理", &[Page::Proxies]),
    ("设置", &[Page::Profiles]),
];

pub struct MainView {
    model: Entity<Model>,
    pub(crate) page: Page,
    pub(crate) top_by: TopBy,
    connections: Entity<ConnectionsView>,
    logs: Entity<LogsView>,
}

impl MainView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        // Light or dark with the system.
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |_, window, cx| Theme::sync_system_appearance(Some(window), cx)).detach();
        let connections = cx.new(|cx| ConnectionsView::new(model.clone(), window, cx));
        let logs = cx.new(|cx| LogsView::new(model.clone(), window, cx));
        Self { model, page: Page::Overview, top_by: TopBy::Host, connections, logs }
    }
}

pub(crate) fn state_text(status: &proto::Status) -> String {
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

/// Short core state for the pill and the sidebar, with its color.
fn core_badge(connection: &Connection, theme: &Theme) -> (String, Hsla) {
    match connection {
        Connection::Connecting => ("正在连接 helperd".into(), theme.muted_foreground),
        Connection::NotInstalled => ("helperd 未安装".into(), theme.danger),
        Connection::Unreachable(_) => ("helperd 连不上".into(), theme.danger),
        Connection::Connected { status, .. } => {
            let color = match status.state() {
                CoreState::Started => theme.success,
                CoreState::Stopped => theme.muted_foreground,
                CoreState::Fatal | CoreState::Backoff => theme.danger,
                _ => theme.warning,
            };
            let text = match status.state() {
                CoreState::Backoff => "已崩溃，等待重启".into(),
                _ => state_text(status),
            };
            (text, color)
        }
    }
}

impl MainView {
    fn sidebar(&self, m: &Model, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let nav = NAV.iter().map(|(section, pages)| {
            v_flex()
                .gap_0p5()
                .child(div().px_2().pb_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(*section))
                .children(pages.iter().map(|&page| {
                    let active = self.page == page;
                    h_flex()
                        .id(page.title())
                        .role(Role::Tab)
                        .aria_label(page.title())
                        .h(px(30.))
                        .px_2()
                        .gap_2()
                        .rounded_md()
                        .text_sm()
                        .cursor_pointer()
                        .when(active, |el| {
                            el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground).font_weight(FontWeight::MEDIUM)
                        })
                        .when(!active, |el| el.hover(|s| s.bg(theme.sidebar_accent.opacity(0.5))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.page = page;
                            cx.notify();
                        }))
                        .child(div().text_color(if active { theme.sidebar_accent_foreground } else { theme.muted_foreground }).child(page.icon()))
                        .child(page.title())
                }))
        });

        v_flex()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("导航")
            .w(px(208.))
            .flex_shrink_0()
            .h_full()
            .pt(px(52.))
            .px_3()
            .pb_3()
            .gap_5()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .text_color(theme.sidebar_foreground)
            .child(
                h_flex()
                    .px_2()
                    .gap_2()
                    .items_baseline()
                    .child(div().text_lg().font_weight(FontWeight::BOLD).child("gpui-box"))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(env!("CARGO_PKG_VERSION"))),
            )
            .children(nav)
            .child(div().flex_1())
            .child(self.core_controls(m, theme))
    }

    /// The selected profile, the core's state and start / restart / stop.
    fn core_controls(&self, m: &Model, theme: &Theme) -> impl IntoElement {
        let (state, color) = core_badge(&m.connection, theme);
        let can_act = m.connected() && !m.busy;
        let running = m.running();
        let (start_model, restart_model, stop_model) = (self.model.clone(), self.model.clone(), self.model.clone());
        let buttons = if running {
            h_flex()
                .gap_1()
                .child(
                    Button::new("restart")
                        .small()
                        .flex_1()
                        .icon(IconName::RotateCw)
                        .label("重启")
                        .disabled(!can_act)
                        .on_click(move |_, _, cx| restart_model.update(cx, |m, cx| m.restart(cx))),
                )
                .child(
                    Button::new("stop")
                        .small()
                        .flex_1()
                        .danger()
                        .icon(IconName::Square)
                        .label("停止")
                        .loading(m.busy)
                        .disabled(!can_act)
                        .on_click(move |_, _, cx| stop_model.update(cx, |m, cx| m.stop(cx))),
                )
        } else {
            h_flex().child(
                Button::new("start")
                    .small()
                    .flex_1()
                    .primary()
                    .icon(IconName::Play)
                    .label("启动")
                    .loading(m.busy)
                    .disabled(!can_act || m.settings.selected.is_none())
                    .on_click(move |_, _, cx| start_model.update(cx, |m, cx| m.start(cx))),
            )
        };
        let profile = m.settings.selected.clone().unwrap_or_else(|| "未选择配置".into());
        v_flex()
            .id("core-controls")
            .role(Role::Group)
            .aria_label("核心")
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(theme.sidebar_border)
            .bg(theme.background)
            .child(
                h_flex()
                    .gap_2()
                    .child(widgets::dot(color))
                    .child(
                        div()
                            .id("core-state")
                            .role(Role::Label)
                            .aria_label(SharedString::from(state.clone()))
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(state),
                    ),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(profile))
            .child(buttons)
    }

    /// Page title, its subtitle, and the core and system proxy pills.
    fn header(&self, m: &Model, theme: &Theme) -> impl IntoElement {
        let (state, color) = core_badge(&m.connection, theme);
        let subtitle = match &m.connection {
            Connection::Connected { version, status } if status.state() == CoreState::Started => {
                format!("{} · sing-box {} · helperd {version}", m.settings.selected.as_deref().unwrap_or("—"), status.core_version)
            }
            Connection::Connected { version, .. } => format!("helperd {version}"),
            _ => String::new(),
        };

        let on = m.settings.system_proxy;
        let applied = m.proxy.as_ref().is_some_and(|p| !p.applied.is_empty() && p.error.is_empty());
        let failed = m.proxy.as_ref().is_some_and(|p| !p.error.is_empty());
        let proxy_color = match (on, applied, failed) {
            (false, _, _) => theme.muted_foreground,
            (true, _, true) => theme.danger,
            (true, true, _) => theme.success,
            (true, false, _) => theme.warning,
        };
        let model = self.model.clone();
        let proxy_pill = pill(if on { "系统代理 开" } else { "系统代理 关" }, proxy_color, theme)
            .id("system-proxy")
            .role(Role::Switch)
            .aria_label("系统代理")
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.set_system_proxy(!on, cx)));

        h_flex()
            .gap_3()
            .items_end()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_2xl().font_weight(FontWeight::BOLD).child(self.page.title()))
                    .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(subtitle)),
            )
            .child(pill(state, color, theme).id("core-pill").role(Role::Status).aria_label("核心状态"))
            .child(proxy_pill)
    }

    /// The last action's result, and what is wrong with the system proxy.
    fn notices(&self, m: &Model, theme: &Theme) -> Vec<AnyElement> {
        let mut notices = Vec::new();
        if let Some(msg) = &m.message {
            notices.push(
                div()
                    .id("message")
                    .text_sm()
                    .text_color(if msg.error { theme.danger } else { theme.muted_foreground })
                    .role(Role::Status)
                    .aria_label(msg.text.clone())
                    .child(msg.text.clone())
                    .into_any_element(),
            );
        }
        let proxy = match (m.settings.system_proxy, &m.proxy) {
            (true, Some(state)) if !state.error.is_empty() => Some((format!("系统代理：{}", state.error), true)),
            (true, Some(state)) if !state.applied.is_empty() => None,
            (true, _) if m.running() => Some(("系统代理等待核心就绪…".into(), false)),
            _ => None,
        };
        if let Some((text, error)) = proxy {
            notices.push(
                div()
                    .text_sm()
                    .text_color(if error { theme.danger } else { theme.muted_foreground })
                    .child(text)
                    .into_any_element(),
            );
        }
        notices
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        // The lists scroll themselves; the other pages scroll as a whole.
        let scrolling = |content: AnyElement| {
            // At least as tall as the pane, so a page can stretch a card over the space left.
            div()
                .id("content")
                .size_full()
                .overflow_y_scrollbar()
                .child(v_flex().min_h_full().pb_5().child(content))
                .into_any_element()
        };
        let content = match self.page {
            Page::Overview => scrolling(overview::overview(&self.model, m, self.top_by, theme, cx)),
            Page::Connections => self.connections.clone().into_any_element(),
            Page::Logs => self.logs.clone().into_any_element(),
            Page::Proxies => scrolling(proxies::groups(&self.model, &m.runtime, theme)),
            Page::Profiles => scrolling(profiles::profiles(&self.model, m, theme)),
        };

        h_flex()
            .id("main")
            .role(Role::Application)
            .aria_label("gpui-box")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.sidebar(m, theme, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pt(px(36.))
                    .px_6()
                    .gap_4()
                    .bg(theme.secondary.opacity(0.4))
                    .child(self.header(m, theme))
                    .children(self.notices(m, theme))
                    .child(div().flex_1().min_h_0().when(matches!(self.page, Page::Connections | Page::Logs), |el| el.pb_5()).child(content)),
            )
    }
}

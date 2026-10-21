//! The main window: a sidebar of pages (overview, connections, log, proxy groups, profiles, core,
//! system, about) with the core's controls at its foot, and the page under a header with status
//! pills.

mod about;
mod connections;
mod core;
mod logs;
mod overview;
mod profile_dialogs;
mod profiles;
mod proxies;
mod picker;
mod system;
mod widgets;

use std::time::Duration;

use app_state::core::Modes;
use app_state::core::connections::TopBy;
use app_state::helper::Connection;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, AppContext, Context, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    Role, ScrollHandle, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use helper_api::proto::{self, CoreState};

use self::connections::ConnectionsView;
use self::logs::LogsView;
use self::picker::{Picker, PickerItem};
use self::widgets::pill;
use crate::model::Model;

/// Key bindings of the pages.
pub(crate) fn init(cx: &mut gpui_kit::App) {
    logs::init(cx);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Overview,
    Connections,
    Logs,
    Proxies,
    Profiles,
    Core,
    System,
    About,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Overview => "概览",
            Page::Connections => "连接",
            Page::Logs => "日志",
            Page::Proxies => "策略组",
            Page::Profiles => "配置",
            Page::Core => "核心",
            Page::System => "系统",
            Page::About => "关于",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Page::Overview => Icon::new(IconName::LayoutDashboard),
            Page::Connections => Icon::new(IconName::Network),
            Page::Logs => Icon::new(IconName::SquareTerminal),
            Page::Proxies => Icon::new(IconName::Globe),
            Page::Profiles => Icon::new(IconName::FileText),
            Page::Core => Icon::new(widgets::AnyIcon::Cpu),
            Page::System => Icon::new(IconName::Settings),
            Page::About => Icon::new(IconName::Info),
        }
    }
}

/// The sidebar's sections.
const NAV: [(&str, &[Page]); 3] = [
    ("活动", &[Page::Overview, Page::Connections, Page::Logs]),
    ("代理", &[Page::Proxies, Page::Profiles]),
    ("设置", &[Page::Core, Page::System, Page::About]),
];

pub struct MainView {
    model: Entity<Model>,
    pub(crate) page: Page,
    pub(crate) top_by: TopBy,
    connections: Entity<ConnectionsView>,
    logs: Entity<LogsView>,
    pinned_scroll: ScrollHandle,
    pinned_selection: Option<(Option<app_state::profiles::ProfileId>, String, usize)>,
    group_heights: proxies::Heights,
    page_scroll: [ScrollHandle; 8],
    visible_pages: Vec<Page>,
    page_transition: Option<Task<()>>,
}

impl MainView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&model, window, |this, _, window, cx| {
            this.show_deprecated(window, cx);
            cx.notify();
        })
        .detach();
        // Light or dark with the system.
        sync_theme(window, cx);
        cx.observe_window_appearance(window, |_, window, cx| sync_theme(window, cx)).detach();
        let connections = cx.new(|cx| ConnectionsView::new(model.clone(), window, cx));
        let logs = cx.new(|cx| LogsView::new(model.clone(), window, cx));
        Self {
            model, page: Page::Overview, top_by: TopBy::Host, connections, logs,
            pinned_scroll: ScrollHandle::new(), pinned_selection: None, group_heights: Default::default(),
            page_scroll: std::array::from_fn(|_| ScrollHandle::new()),
            visible_pages: vec![Page::Overview], page_transition: None,
        }
    }

    /// The running profile's deprecated features, one alert after another, as sing-box for Apple
    /// shows them after connecting: Documentation opens the migration guide.
    fn show_deprecated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let Some(note) = self.model.update(cx, |m, _| m.take_deprecated()) else { return };
        let view = cx.entity().downgrade();
        // The next one once this one has gone, as the official client waits a moment too.
        let next = move |window: &mut Window, cx: &mut gpui_kit::App| {
            let view = view.clone();
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(Duration::from_millis(300)).await;
                    view.update_in(cx, |this, window, cx| this.show_deprecated(window, cx)).ok();
                })
                .detach();
        };
        let link = note.migration_link.clone();
        let description = if note.impending { format!("{}下个版本就会移除，届时配置将无法启动。", note.message()) } else { note.message() };
        window.open_alert_dialog(cx, move |alert, window, _| {
            let alert = alert
                .margin_top(widgets::centered_top(window, widgets::ALERT_HEIGHT))
                .title("弃用警告")
                .description(description.clone())
                .on_close({
                    let next = next.clone();
                    move |_, window, cx| next(window, cx)
                });
            if link.is_empty() {
                alert.ok_text("好")
            } else {
                let link = link.clone();
                alert.confirm().ok_text("查看文档").cancel_text("好").on_ok(move |_, _, cx| {
                    cx.open_url(&link);
                    true
                })
            }
        });
    }

    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == page { return; }
        if page == Page::Core {
            self.model.update(cx, |m, cx| m.refresh_work_dir(cx));
        }
        window.blur(cx);
        self.page = page;
        self.visible_pages.retain(|&p| p != page);
        self.visible_pages.push(page);
        self.page_transition = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update(cx, |this, cx| {
                this.visible_pages.retain(|&p| p == this.page);
                this.page_transition = None;
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }
}

/// Light or dark with the system, with the app's accent in place of the theme's near-black
/// primary: primary buttons, checks and focus rings all take it.
fn sync_theme(window: &mut Window, cx: &mut gpui_kit::App) {
    Theme::sync_system_appearance(Some(window), cx);
    let theme = Theme::global_mut(cx);
    let accent = widgets::sky_color();
    let (pressed, white) = (widgets::sky_pressed(), gpui_kit::white());
    let active = pressed.blend(gpui_kit::black().opacity(0.08));
    theme.primary = accent;
    theme.primary_hover = pressed;
    theme.primary_active = active;
    theme.primary_foreground = white;
    theme.ring = accent;
    // Buttons read their own token table, which only a theme file would otherwise rebuild.
    theme.button_primary = accent;
    theme.button_primary_hover = pressed;
    theme.button_primary_active = active;
    theme.button_primary_foreground = white;
    let tokens = &mut theme.tokens;
    (tokens.primary, tokens.primary_hover, tokens.primary_active, tokens.primary_foreground, tokens.ring) =
        (accent.into(), pressed.into(), active.into(), white.into(), accent.into());
    (tokens.button_primary, tokens.button_primary_hover, tokens.button_primary_active, tokens.button_primary_foreground) =
        (accent.into(), pressed.into(), active.into(), white.into());
    // Destructive buttons (uninstall) solid red with white text, not the theme's pale tint.
    let danger = theme.danger;
    let danger_pressed = danger.blend(gpui_kit::black().opacity(0.12));
    theme.button_danger = danger;
    theme.button_danger_hover = danger_pressed;
    theme.button_danger_active = danger_pressed;
    theme.button_danger_foreground = white;
    let tokens = &mut theme.tokens;
    (tokens.button_danger, tokens.button_danger_hover, tokens.button_danger_active) =
        (danger.into(), danger_pressed.into(), danger_pressed.into());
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

/// The profile Start uses, as a field that opens the list of profiles. Picking one while the
/// core runs switches to it.
pub(crate) fn profile_picker(id: &'static str, model: &Entity<Model>, m: &Model, width: gpui_kit::Pixels) -> Picker {
    let current = m.selected_profile().map(|p| p.name.clone()).unwrap_or_default();
    let model = model.clone();
    Picker::new(
        id,
        move |open, cx| picker::field(IconName::FileText, current, open, cx).into_any_element(),
        move |value, _, cx| {
            if let Ok(id) = value.parse() {
                model.update(cx, |m, cx| m.pick_profile(id, cx))
            }
        },
    )
    .title("配置")
    .width(width)
    .selected(m.settings.selected.map(|id| id.to_string()))
    .items(m.list.iter().map(|p| {
        let item = PickerItem::new(p.id.to_string()).label(p.name.clone());
        match p.remote() {
            _ if p.builtin => item.detail("内置，只读"),
            Some(_) => item.detail("远程"),
            None => item,
        }
    }))
}

/// The routing modes the profile defines, as one capsule of segments; the current one on the
/// accent tint.
fn mode_switch(model: &Entity<Model>, modes: &Modes) -> impl IntoElement {
    let model = model.clone();
    let labels = modes.list.clone();
    let values = labels.clone();
    let selected = labels.iter().position(|mode| *mode == modes.current).unwrap_or(0);
    widgets::Segmented::new("mode", labels, selected, move |index, _, cx| {
        model.update(cx, |m, cx| m.set_mode(&values[*index], cx));
    })
}

/// Short core state for the footer and the sidebar, with its color.
fn core_badge(connection: &Connection, theme: &Theme) -> (String, Hsla) {
    match connection {
        Connection::Connecting => ("正在连接 Helper".into(), theme.muted_foreground),
        Connection::NotInstalled => ("Helper 未安装".into(), theme.muted_foreground),
        Connection::Unreachable(_) => ("Helper 连不上".into(), theme.danger),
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
                        .aria_selected(active)
                        .relative()
                        .h(px(30.))
                        .px_2()
                        .gap_2()
                        .rounded(px(8.))
                        .text_sm()
                        .cursor_pointer()
                        .child(
                            div().absolute().inset_0().rounded(px(8.))
                                .bg(theme.primary.opacity(if theme.is_dark() { 0.22 } else { 0.1 }))
                                .child(widgets::selection_rim(theme))
                                .with_spring("selection", SpringAnimation::new(widgets::ui_spring()).to(if active { 1.0_f32 } else { 0. }),
                                    |el, value| el.opacity(value.clamp(0., 1.))),
                        )
                        .when(!active, |el| el.hover(|s| s.bg(theme.sidebar_accent.opacity(0.5))))
                        .active(|s| s.bg(theme.foreground.opacity(0.08)))
                        .on_click(cx.listener(move |this, _, window, cx| this.show_page(page, window, cx)))
                        .child(div().text_color(theme.muted_foreground).child(page.icon()))
                        .child(div().flex_1().child(page.title()))
                        // The installed helper or core differs from the bundled one.
                        .when(page == Page::System && m.connected() && m.outdated.any(), |el| {
                            el.child(div().size(px(7.)).mr_1().rounded_full().bg(theme.primary))
                        })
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
            .children(nav)
            .child(div().flex_1())
            .child(self.status_footer(m, theme))
    }

    /// The core's state, how long it has been running, and its version.
    fn status_footer(&self, m: &Model, theme: &Theme) -> impl IntoElement {
        let muted = theme.muted_foreground;
        let (state, color) = core_badge(&m.connection, theme);
        let uptime = m
            .runtime
            .started_at
            .filter(|_| m.core_state() == Some(CoreState::Started))
            .map(|at| app_state::format::uptime(app_state::format::now_ms() - at));
        let version = m.core_version().map(|v| format!("sing-box {v}"));
        v_flex()
            .id("core-status")
            .role(Role::Status)
            .aria_label(SharedString::from(state.clone()))
            .px_2()
            .pt_3()
            .gap_1()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .gap_2()
                    .child(widgets::halo_dot(color))
                    .child(div().flex_1().min_w_0().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(state))
                    .children(uptime.map(|t| div().text_xs().text_color(muted).child(t))),
            )
            .children(version.map(|v| div().pl(px(20.)).text_xs().text_color(muted).child(v)))
    }

    /// Page title, and on the right the routing mode, the system proxy and Start / Stop.
    fn page_header(&self, page: Page, m: &Model, theme: &Theme) -> impl IntoElement {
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
            .active(|s| s.bg(theme.foreground.opacity(0.13)))
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.set_system_proxy(!on, cx)));

        h_flex()
            .gap_2()
            .child(div().flex_1().min_w_0().text_2xl().font_weight(FontWeight::BOLD).child(page.title()))
            .children(m.runtime.modes.as_ref().filter(|_| m.running()).map(|modes| mode_switch(&self.model, modes)))
            // The switch means nothing until the core runs: no proxy to point at.
            .children(m.running().then_some(proxy_pill))
            .children(self.power_button(m, theme))
    }

    /// Start while stopped, Stop while running.
    fn power_button(&self, m: &Model, theme: &Theme) -> Option<impl IntoElement> {
        let state = m.core_state()?;
        let running = m.running();
        let busy = m.busy || matches!(state, CoreState::Stopping | CoreState::Checking | CoreState::Starting | CoreState::Replacing);
        let enabled = !busy && (running || m.settings.selected.is_some());
        let label = match state {
            CoreState::Stopping => "停止中…",
            CoreState::Checking | CoreState::Starting | CoreState::Replacing => "启动中…",
            _ if running => "停止",
            CoreState::Fatal => "重新启动",
            _ => "启动",
        };
        let model = self.model.clone();
        let button = h_flex()
            .id("power")
            .role(Role::Button)
            .aria_label(label)
            .h(px(28.))
            .px_3()
            .gap_1p5()
            .rounded_full()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .shadow_xs()
            .when(enabled, |el| {
                el.cursor_pointer().on_click(move |_, _, cx| {
                    model.update(cx, |m, cx| if running { m.stop(cx) } else { m.start(cx) })
                })
            })
            .when(!enabled, |el| el.opacity(0.45));
        Some(if running {
            button
                .border_1()
                .border_color(theme.border.opacity(0.7))
                .bg(theme.background)
                .when(enabled, |el| el.hover(|s| s.bg(theme.foreground.opacity(0.08))).active(|s| s.bg(theme.foreground.opacity(0.13))))
                .child(div().text_color(theme.danger).child(Icon::new(IconName::Square).size(px(11.))))
                .child(label)
        } else {
            button
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .when(enabled, |el| el.hover(|s| s.bg(theme.primary_hover)).active(|s| s.bg(theme.primary.blend(gpui_kit::black().opacity(0.15)))))
                .child(Icon::new(IconName::Play).size(px(11.)))
                .child(label)
        })
    }

    /// The last action's result, and what is wrong with the system proxy, floating at the bottom
    /// right of the page. A success goes away by itself; an error stays until closed.
    fn toasts(&self, m: &Model, theme: &Theme) -> Option<impl IntoElement> {
        let proxy = match (m.settings.system_proxy, &m.proxy) {
            (true, Some(state)) if !state.error.is_empty() => Some(format!("系统代理：{}", state.error)),
            _ => None,
        };
        if m.message.is_none() && proxy.is_none() {
            return None;
        }
        let toast = |id: SharedString, text: SharedString, error: bool, close: Option<AnyElement>| {
            let (icon, color) = if error { (IconName::CircleX, theme.danger) } else { (IconName::CircleCheck, theme.success) };
            h_flex()
                .id(id.clone())
                .role(Role::Status)
                .aria_label(text.clone())
                .relative()
                .max_w(px(420.))
                .min_h(px(40.))
                .pl_3()
                .pr_3()
                .py_2()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(theme.border.opacity(0.7))
                .bg(theme.popover)
                .shadow_lg()
                .text_sm()
                .child(div().flex_shrink_0().text_color(color).child(Icon::new(icon).size(px(16.))))
                .child(div().min_w_0().child(text))
                .children(close)
                .with_animation(
                    id,
                    Animation::new(Duration::from_millis(180)).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                    |toast, delta| toast.top(px(8. * (1. - delta))).opacity(delta),
                )
        };
        let message = m.message.as_ref().map(|msg| {
            let close = msg.error.then(|| {
                let model = self.model.clone();
                div()
                    .id("toast-close")
                    .role(Role::Button)
                    .aria_label("关闭")
                    .flex_shrink_0()
                    .ml_1()
                    .p_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.dismiss_message(cx)))
                    .child(Icon::new(IconName::Close).size(px(14.)))
                    .into_any_element()
            });
            toast(SharedString::from(format!("toast-{}", msg.id)), msg.text.clone(), msg.error, close)
        });
        Some(
            v_flex()
                .absolute()
                // Inside the page's corner, clear of the cards' edges.
                .right_10()
                .bottom_10()
                .items_end()
                .gap_2()
                .children(proxy.map(|text| toast("toast-proxy".into(), text.into(), true, None)))
                .children(message),
        )
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The page's width: the window less the sidebar and the page's side padding.
        let content_width = window.viewport_size().width - px(208. + 2. * 24.);
        let m = self.model.read(cx);
        let theme = cx.theme();
        let pinned_selection = (self.page == Page::Overview)
            .then(|| m.pinned_group())
            .flatten()
            .and_then(|group| {
                group.items.iter().position(|item| item.tag == group.selected)
                    .map(|index| (m.settings.selected, group.tag.clone(), index))
            });
        // Reveal on selection/group/page changes; ordinary refreshes preserve manual scrolling.
        if pinned_selection != self.pinned_selection {
            if let Some((_, _, index)) = &pinned_selection {
                self.pinned_scroll.scroll_to_item(*index);
            }
            self.pinned_selection = pinned_selection;
        }
        // The lists scroll themselves; the other pages scroll as a whole.
        let scrolling = |page: Page, content: AnyElement| {
            // At least as tall as the pane, so a page can stretch a card over the space left.
            div()
                .id("content")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.page_scroll[page as usize])
                .child(v_flex().min_h_full().pb_5().child(content))
                .into_any_element()
        };
        let pages = self.visible_pages.iter().map(|&page| {
            let active = page == self.page;
            let content = match page {
                Page::Overview => scrolling(page, overview::overview(&self.model, m, self.top_by, &self.pinned_scroll, theme, cx)),
                Page::Connections => self.connections.clone().into_any_element(),
                Page::Logs => self.logs.clone().into_any_element(),
                Page::Proxies => scrolling(page, proxies::groups(&self.model, &m.runtime, &self.group_heights, content_width, theme, cx)),
                Page::Profiles => scrolling(page, profiles::profiles(&self.model, m, theme, cx)),
                Page::Core => scrolling(page, core::core(&self.model, m, theme)),
                Page::System => scrolling(page, system::system(&self.model, m, theme, cx)),
                Page::About => scrolling(page, about::about(theme)),
            };
            v_flex()
                .id(page.title())
                .absolute().inset_0().gap_4()
                .when(active, |el| el.occlude())
                .when(!active, |el| el.capture_key_down(|_, window, cx| {
                    window.blur(cx);
                    cx.stop_propagation();
                }))
                .child(self.page_header(page, m, theme))
                .child(div().flex_1().min_h_0().when(matches!(page, Page::Connections | Page::Logs), |el| el.pb_5()).child(content))
                .with_spring(("page-fade", page as usize), SpringAnimation::new(widgets::ui_spring())
                    .to(if active { 1.0_f32 } else { 0. })
                    .from(if self.page_transition.is_some() { 0. } else { 1. }),
                    |el, value| el.opacity(value.clamp(0., 1.)).when(value <= 0.001, |el| el.invisible()))
                .into_any_element()
        }).collect::<Vec<_>>();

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
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pt(px(36.))
                    .px_6()
                    .gap_4()
                    .bg(theme.secondary.opacity(0.4))
                    .child(div().relative().flex_1().min_h_0().children(pages))
                    .children(self.toasts(m, theme)),
            )
    }
}

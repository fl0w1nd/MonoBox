macro_rules! secondary {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}
use secondary;

mod about;
mod address;
mod agent;
mod application_icon;
mod backup;
mod activity;
mod columns;
mod connections;
mod controls;
mod core;
mod dashboard;
mod details;
mod diagnostics;
mod dns;
mod dns_record;
mod drawer;
mod failure;
mod launch;
#[cfg(windows)]
pub(crate) mod fonts;
mod logs;
mod network;
mod overview;
mod menu;
mod motion;
mod popover;
mod probes;
pub(crate) mod profile_dialogs;
mod profile_card;
mod profile_drawer;
mod runtime_dialog;
mod service_status;
mod sidebar;
mod profiles;
mod proxies;
mod picker;
pub(crate) mod quit;
mod preview;
mod press;
mod summary;
mod system;
mod tailscale;
#[cfg(test)]
pub(crate) mod test_ui;
#[cfg(windows)]
pub(crate) mod taildrop_send;
mod tools;
mod update_banner;
pub(crate) mod update_dialog;
pub(crate) mod widgets;

use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use app_state::columns::Columns;
use app_state::format;
use app_state::core::connections::TopBy;
use app_state::core::dns::{Entry as QueryEntry, Period, QueryLog, Reading};
use app_state::core::{Ends, Live, SessionId};
use app_state::profiles::{Appearance, ProfileId};
use gpui_kit::base::{Presence, TOP_PRIORITY, Transition};
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, Theme, ThemeToken, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement, KeyBinding, ParentElement, Pixels, Render,
    Role, ScrollHandle, SharedString, Size, StatefulInteractiveElement, Styled, Task, Window, WindowAppearance, deferred, div, px, size,
};
use tokio::sync::watch;

use self::connections::ConnectionsView;
use self::dns::DnsView;
use self::logs::LogsView;
use self::picker::{Picker, PickerItem};
use self::preview::{Host, PreviewView};
use self::proxies::ProxiesView;
use self::tailscale::TailscaleView;
use self::tools::ToolsView;
use crate::assets::AppIcon;
use crate::model::Model;

const PAGE_PADDING: f32 = 24.;
const TITLE_BAR_HEIGHT: f32 = 34.;
const CONTENT_TOP_PADDING: f32 = if cfg!(windows) { 14. } else { 44. };
const PANE_EDGE: f32 = if cfg!(windows) { 1. } else { 0. };
const HEADER_HEIGHT: f32 = 36.;
const HEADER_GAP: f32 = 16.;
const WINDOW_WIDTH: f32 = 1320.;
const TOAST_WIDTH: f32 = 360.;
const TOAST_LINE: f32 = 20.;
const TOAST_ICON: f32 = 16.;
const TOAST_ICON_GAP: f32 = 8.;

const CHROME_HEIGHT: f32 = if cfg!(windows) { TITLE_BAR_HEIGHT } else { 0. } + PANE_EDGE + CONTENT_TOP_PADDING + HEADER_HEIGHT + HEADER_GAP + PAGE_PADDING;

pub(crate) fn window_size() -> Size<Pixels> {
    size(px(WINDOW_WIDTH), px(CHROME_HEIGHT + dashboard::FULL_HEIGHT))
}

pub(crate) fn content_width(window: &Window, cx: &gpui_kit::App) -> Pixels {
    window.viewport_size().width - px(sidebar::Sidebar::width(cx) + PANE_EDGE + 2. * PAGE_PADDING)
}

fn content_space(window: &Window, cx: &gpui_kit::App) -> Size<f32> {
    size(f32::from(content_width(window, cx)), f32::from(window.viewport_size().height) - CHROME_HEIGHT)
}

pub(crate) fn init(cx: &mut gpui_kit::App) {
    #[cfg(windows)]
    fonts::init(cx);
    cx.bind_keys([KeyBinding::new(secondary!("f"), FocusSearch, Some(SEARCHABLE))]);
    sidebar::init(cx);
    logs::init(cx);
    proxies::init(cx);
}

gpui_kit::actions!(view, [FocusSearch]);

const SEARCHABLE: &str = "Searchable";
const REDRAW_EVERY: Duration = Duration::from_millis(33);

fn on_change<T: Send + Sync + 'static, V: 'static>(mut changes: watch::Receiver<T>, cx: &mut Context<V>, changed: impl Fn(&mut V, &mut Context<V>) + 'static) -> Task<()> {
    cx.spawn(async move |this, cx| {
        while changes.changed().await.is_ok() {
            let alive = this.update(cx, |view, cx| {
                changed(view, cx);
                cx.notify();
            });
            if alive.is_err() {
                return;
            }
            cx.background_executor().timer(REDRAW_EVERY).await;
        }
    })
}

pub(crate) struct Followed<T> {
    live: Live<T>,
    _redraw: Task<()>,
}

impl<T: Ends + Send + Sync + 'static> Followed<T> {
    pub fn new<V: 'static>(live: Live<T>, cx: &mut Context<V>) -> Self {
        Self::with(live, cx, |_, _| {})
    }

    pub fn with<V: 'static>(live: Live<T>, cx: &mut Context<V>, changed: impl Fn(&mut V, &mut Context<V>) + 'static) -> Self {
        let mut changes = live.subscribe();
        let redraw = cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                let alive = this.update(cx, |view, cx| {
                    changed(view, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        });
        Self { live, _redraw: redraw }
    }
}

impl<T> Deref for Followed<T> {
    type Target = Live<T>;

    fn deref(&self) -> &Live<T> {
        &self.live
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Overview,
    Connections,
    Dns,
    Logs,
    Tools,
    Proxies,
    Profiles,
    Network,
    Tailscale,
    Core,
    System,
    About,
}

const PAGES: usize = 12;

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Overview => "概览",
            Page::Connections => "连接",
            Page::Dns => "DNS",
            Page::Logs => "日志",
            Page::Tools => "工具",
            Page::Proxies => "策略组",
            Page::Profiles => "配置",
            Page::Network => "网络",
            Page::Tailscale => "Tailscale",
            Page::Core => "核心",
            Page::System => "系统",
            Page::About => "关于",
        }
    }

    fn icon(self, active: bool) -> Icon {
        let icon = match (self, active) {
            (Page::Overview, false) => AppIcon::Overview,
            (Page::Overview, true) => AppIcon::OverviewActive,
            (Page::Connections, false) => AppIcon::Connections,
            (Page::Connections, true) => AppIcon::ConnectionsActive,
            (Page::Dns, false) => AppIcon::Globe,
            (Page::Dns, true) => AppIcon::GlobeActive,
            (Page::Logs, false) => AppIcon::Logs,
            (Page::Logs, true) => AppIcon::LogsActive,
            (Page::Tools, false) => AppIcon::Tools,
            (Page::Tools, true) => AppIcon::ToolsActive,
            (Page::Proxies, false) => AppIcon::Proxies,
            (Page::Proxies, true) => AppIcon::ProxiesActive,
            (Page::Profiles, false) => AppIcon::Profiles,
            (Page::Profiles, true) => AppIcon::ProfilesActive,
            (Page::Network, false) => AppIcon::Network,
            (Page::Network, true) => AppIcon::NetworkActive,
            (Page::Tailscale, false) => AppIcon::Tailscale,
            (Page::Tailscale, true) => AppIcon::TailscaleActive,
            (Page::Core, false) => AppIcon::Core,
            (Page::Core, true) => AppIcon::CoreActive,
            (Page::System, false) => AppIcon::System,
            (Page::System, true) => AppIcon::SystemActive,
            (Page::About, false) => AppIcon::About,
            (Page::About, true) => AppIcon::AboutActive,
        };
        Icon::new(icon)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    page: Page,
    endpoint: Option<SharedString>,
}

fn toast_progress(id: SharedString, present: bool, window: &mut Window, cx: &mut gpui_kit::App) -> Option<f32> {
    let duration = if present { motion::ENTER } else { motion::EXIT };
    let sample = Presence::new(id, present).transition(Transition::new(duration)).sample(window, cx);
    sample.should_render().then_some(sample.progress)
}

struct DnsFeed {
    session: SessionId,
    log: QueryLog,
    reading: Reading,
    _changes: Task<()>,
}

pub struct MainView {
    message_toast: Option<crate::model::Message>,
    settings_toast: Option<app_state::Error>,
    model: Entity<Model>,
    pub(crate) page: Page,
    pub(crate) top_by: TopBy,
    connections: Entity<ConnectionsView>,
    dns: Entity<DnsView>,
    logs: Entity<LogsView>,
    proxies: Entity<ProxiesView>,
    tools: Entity<ToolsView>,
    tailscale: Entity<TailscaleView>,
    network_inputs: network::Inputs,
    network_section: network::Section,
    about: about::About,
    preview: Entity<PreviewView>,
    profile_preview: Entity<PreviewView>,
    groups_scroll: ScrollHandle,
    pub(crate) provider: Option<SharedString>,
    pub(crate) lan_address: Option<SharedString>,
    dragged_columns: Option<Columns>,
    page_scroll: [ScrollHandle; PAGES],
    // GPUI leaves focus unchanged when the clicked element has no focus handle.
    blank_focus: FocusHandle,
    page_focus: FocusHandle,
    nav_focus: widgets::TabFocus,
    nav_scroll: ScrollHandle,
    activity: activity::Activity,
    dns_feed: Option<DnsFeed>,
    profile_rows: profiles::RowFocus,
    drawer: Entity<drawer::Drawer>,
    _samples: Task<()>,
    _startup: Task<()>,
    _connections: Task<()>,
}

impl columns::ResizesColumns for MainView {
    fn model(&self) -> &Entity<Model> {
        &self.model
    }

    fn dragged_columns(&mut self) -> &mut Option<Columns> {
        &mut self.dragged_columns
    }
}

impl MainView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        cx.on_release(|this, cx| this.network_inputs.save_drafts(&this.model, cx)).detach();
        cx.observe_in(&model, window, |this, model, window, cx| {
            this.network_inputs.follow(&model, window, cx);
            this.follow_sessions(window, cx);
            if this.page != Page::Tailscale {
                return;
            }
            let shown = this.tailscale.read(cx).endpoint().map(str::to_owned);
            let m = model.read(cx);
            let gone = shown.is_none_or(|tag| m.tailscale.session.is_some() && m.tailscale.endpoint(&tag).is_none());
            if gone || !m.is_starting_or_running() {
                this.show_page(Page::Overview, window, cx);
            }
        })
        .detach();
        let mut metrics = model.read(cx).metrics.clone();
        let samples = cx.spawn(async move |this, cx| {
            while metrics.changed().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let mut table = model.read(cx).connections.clone();
        let table_changes = cx.spawn(async move |this, cx| {
            while table.changed().await.is_ok() {
                if this.update(cx, |this, cx| {
                    if this.page == Page::Overview {
                        cx.notify();
                    }
                }).is_err() {
                    return;
                }
            }
        });
        let mut startup = model.read(cx).startup.clone();
        let startup_changes = cx.spawn(async move |this, cx| {
            while startup.changed().await.is_ok() {
                let shown = this.update(cx, |this, cx| {
                    if this.page == Page::Overview {
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
            }
        });
        sidebar::install(&model, window, cx);
        apply_appearance(model.read(cx).settings.appearance, window, cx);
        #[cfg(not(windows))]
        window.defer(cx, clear_window_background);
        cx.observe_window_appearance(window, |this, window, cx| {
            let appearance = this.model.read(cx).settings.appearance;
            sync_theme(appearance, window, cx);
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && this.page == Page::System {
                this.model.update(cx, |m, cx| m.refresh_launch_at_login(cx));
            }
        })
        .detach();
        let (session, tailscale_session) = (model.read(cx).runtime.session, model.read(cx).tailscale.session);
        let connections = cx.new(|cx| ConnectionsView::new(model.clone(), session, None, window, cx));
        let main = cx.weak_entity();
        let dns = cx.new(|cx| DnsView::new(model.clone(), main, session, false, None, window, cx));
        let logs = cx.new(|cx| LogsView::new(model.clone(), session, None, window, cx));
        let proxies = cx.new(|cx| ProxiesView::new(model.clone(), window, cx));
        let tools = cx.new(|cx| ToolsView::new(model.clone(), window, cx));
        let tailscale = cx.new(|cx| TailscaleView::new(model.clone(), tailscale_session, None, false, None, cx));
        let network_inputs = network::Inputs::new(&model, window, cx);
        let about = about::About::new(&model, window, cx);
        let preview = cx.new(|cx| PreviewView::new(model.clone(), Host::Overview, cx));
        let profile_preview = cx.new(|cx| PreviewView::new(model.clone(), Host::Profiles, cx));
        Self {
            message_toast: None, settings_toast: None,
            model, page: Page::Overview, top_by: TopBy::Host, connections, dns, logs, proxies, tools, tailscale, network_inputs, network_section: network::Section::Basic, about, preview, profile_preview,
            groups_scroll: ScrollHandle::new(), provider: None, lan_address: None, dragged_columns: None,
            page_scroll: std::array::from_fn(|_| ScrollHandle::new()),
            blank_focus: cx.focus_handle(), page_focus: cx.focus_handle(), nav_focus: Default::default(), nav_scroll: ScrollHandle::new(), activity: activity::Activity::Live, dns_feed: None, profile_rows: Default::default(),
            drawer: drawer::Drawer::install(window, cx),
            _samples: samples, _connections: table_changes, _startup: startup_changes,
        }
    }

    pub(crate) fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == page { return; }
        if page == Page::Core {
            self.model.update(cx, |m, cx| m.refresh_work_dir(cx));
        }
        if page == Page::System {
            self.model.update(cx, |m, cx| m.refresh_launch_at_login(cx));
        }
        window.blur(cx);
        match self.page {
            Page::About => about::About::leave(self, window, cx),
            Page::Network => self.network_inputs.leave(&self.model, window, cx),
            _ => {}
        }
        self.page = page;
        self.tailscale.update(cx, |view, cx| view.set_shown(page == Page::Tailscale, cx));
        self.dns.update(cx, |view, cx| view.set_shown(page == Page::Dns, cx));
        self.follow_dns_feed(cx);
        cx.notify();
    }

    pub(crate) fn set_activity(&mut self, activity: activity::Activity, cx: &mut Context<Self>) {
        self.activity = activity;
        self.follow_dns_feed(cx);
        cx.notify();
    }

    pub(crate) fn show_connection(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.connections.update(cx, |view, cx| view.reveal(id, window, cx));
        self.show_page(Page::Connections, window, cx);
    }

    pub(crate) fn show_query(&mut self, entry: &Arc<QueryEntry>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(Page::Dns, window, cx);
        self.dns.update(cx, |view, cx| view.show(entry, cx));
    }

    fn follow_dns_feed(&mut self, cx: &mut Context<Self>) {
        let wanted = (self.page == Page::Overview && self.activity == activity::Activity::Dns).then(|| self.model.read(cx).runtime.session).flatten();
        if self.dns_feed.as_ref().map(|feed| feed.session) == wanted {
            return;
        }
        self.dns_feed = wanted.map(|session| {
            let reading = self.model.read(cx).dns_query_log(Some(session), Default::default(), Period::Live);
            let changes = on_change(reading.subscribe(), cx, |this: &mut Self, _| {
                if let Some(feed) = &mut this.dns_feed {
                    feed.log = feed.reading.get().clone();
                }
            });
            DnsFeed { session, log: Default::default(), reading, _changes: changes }
        });
    }

    pub(crate) fn show_network(&mut self, section: network::Section, window: &mut Window, cx: &mut Context<Self>) {
        if self.network_section != section {
            self.network_inputs.leave(&self.model, window, cx);
            self.network_section = section;
            self.page_scroll[Page::Network as usize].set_offset(Default::default());
            cx.notify();
        }
        self.show_page(Page::Network, window, cx);
    }

    fn open_dns_lookup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        tools::open_dns_lookup(&self.tools, window, cx);
    }

    fn follow_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (session, tailscale) = {
            let m = self.model.read(cx);
            (m.runtime.session, m.tailscale.session)
        };
        self.follow_dns_feed(cx);
        let model = self.model.clone();
        if self.connections.read(cx).session() != session {
            let carry = self.connections.read(cx).carry();
            self.connections = cx.new(|cx| ConnectionsView::new(model.clone(), session, Some(carry), window, cx));
        }
        if self.dns.read(cx).session() != session {
            self.dns.update(cx, |view, cx| view.close_details(window, cx));
            let view = self.dns.read(cx);
            let (shown, conditions, main) = (view.is_shown(), view.conditions(), cx.weak_entity());
            self.dns = cx.new(|cx| DnsView::new(model.clone(), main, session, shown, Some(conditions), window, cx));
        }
        if self.logs.read(cx).session() != session {
            let carry = self.logs.read(cx).carry();
            self.logs = cx.new(|cx| LogsView::new(model.clone(), session, Some(carry), window, cx));
        }
        let page = self.tailscale.read(cx);
        if page.session() != tailscale {
            let (endpoint, shown, carry) = (page.endpoint().map(str::to_owned), page.is_shown(), page.carry());
            self.tailscale = cx.new(|cx| TailscaleView::new(model, tailscale, endpoint, shown, Some(carry), cx));
        }
    }

    fn show_endpoint(&mut self, tag: String, cx: &mut Context<Self>) {
        let page = self.tailscale.read(cx);
        if page.endpoint() == Some(tag.as_str()) {
            return;
        }
        let (session, shown, model) = (self.model.read(cx).tailscale.session, page.is_shown(), self.model.clone());
        self.tailscale = cx.new(|cx| TailscaleView::new(model, session, Some(tag), shown, None, cx));
    }

    fn current_entry(&self, cx: &gpui_kit::App) -> Entry {
        let endpoint = (self.page == Page::Tailscale).then(|| self.tailscale.read(cx).endpoint().map(|tag| SharedString::from(tag.to_owned()))).flatten();
        Entry { page: self.page, endpoint }
    }

    #[cfg(windows)]
    pub(crate) fn show_taildrop(&mut self, tag: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_endpoint(tag, cx);
        self.tailscale.update(cx, |view, cx| view.show_taildrop(cx));
        self.show_page(Page::Tailscale, window, cx);
    }

    fn show_entry(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tag) = &entry.endpoint {
            self.show_endpoint(tag.to_string(), cx);
        }
        self.show_page(entry.page, window, cx);
    }
}

fn forced_appearance(appearance: Appearance) -> Option<WindowAppearance> {
    match appearance {
        Appearance::System => None,
        Appearance::Light => Some(WindowAppearance::Light),
        Appearance::Dark => Some(WindowAppearance::Dark),
    }
}

fn apply_appearance(appearance: Appearance, window: &mut Window, cx: &mut gpui_kit::App) {
    cx.set_window_appearance(forced_appearance(appearance));
    sync_theme(appearance, window, cx);
}

#[cfg(not(windows))]
fn clear_window_background(window: &mut Window, cx: &mut gpui_kit::App) {
    if let Some(root) = window.root::<gpui_kit::base::Root>().flatten() {
        root.update(cx, |root, cx| {
            root.style().background = Some(gpui_kit::transparent_black().into());
            cx.notify();
        });
    }
}

fn sync_theme(appearance: Appearance, window: &mut Window, cx: &mut gpui_kit::App) {
    let mode = forced_appearance(appearance).unwrap_or_else(|| window.appearance());
    Theme::change(mode, Some(window), cx);
    Theme::update(cx, style_theme);
}

#[cfg(windows)]
pub(crate) fn themed(dark: bool, cx: &gpui_kit::App) -> Theme {
    let mut theme = Theme::global(cx).clone();
    let config = if dark { theme.dark_theme.clone() } else { theme.light_theme.clone() };
    theme.apply_config(&config);
    style_theme(&mut theme);
    theme
}

fn style_theme(theme: &mut Theme) {
    let dark = theme.is_dark();
    let (accent, hover, active, white) = (widgets::accent_color(), widgets::accent_hover(), widgets::accent_pressed(), gpui_kit::white());
    let ring = widgets::accent_ink(theme);
    theme.primary = accent;
    theme.primary_hover = hover;
    theme.primary_active = active;
    theme.primary_foreground = white;
    theme.ring = ring;
    theme.button_primary = accent;
    theme.button_primary_hover = hover;
    theme.button_primary_active = active;
    theme.button_primary_foreground = white;
    let (success, warning, danger) = (widgets::good_color(), widgets::fair_color(), widgets::bad_ink(theme));
    (theme.success, theme.warning, theme.danger) = (success, warning, danger);
    let hex = |value: u32| -> Hsla { gpui_kit::rgb(value).into() };
    if dark {
        (theme.background, theme.popover, theme.foreground, theme.muted_foreground) = (hex(0x252629), hex(0x2b2c30), hex(0xedeef0), hex(0x9da1a6));
        (theme.border, theme.list_hover) = (white.opacity(0.08), white.opacity(0.045));
        theme.selection = hex(0x326cba);
        (theme.scrollbar_thumb, theme.scrollbar_thumb_hover) = (hex(0x828ea1), hex(0xa7b3c7));
    } else {
        (theme.background, theme.popover, theme.foreground, theme.muted_foreground) = (white, white, hex(0x1d1f23), hex(0x65686e));
        (theme.border, theme.list_hover) = (hex(0xe4e5e8), hex(0xf4f5f6));
    }
    theme.sheet.margin_top = px(if cfg!(windows) { TITLE_BAR_HEIGHT } else { 0. });
    let (btn_color, btn_active) = if dark { (hex(0x303236), hex(0x3f4146)) } else { (white, hex(0xe9eaec)) };
    let (btn_hover, btn_fg, btn_border) = (widgets::raised_hover(theme), theme.foreground, widgets::control_border(theme));
    let btn_bg = widgets::raised_background(theme);
    theme.button = btn_color;
    theme.button_hover = btn_hover;
    theme.button_active = btn_active;
    theme.button_foreground = btn_fg;
    theme.input = btn_border;
    theme.accent = widgets::menu_row_hover(theme);
    let (background, popover, border, list_hover, menu_row) = (theme.background, theme.popover, theme.border, theme.list_hover, theme.accent);
    let (foreground, muted) = (theme.foreground, theme.muted_foreground);
    let tokens = &mut theme.tokens;
    (tokens.background, tokens.popover, tokens.border, tokens.list_hover, tokens.input, tokens.accent) =
        (background.into(), popover.into(), border.into(), list_hover.into(), btn_border.into(), menu_row.into());
    (tokens.success, tokens.warning, tokens.danger, tokens.foreground, tokens.muted_foreground) =
        (success.into(), warning.into(), danger.into(), foreground.into(), muted.into());
    (tokens.primary, tokens.primary_hover, tokens.primary_active, tokens.primary_foreground, tokens.ring) =
        (accent.into(), hover.into(), active.into(), white.into(), ring.into());
    tokens.button = ThemeToken::new(btn_color, btn_bg);
    (tokens.button_hover, tokens.button_active, tokens.button_foreground) =
        (btn_hover.into(), btn_active.into(), btn_fg.into());
    (tokens.button_primary, tokens.button_primary_hover, tokens.button_primary_active, tokens.button_primary_foreground) =
        (ThemeToken::new(accent, widgets::primary_background()), hover.into(), active.into(), white.into());
    let danger = widgets::bad_color();
    let danger_pressed = danger.blend(gpui_kit::black().opacity(0.12));
    theme.button_danger = danger;
    theme.button_danger_hover = danger_pressed;
    theme.button_danger_active = danger_pressed;
    theme.button_danger_foreground = white;
    let tokens = &mut theme.tokens;
    (tokens.button_danger, tokens.button_danger_hover, tokens.button_danger_active) =
        (danger.into(), danger_pressed.into(), danger_pressed.into());
    theme.radius_lg = px(widgets::POPOVER_RADIUS);
    theme.motion.duration_normal = Duration::from_millis(150);
    theme.motion.distance_short = gpui_kit::rems(0.45);
}

pub(crate) fn request_switch_profile(model: &Entity<Model>, id: ProfileId, window: &mut Window, cx: &mut gpui_kit::App) {
    let m = model.read(cx);
    if id == m.selected_profile_id() {
        return;
    }
    let Some(name) = m.profile(id).map(|p| p.name.clone()) else { return };
    if !m.is_starting_or_running() {
        model.update(cx, |m, cx| m.switch_profile(id, cx));
        return;
    }
    let model = model.clone();
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(widgets::centered_top(window, widgets::ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title(format!("是否切换到配置“{name}”？"))
            .description(
                h_flex()
                    .gap_1p5()
                    .child(div().flex_shrink_0().text_color(widgets::fair_color()).child(Icon::new(AppIcon::Warning).size(px(14.))))
                    .child("已有的连接会被中断"),
            )
            .ok_text("确定")
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| {
                    if m.profile(id).is_some() {
                        m.switch_profile(id, cx);
                    }
                });
                true
            })
    });
}

pub(crate) fn profile_picker(id: &'static str, model: &Entity<Model>, m: &Model, width: gpui_kit::Pixels) -> Picker {
    let current = m.selected_profile().map(|p| p.name.clone()).unwrap_or_default();
    let model = model.clone();
    Picker::new(
        id,
        move |open, cx| picker::field("配置", AppIcon::LocalProfile, current, open, cx).h(px(32.)).px_3().rounded(px(widgets::CONTROL_RADIUS)).into_any_element(),
        move |value, window, cx| {
            if let Ok(id) = value.parse() {
                request_switch_profile(&model, id, window, cx);
            }
        },
    )
    .width(width)
    .selected(Some(m.selected_profile_id().to_string()))
    .items(m.list.iter().map(|p| {
        let kind = format::profile_kind(p);
        PickerItem::new(p.id.to_string()).label(p.name.clone()).detail(if p.builtin { format!("{kind} · 只读") } else { kind.to_owned() })
    }))
}

impl MainView {
    fn confirm_web_dashboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let model = self.model.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let view = view.clone();
            let model = model.clone();
            dialog
                .title("是否打开 Web 面板？")
                .w(px(440.))
                .margin_top(widgets::centered_top(window, widgets::ALERT_HEIGHT))
                .entrance(DialogEntrance::FadeSlide)
                .close_button(true)
                .overlay_closable(true)
                .keyboard(true)
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(widgets::action_button("web-dashboard-settings", cx).label("查看设置").on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let _ = view.update(cx, |this, cx| {
                                this.show_network(network::Section::Basic, window, cx);
                                this.page_scroll[Page::Network as usize].scroll_to_bottom();
                            });
                        }))
                        .child(widgets::primary_button("web-dashboard-open").label("确定").on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            if let Some(url) = model.read(cx).web_dashboard_url() {
                                cx.open_url(&url);
                            }
                        })),
                )
        });
    }

    fn page_header(&self, page: Page, m: &Model, cx: &Context<Self>) -> impl IntoElement {
        let show_dashboard = page == Page::Overview && m.web_dashboard_url().is_some();
        h_flex()
            .flex_shrink_0()
            .h(px(HEADER_HEIGHT))
            .gap_2()
            .child(div().when(page != Page::Dns, |el| el.flex_1()).min_w_0().truncate().text_size(px(22.)).font_weight(FontWeight::BOLD).child(self.title(page, m, cx)))
            .when(page == Page::Dns, |el| el.child(self.dns.read(cx).header(cx)))
            .when(show_dashboard, |el| {
                el.child(widgets::web_dashboard_button("web-dashboard", cx.theme(), cx.listener(|this, _, window, cx| this.confirm_web_dashboard(window, cx))))
            })
    }

    fn title(&self, page: Page, m: &Model, cx: &gpui_kit::App) -> SharedString {
        match self.tailscale.read(cx).endpoint() {
            Some(tag) if page == Page::Tailscale && m.tailscale.endpoints.len() > 1 => format!("Tailscale · {tag}").into(),
            _ => page.title().into(),
        }
    }

    fn toasts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let m = self.model.read(cx);
        let (message_live, settings_live) = (m.message.is_some(), m.settings_error.is_some());
        if let Some(msg) = &m.message && self.message_toast.as_ref().is_none_or(|old| old.id != msg.id) {
            self.message_toast = Some(msg.clone());
        }
        if settings_live && self.settings_toast != m.settings_error {
            self.settings_toast.clone_from(&m.settings_error);
        }
        let message_progress = self.message_toast.as_ref().and_then(|msg| toast_progress(format!("toast-{}", msg.id).into(), message_live, window, cx));
        let settings_progress = self.settings_toast.as_ref().and_then(|_| toast_progress("toast-settings".into(), settings_live, window, cx));
        if message_progress.is_none() {
            self.message_toast = None;
        }
        if settings_progress.is_none() {
            self.settings_toast = None;
        }
        if self.message_toast.is_none() && self.settings_toast.is_none() {
            return None;
        }
        let theme = cx.theme();
        let toast = |id: SharedString, progress: f32, text: SharedString, error: Option<&app_state::Error>, corner: Vec<AnyElement>, actions: Vec<AnyElement>| {
            let (summary, detail): (Option<SharedString>, Option<SharedString>) =
                error.map_or((None, None), |e| (e.summary().map(Into::into), e.detail().map(|d| d.to_owned().into())));
            let label: SharedString = [Some(&text), summary.as_ref(), detail.as_ref()].into_iter().flatten().map(|s| s.as_ref()).collect::<Vec<&str>>().join("\n").into();
            let (icon, color) = if error.is_some() { (AppIcon::XCircle, theme.danger) } else { (AppIcon::CheckCircle, theme.success) };
            v_flex()
                .id(id.clone())
                .role(Role::Status)
                .aria_label(label)
                .occlude()
                .relative()
                .w(px(TOAST_WIDTH))
                .p_3()
                .gap_3()
                .rounded(px(widgets::POPOVER_RADIUS))
                .bg(theme.popover)
                .shadow(widgets::popover_shadow(theme))
                .text_sm()
                .line_height(px(TOAST_LINE))
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .items_start()
                                .gap(px(TOAST_ICON_GAP))
                                .child(h_flex().flex_shrink_0().h(px(TOAST_LINE)).text_color(color).child(Icon::new(icon).size(px(TOAST_ICON))))
                                .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(text))
                                .when(!corner.is_empty(), |el| el.child(h_flex().flex_shrink_0().h(px(TOAST_LINE)).gap_0p5().children(corner))),
                        )
                        .when(summary.is_some() || detail.is_some(), |el| {
                            el.child(
                                v_flex()
                                    .pl(px(TOAST_ICON + TOAST_ICON_GAP))
                                    .gap_0p5()
                                    .children(summary.map(|summary| div().child(summary)))
                                    .children(detail.map(|detail| div().text_xs().line_height(px(16.)).text_color(theme.muted_foreground).child(detail))),
                            )
                        }),
                )
                .when(!actions.is_empty(), |el| el.child(h_flex().justify_end().gap_2().children(actions)))
                .top(px(8. * (1. - progress)))
                .opacity(progress)
        };
        let copy = |key: SharedString, error: &app_state::Error| {
            let copied = error.detail().map(str::to_owned).or_else(|| error.summary()).unwrap_or_default();
            widgets::copy_button(key, copied, cx).accessibility_label("复制").into_any_element()
        };
        let settings = self.settings_toast.as_ref().zip(settings_progress).map(|(error, progress)| {
            let (reveal, reset) = (self.model.clone(), self.model.clone());
            let actions = vec![
                widgets::action_button("toast-settings-reveal", cx).disabled(!settings_live).label("查看").on_click(move |_, _, cx| reveal.update(cx, |m, cx| m.reveal_settings(cx))).into_any_element(),
                widgets::action_button("toast-settings-reset", cx).disabled(!settings_live).label("重置设置").on_click(move |_, _, cx| reset.update(cx, |m, cx| m.reset_settings(cx))).into_any_element(),
            ];
            toast("toast-settings".into(), progress, "读取设置失败".into(), Some(error), vec![copy("toast-settings-copy".into(), error)], actions)
        });
        let message = self.message_toast.as_ref().zip(message_progress).map(|(msg, progress)| {
            let corner = msg.error.as_ref().map_or_else(Vec::new, |error| {
                let model = self.model.clone();
                let close = widgets::quiet_button("toast-close", cx)
                    .disabled(!message_live)
                    .xsmall()
                    .accessibility_label("关闭")
                    .icon(Icon::new(AppIcon::Close))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.dismiss_message(cx)));
                vec![copy(format!("toast-copy-{}", msg.id).into(), error), close.into_any_element()]
            });
            toast(SharedString::from(format!("toast-{}", msg.id)), progress, msg.text.clone(), msg.error.as_ref(), corner, Vec::new())
        });
        let stack = v_flex()
            .absolute()
            .right(px(widgets::NOTICE_INSET))
            .bottom(px(widgets::NOTICE_INSET))
            .items_end()
            .gap_2()
            .children(settings)
            .children(message);
        Some(deferred(stack).with_priority(TOP_PRIORITY))
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toasts = self.toasts(window, cx);
        let float = sidebar::follow(window, cx);
        if sidebar::entered(cx) {
            self.focus_nav(window, cx);
        }
        let space = content_space(window, cx);
        if self.page == Page::Overview {
            let m = self.model.read(cx);
            if m.can_check_services() && m.launch_stage().is_none() {
                let targets: Vec<_> = service_status::shown(m, space)
                    .into_iter().filter(|&service| m.needs_service_check(service)).collect();
                if !targets.is_empty() {
                    let model = self.model.clone();
                    window.defer(cx, move |_, cx| model.update(cx, |m, cx| m.check_services(targets, false, cx)));
                }
            }
        }
        let m = self.model.read(cx);
        let theme = cx.theme();
        let scrolling = |page: Page, content: AnyElement| {
            let top = px(10.);
            let side = px(16.);
            div().relative().size_full().child(
                div()
                    .id("content")
                    .absolute().top(-top).bottom_0().left(-side).right(-side)
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll[page as usize])
                    .child(v_flex().min_h_full().pt(top).px(side).pb(px(PAGE_PADDING)).child(content)),
            ).into_any_element()
        };
        let page = self.page;
        let content = match page {
            Page::Overview => {
                let ui = dashboard::Ui { space, top_by: self.top_by, groups_scroll: &self.groups_scroll, provider: self.provider.as_ref(), lan_address: self.lan_address.as_ref(), activity: self.activity, columns: self.dragged_columns.as_ref().unwrap_or(&m.settings.columns), dns_log: self.dns_feed.as_ref().map(|feed| &feed.log) };
                let content = overview::overview(&self.model, m, ui, &self.preview, theme, window, cx);
                if m.connected() && !m.runtime.sampled {
                    v_flex().id("content").h_full().min_h_0().pb(px(PAGE_PADDING)).child(content).into_any_element()
                } else {
                    scrolling(page, content)
                }
            },
            Page::Connections => self.connections.clone().into_any_element(),
            Page::Dns => self.dns.clone().into_any_element(),
            Page::Logs => self.logs.clone().into_any_element(),
            Page::Tools => scrolling(page, self.tools.clone().into_any_element()),
            Page::Proxies => self.proxies.clone().into_any_element(),
            Page::Tailscale => self.tailscale.clone().into_any_element(),
            Page::Profiles => {
                let content = profiles::profiles(&self.model, m, &self.profile_preview, &self.profile_rows, theme, window, cx);
                // GPUI keys element state by the full path of ancestor IDs.
                if self.profile_preview.read(cx).is_open() {
                    v_flex().id("content").h_full().min_h_0().pb(px(PAGE_PADDING)).child(content).into_any_element()
                } else {
                    scrolling(page, content)
                }
            }
            Page::Network => v_flex()
                .size_full()
                .gap_4()
                .child(network::sections(self.network_section, cx))
                .child(div().flex_1().min_h_0().child(scrolling(page, network::network(self.network_section, &self.model, m, &self.network_inputs, theme, cx))))
                .into_any_element(),
            Page::Core => scrolling(page, core::core(&self.model, m, theme, cx)),
            Page::System => scrolling(page, system::system(&self.model, m, theme, cx)),
            Page::About => scrolling(page, about::about(&self.model, m, &self.about, theme, cx)),
        };
        let page_view = v_flex()
            .id(page.title())
            .absolute().inset_0().gap(px(HEADER_GAP))
            .track_focus(&self.page_focus)
            .child(self.page_header(page, m, cx))
            .child(div().flex_1().min_h_0().when(matches!(page, Page::Connections | Page::Dns | Page::Logs | Page::Proxies | Page::Tailscale), |el| el.pb(px(PAGE_PADDING))).child(content));

        let (height, solid) = (window.viewport_size().height, window.is_fullscreen());
        let main = h_flex()
            .id("main")
            .track_focus(&self.blank_focus)
            .on_key_down(sidebar::escape)
            .role(Role::Application)
            .aria_label("MonoBox")
            .font_features(widgets::tabular())
            .size_full()
            .relative()
            .when(cfg!(windows), |el| el.pt(px(TITLE_BAR_HEIGHT)))
            .when(cfg!(windows), |el| el.bg(widgets::sidebar_background(theme)))
            .text_color(theme.foreground)
            .child(self.docked_sidebar(m, theme, height, solid, sidebar::covers(float), cx))
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(widgets::window_background(theme))
                    .when(cfg!(windows), |el| el.rounded_tl(px(widgets::CARD_RADIUS)).border_t(px(PANE_EDGE)).border_l(px(PANE_EDGE)).border_color(widgets::hairline(theme)))
                    .when(!cfg!(windows), |el| el.on_mouse_move(sidebar::leave))
                    .pt(px(CONTENT_TOP_PADDING))
                    .px(px(PAGE_PADDING))
                    .gap_4()
                    .children(failure::banner(&self.model, m, theme, cx).map(|banner| div().flex_shrink_0().child(banner)))
                    .children(failure::leftover_proxy_banner(&self.model, m, theme, cx).map(|banner| div().flex_shrink_0().child(banner)))
                    .child(div().relative().flex_1().min_h_0().child(page_view))
                    .children(toasts),
            )
            .children(update_banner::banner(&self.model, m, cx))
            .when(cfg!(windows), |el| el.child(widgets::windows_title_bar(window, cx)))
            .children(self.floating_sidebar(m, theme, height, float, cx))
            .child(sidebar::fold_button(theme, solid, cx));
        div().size_full().child(main).child(self.drawer.clone())
    }
}

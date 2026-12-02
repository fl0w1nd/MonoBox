//! The tray icon and its menu, made from [`app_state::tray::menu`]. The app keeps running here
//! after its window is closed; quitting while the core runs asks first. Rows carry the app's
//! icons.
//!
//! On macOS the menu is native, mirrored into muda's items: the header is a card of the status
//! and the running core's figures, the switches and the modes are rows of controls that keep the
//! menu open, rows with a value show it right-aligned before the arrow, and the menu bar item can
//! show the rate beside the icon. On Windows a right click opens the menu as a pop-up window
//! drawn by the app ([`popup`]); a left click shows the main window.

#[cfg(any(target_os = "macos", test))]
use std::borrow::Cow;
#[cfg(target_os = "macos")]
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};

use app_state::core::Traffic;
use app_state::events::Switch;
use app_state::tray::{self as spec, Action, IconState};
#[cfg(target_os = "macos")]
use app_state::tray::Entry;
use gpui_kit::assets::IconNamed;
#[cfg(any(target_os = "macos", test))]
use gpui_kit::AssetSource;
use gpui_kit::{App, AppContext, ClipboardItem, Context, Entity};
use tokio::sync::mpsc;
#[cfg(target_os = "macos")]
use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[cfg(any(target_os = "macos", test))]
use crate::assets::AppAssets;
use crate::assets::AppIcon;
use crate::model::Model;
use crate::view::Page;

#[cfg(windows)]
mod popup;

pub struct Tray {
    icon: TrayIcon,
    /// What the icon shows.
    state: Option<IconState>,
    #[cfg(target_os = "macos")]
    menu: Menu,
    /// The rows the native menu shows, and its items in the same order.
    #[cfg(target_os = "macos")]
    shown: Vec<Entry>,
    #[cfg(target_os = "macos")]
    nodes: Vec<Node>,
    /// What each item does now; a click takes its item's action at once, so a menu updated before
    /// the click is handled does not change what it does.
    #[cfg(target_os = "macos")]
    actions: Arc<Mutex<HashMap<MenuId, Action>>>,
    /// Takes a click on an item, muda's or the app's own rows.
    #[cfg(target_os = "macos")]
    clicks: Arc<dyn Fn(MenuId) + Send + Sync>,
    #[cfg(target_os = "macos")]
    header: Option<mac::HeaderCard>,
    #[cfg(target_os = "macos")]
    rows: mac::Rows,
    /// The width the macOS rows were laid out for.
    #[cfg(target_os = "macos")]
    width: f64,
    /// The lines beside the menu bar icon; `None`: the icon alone.
    #[cfg(target_os = "macos")]
    bar: Option<Vec<String>>,
    /// The pop-up menu, while open.
    #[cfg(windows)]
    popup: Option<gpui_kit::AnyWindowHandle>,
}

/// A native menu item, children included.
#[cfg(target_os = "macos")]
enum Node {
    Separator(PredefinedMenuItem),
    /// No item: the card is a view added to the menu directly.
    Header,
    /// Also a switch or the modes, which carry a view.
    Item(MenuItem),
    Submenu(Submenu, Vec<Node>),
}

#[cfg(target_os = "macos")]
impl Node {
    fn items(&self) -> Vec<&dyn IsMenuItem> {
        match self {
            Node::Separator(item) => vec![item],
            Node::Header => Vec::new(),
            Node::Item(item) => vec![item],
            Node::Submenu(item, _) => vec![item],
        }
    }
}

/// The header's id among the menu's.
#[cfg(target_os = "macos")]
fn header_id() -> MenuId {
    MenuId::new("tray-header")
}

/// The id of option `option` of the choice at `row`; options are not items.
#[cfg(target_os = "macos")]
fn choice_id(row: usize, option: usize) -> MenuId {
    MenuId::new(format!("tray-choice-{row}-{option}"))
}

/// What the macOS tray reads from the model.
#[cfg(target_os = "macos")]
struct View {
    menu: Vec<Entry>,
    state: IconState,
    bar: Option<Vec<String>>,
}

pub fn install(model: Entity<Model>, cx: &mut App) -> Entity<Tray> {
    let builder = TrayIconBuilder::new().with_tooltip("gpui-box");
    #[cfg(windows)]
    let builder = builder.with_menu_on_left_click(false).with_icon(icon(IconState { running: false, attention: false }));
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon(IconState { running: false, attention: false }));
    let icon = builder.build().expect("tray icon");

    #[cfg(target_os = "macos")]
    return mac_install(icon, model, cx);
    #[cfg(windows)]
    return windows_install(icon, model, cx);
}

#[cfg(target_os = "macos")]
fn mac_install(icon: TrayIcon, model: Entity<Model>, cx: &mut App) -> Entity<Tray> {
    // Menu events arrive on the main thread's event loop; their actions go to a GPUI task.
    let (tx, mut rx) = mpsc::unbounded_channel::<Action>();
    let actions: Arc<Mutex<HashMap<MenuId, Action>>> = Arc::default();
    let clicks: Arc<dyn Fn(MenuId) + Send + Sync> = {
        let actions = actions.clone();
        Arc::new(move |id: MenuId| {
            let action = actions.lock().expect("tray actions").get(&id).cloned();
            if let Some(action) = action {
                let _ = tx.send(action);
            }
        })
    };
    let events = clicks.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| events(event.id)));

    // The icon keeps this menu; updates change its items in place, so an open menu stays open.
    let menu = Menu::new();
    icon.set_menu(Some(Box::new(menu.clone())));

    let tray = cx.new(|cx: &mut Context<Tray>| {
        cx.observe(&model, |tray: &mut Tray, model, cx| tray.update(model.read(cx).tray_view())).detach();
        // The header, the connection count and the menu bar text show every traffic sample.
        let (mut metrics, model) = (model.read(cx).metrics.clone(), model.downgrade());
        cx.spawn(async move |tray, cx| {
            while metrics.changed().await.is_ok() {
                let Some(model) = model.upgrade() else { return };
                if tray.update(cx, |tray, cx| tray.update(model.read(cx).tray_view())).is_err() {
                    return;
                }
            }
        })
        .detach();
        Tray {
            icon,
            state: None,
            menu,
            shown: Vec::new(),
            nodes: Vec::new(),
            actions,
            clicks,
            header: None,
            rows: mac::Rows::default(),
            width: 0.0,
            bar: None,
        }
    });
    tray.update(cx, |tray, cx| tray.update(model.read(cx).tray_view()));

    let (weak_tray, weak_model) = (tray.downgrade(), model.downgrade());
    cx.spawn(async move |cx| {
        while let Some(action) = rx.recv().await {
            let (Some(_), Some(model)) = (weak_tray.upgrade(), weak_model.upgrade()) else { return };
            cx.update(|cx| perform(action, model, cx));
        }
    })
    .detach();
    tray
}

/// A left click shows the window; a right click opens the menu at the pointer, in physical pixels.
#[cfg(windows)]
enum Click {
    Left,
    Right(i32, i32),
}

#[cfg(windows)]
fn windows_install(icon: TrayIcon, model: Entity<Model>, cx: &mut App) -> Entity<Tray> {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

    let tray = cx.new(|cx: &mut Context<Tray>| {
        cx.observe(&model, |tray: &mut Tray, model, cx| tray.set_state(model.read(cx).tray_icon())).detach();
        Tray { icon, state: None, popup: None }
    });
    tray.update(cx, |tray, cx| tray.set_state(model.read(cx).tray_icon()));

    // Icon events arrive on the main thread's event loop; hand them to a GPUI task.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let icon_id = tray.read(cx).icon.id().clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        let TrayIconEvent::Click { id, button, button_state: MouseButtonState::Up, position, .. } = event else { return };
        if id != icon_id {
            return;
        }
        let click = match button {
            MouseButton::Left => Click::Left,
            MouseButton::Right => Click::Right(position.x.round() as i32, position.y.round() as i32),
            _ => return,
        };
        let _ = tx.send(click);
    }));
    let (weak_tray, weak_model) = (tray.downgrade(), model.downgrade());
    cx.spawn(async move |cx| {
        while let Some(click) = rx.recv().await {
            let (Some(tray), Some(model)) = (weak_tray.upgrade(), weak_model.upgrade()) else { break };
            cx.update(|cx| match click {
                Click::Left => crate::show_window(model, cx),
                Click::Right(x, y) => {
                    // One menu at a time: a second right click opens it again at the pointer.
                    if let Some(open) = tray.update(cx, |tray, _| tray.popup.take()) {
                        let _ = open.update(cx, |_, window, _| window.remove_window());
                    }
                    let popup = popup::open(model, (x, y), cx);
                    tray.update(cx, |tray, _| tray.popup = popup);
                }
            });
        }
    })
    .detach();
    tray
}

fn perform(action: Action, model: Entity<Model>, cx: &mut App) {
    match action {
        Action::SystemProxy(on) => model.update(cx, |m, cx| m.set_system_proxy(on, cx)),
        Action::Tun(on) => model.update(cx, |m, cx| m.set_tun(on, cx)),
        Action::Mode { session, mode } => model.update(cx, |m, cx| m.set_mode(session, &mode, cx)),
        Action::Select { session, group, item } => model.update(cx, |m, cx| m.select_outbound(session, &group, &item, cx)),
        Action::UrlTest { session, group } => model.update(cx, |m, cx| m.url_test(session, &group, cx)),
        Action::Profile(id) => model.update(cx, |m, cx| {
            // A pick from a menu shown before a core came up: switching would replace the core
            // with no confirmation.
            if m.is_starting_or_running() {
                tracing::info!(%id, "tray profile pick ignored: a core is up or on its way");
                return;
            }
            m.switch_profile(id, cx);
        }),
        Action::CloseConnections { session } => model.update(cx, |m, cx| m.close_all_connections(session, cx)),
        Action::CopyProxyCommand(port) => {
            cx.write_to_clipboard(ClipboardItem::new_string(spec::proxy_command(spec::Shell::CURRENT, port)))
        }
        Action::ShowWindow => crate::show_window(model, cx),
        Action::ShowPage(page) => {
            let page = match page {
                spec::Page::Logs => Page::Logs,
                spec::Page::About => Page::About,
            };
            crate::show_page(model, page, cx)
        }
        Action::Quit => crate::request_quit(model, cx),
    }
}

impl Model {
    /// The menu's rows, with `traffic` in the header and the connection count.
    fn tray_menu(&self, traffic: Option<&Traffic>) -> Vec<spec::Entry> {
        let (status, health) = app_state::helper::status_line(&self.connection);
        let version = self.core_version();
        spec::menu(&spec::Input {
            status,
            health,
            version: version.as_deref(),
            can_switch: self.connected(),
            system_proxy: self.system_proxy_on(),
            system_proxy_note: self.events.problems(Switch::SystemProxy).note(),
            tun: self.tun_on(),
            tun_note: self.events.problems(Switch::Tun).note(),
            runtime: &self.runtime,
            traffic,
            profiles: &self.list,
            can_switch_profile: !self.is_starting_or_running(),
            selected_profile_id: self.selected_profile_id(),
            running_profile_id: self.running_profile_id(),
            proxy_port: self.running_overrides().map(|o| o.proxy_port as u16),
            group_selection: self.settings.tray_selection,
        })
    }

    #[cfg(target_os = "macos")]
    fn tray_view(&self) -> View {
        let traffic = self.traffic();
        View { menu: self.tray_menu(traffic.as_ref()), state: self.tray_icon(), bar: spec::menu_bar_lines(self.settings.menu_bar_rate, traffic.as_ref()) }
    }
}

#[cfg(windows)]
impl Tray {
    fn set_state(&mut self, state: IconState) {
        if self.state != Some(state) {
            set_icon(&self.icon, state);
            self.state = Some(state);
        }
    }
}

#[cfg(target_os = "macos")]
impl Tray {
    /// Brings the menu and the icon to `view`. A change of rows, or a row needing more width than
    /// the rows were laid out for, replaces the items in place: an open menu stays open and shows
    /// the new rows. Otherwise only what changed is updated.
    fn update(&mut self, mut view: View) {
        let needed = mac::root_width(&view.menu);
        let rebuild = self.shown.is_empty() || !spec::same_shape(&self.shown, &view.menu) || needed > self.width;
        if rebuild {
            self.clear();
            let mut actions = HashMap::new();
            self.nodes = build(&view.menu, &mut actions, true);
            *self.actions.lock().expect("tray actions") = actions;
            for node in &self.nodes {
                for item in node.items() {
                    self.menu.append(item).expect("tray menu");
                }
            }
            let clicks = self.clicks.clone();
            let send = move |id: MenuId| clicks(id);
            let open = send.clone();
            self.width = needed;
            self.header = mac::add_header(&self.menu, &view.menu, needed, move || open(header_id()));
            self.rows = mac::Rows::add(mac::root(&self.menu), &view.menu, &self.nodes, needed, send);
        } else {
            patch(&self.shown, &view.menu, &self.nodes, &mut self.actions.lock().expect("tray actions"), true);
        }
        mac::set_marks(mac::root(&self.menu), &view.menu, (!rebuild).then_some(self.shown.as_slice()));
        if let (Some(card), Some(Entry::Header(header))) = (&self.header, view.menu.first()) {
            card.update(header);
        }
        self.rows.update(&view.menu);
        self.shown = std::mem::take(&mut view.menu);
        self.update_icon(view);
    }

    /// Empties the menu, the header card included.
    fn clear(&mut self) {
        // The card is not muda's; muda addresses its items by their position among its own.
        if let Some(card) = self.header.take() {
            card.remove(mac::root(&self.menu));
        }
        while self.menu.remove_at(0).is_some() {}
    }

    fn update_icon(&mut self, view: View) {
        if self.state != Some(view.state) || self.bar != view.bar {
            match &view.bar {
                None => set_icon(&self.icon, view.state),
                Some(lines) => mac::set_bar(&self.icon, lines, view.state.attention),
            }
            self.state = Some(view.state);
            self.bar = view.bar;
        }
    }
}

/// The SVG of a row's icon.
#[cfg(any(target_os = "macos", test))]
fn icon_svg(icon: spec::Icon) -> Cow<'static, [u8]> {
    svg(&icon_path(icon))
}

/// The asset path of a row's icon.
fn icon_path(icon: spec::Icon) -> gpui_kit::SharedString {
    use spec::Icon as I;
    match icon {
        I::Selector => AppIcon::Send.path(),
        I::Automatic => AppIcon::Overview.path(),
        I::UrlTest => AppIcon::Lightning.path(),
        I::SystemProxy => AppIcon::Globe.path(),
        I::Tun => AppIcon::Plugs.path(),
        I::Mode => AppIcon::Route.path(),
        I::ProxyCommand => AppIcon::Terminal.path(),
        I::CloseConnections => AppIcon::Disconnect.path(),
        I::Profiles => AppIcon::Profiles.path(),
        I::Logs => AppIcon::Logs.path(),
        I::About => AppIcon::About.path(),
        I::MainWindow => AppIcon::AppWindow.path(),
        I::Quit => AppIcon::Power.path(),
    }
}

/// An icon from the app's assets.
#[cfg(any(target_os = "macos", test))]
fn svg(path: &str) -> Cow<'static, [u8]> {
    AppAssets.load(path).ok().flatten().unwrap_or_else(|| panic!("{path} is not among the app's assets"))
}

/// The native items of one menu level, `root` or a submenu. A check is the row's image and a
/// switch or the modes a view on a plain item: a checked item would add the check column to its
/// whole menu, out of line with the icons.
#[cfg(target_os = "macos")]
fn build(entries: &[Entry], actions: &mut HashMap<MenuId, Action>, root: bool) -> Vec<Node> {
    let nodes: Vec<Node> = entries
        .iter()
        .enumerate()
        .map(|(row, entry)| match entry {
            Entry::Separator => Node::Separator(PredefinedMenuItem::separator()),
            Entry::Header(header) => {
                actions.insert(header_id(), header.action.clone());
                Node::Header
            }
            Entry::Item(item) | Entry::Switch(item) => {
                let native = MenuItem::new(plain(entry), item.enabled, None);
                if let Some(action) = &item.action {
                    actions.insert(native.id().clone(), action.clone());
                }
                Node::Item(native)
            }
            Entry::Choice(choice) => {
                for (option, (_, action)) in choice.options.iter().enumerate() {
                    actions.insert(choice_id(row, option), action.clone());
                }
                Node::Item(MenuItem::new(plain(entry), true, None))
            }
            Entry::Submenu(submenu) => {
                let native = Submenu::new(plain(entry), submenu.enabled);
                let children = build(&submenu.entries, actions, false);
                for node in &children {
                    for item in node.items() {
                        native.append(item).expect("tray submenu");
                    }
                }
                Node::Submenu(native, children)
            }
        })
        .collect();
    mac::set_titles(entries, &nodes, root);
    nodes
}

/// Brings items of the same shape from `old` to `new`.
#[cfg(target_os = "macos")]
fn patch(old: &[Entry], new: &[Entry], nodes: &[Node], actions: &mut HashMap<MenuId, Action>, root: bool) {
    let mut retitle = false;
    for ((old, new), node) in old.iter().zip(new).zip(nodes) {
        match (old, new, node) {
            (Entry::Header(_), Entry::Header(n), Node::Header) => {
                actions.insert(header_id(), n.action.clone());
            }
            (Entry::Item(o) | Entry::Switch(o), Entry::Item(n) | Entry::Switch(n), Node::Item(native)) => {
                retitle |= o.label != n.label || o.delay != n.delay || o.badge != n.badge || o.enabled != n.enabled;
                if o.enabled != n.enabled {
                    native.set_enabled(n.enabled);
                }
                if o.action != n.action {
                    match &n.action {
                        Some(action) => actions.insert(native.id().clone(), action.clone()),
                        None => actions.remove(native.id()),
                    };
                }
            }
            (Entry::Choice(o), Entry::Choice(n), _) if o.selected != n.selected => retitle = true,
            (Entry::Submenu(o), Entry::Submenu(n), Node::Submenu(native, children)) => {
                retitle |= o.label != n.label || o.value != n.value || o.enabled != n.enabled;
                if o.enabled != n.enabled {
                    native.set_enabled(n.enabled);
                }
                patch(&o.entries, &n.entries, children, actions, false);
            }
            _ => {}
        }
    }
    if retitle {
        mac::set_titles(new, nodes, root);
    }
}

/// `&` doubled: a single one marks a mnemonic.
#[cfg(target_os = "macos")]
fn escape(text: &str) -> String {
    text.replace('&', "&&")
}

/// A row's label, which is the native title; what trails it is set in an attributed title or
/// drawn by a view.
#[cfg(target_os = "macos")]
fn plain(entry: &Entry) -> String {
    match entry {
        Entry::Header(header) => escape(&header.status),
        Entry::Item(item) | Entry::Switch(item) => escape(&item.label),
        Entry::Choice(choice) => escape(&choice.label),
        Entry::Submenu(submenu) => escape(&submenu.label),
        Entry::Separator => String::new(),
    }
}

/// The logo, dimmed unless the core runs, with a dot at the bottom right while something
/// needs attention. On macOS a template image (black + alpha, recolored by the system) of the
/// menu bar logo; elsewhere the app icon's small-size tile in color, the dot red.
fn icon(state: IconState) -> Icon {
    Icon::from_rgba(icon_rgba(state), ICON_SIZE, ICON_SIZE).expect("tray icon image")
}

/// macOS displays the template at 22 pt. Windows uses the 32 px compact tile.
const ICON_SIZE: u32 = if cfg!(windows) { 32 } else { 44 };
const ICON_INSET: u32 = if cfg!(windows) { 0 } else { 6 };
const STOPPED_OPACITY: f32 = if cfg!(windows) { 0.65 } else { 0.35 };
const ICON_TEMPLATE: bool = cfg!(not(windows));
#[cfg(not(windows))]
const ICON_SVG: &[u8] = crate::assets::MENU_BAR_LOGO;
#[cfg(windows)]
const ICON_SVG: &[u8] = crate::assets::LOGO_SMALL_SVG;

fn set_icon(tray: &TrayIcon, state: IconState) {
    #[cfg(target_os = "macos")]
    let _ = tray.set_icon_templated(Some(icon(state)));
    #[cfg(not(target_os = "macos"))]
    let _ = tray.set_icon(Some(icon(state)));
}

/// The logo at `size` px with `inset` px clear on every side, premultiplied.
fn render_logo(size: u32, inset: u32) -> resvg::tiny_skia::Pixmap {
    render_svg(ICON_SVG, size, inset)
}

/// A square SVG at `size` px with `inset` px clear on every side, premultiplied; `currentColor`
/// is black.
fn render_svg(svg: &[u8], size: u32, inset: u32) -> resvg::tiny_skia::Pixmap {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).expect("tray svg");
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("tray icon pixmap");
    let (inset, side) = (inset as f32, (size - 2 * inset) as f32);
    let scale = side / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, inset, inset), &mut pixmap.as_mut());
    pixmap
}

/// Straight (not premultiplied) RGBA.
fn icon_rgba(state: IconState) -> Vec<u8> {
    state_logo(ICON_SIZE, ICON_INSET, state)
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            if ICON_TEMPLATE { [0, 0, 0, c.alpha()] } else { [c.red(), c.green(), c.blue(), c.alpha()] }
        })
        .collect()
}

/// The logo at `size` px with `inset` px clear, dimmed unless the core runs, with the
/// attention dot; premultiplied.
fn state_logo(size: u32, inset: u32, state: IconState) -> resvg::tiny_skia::Pixmap {
    use resvg::tiny_skia::{Pixmap, PixmapPaint, Transform};
    let logo = render_logo(size, inset);
    let mut icon = Pixmap::new(size, size).expect("tray icon pixmap");
    let opacity = if state.running { 1.0 } else { STOPPED_OPACITY };
    icon.draw_pixmap(0, 0, logo.as_ref(), &PixmapPaint { opacity, ..PixmapPaint::default() }, Transform::identity(), None);
    if state.attention {
        mark(&mut icon, inset);
    }
    icon
}

/// The attention dot over the logo's bottom-right corner, in a cleared ring so it reads apart
/// from the logo; opaque, so the dimmed logo leaves it whole.
fn mark(logo: &mut resvg::tiny_skia::Pixmap, inset: u32) {
    use resvg::tiny_skia::{BlendMode, Color, FillRule, Paint, PathBuilder, Transform};
    let size = logo.width() as f32;
    let (radius, ring) = (size * 0.2, size * 0.08);
    let (x, y) = (size - radius - inset as f32 * 0.5, size - radius - inset as f32 * 0.5);
    let mut paint = Paint { blend_mode: BlendMode::Clear, ..Paint::default() };
    if let Some(clear) = PathBuilder::from_circle(x, y, radius + ring) {
        logo.fill_path(&clear, &paint, FillRule::Winding, Transform::identity(), None);
    }
    paint.blend_mode = BlendMode::SourceOver;
    paint.set_color(if ICON_TEMPLATE { Color::BLACK } else { Color::from_rgba8(0xE5, 0x48, 0x4D, 0xFF) });
    if let Some(dot) = PathBuilder::from_circle(x, y, radius) {
        logo.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    //! The header card, the switch, mode and value rows, row icons and checks as template images,
    //! delays right-aligned in submenus; and the menu bar item with the rate beside the icon. No menu
    //! has a check column: checks are images in the icon column, so every label starts at the same
    //! x and custom rows follow the native metrics.

    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

    use app_state::helper::Health;
    use app_state::core::Grade;
    use app_state::tray::{Choice, Entry, Header, Icon, Item, Stat, Submenu, WIDEST_RATE};
    use gpui_kit::assets::IconNamed;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
    use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSAttributedStringNSExtendedStringDrawing, NSAttributedStringNSStringDrawing, NSAutoresizingMaskOptions, NSBackgroundStyle, NSBezierPath, NSBox, NSBoxType, NSColor,
        NSControlSize, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSFont, NSFontAttributeName, NSFontDescriptorSystemDesignRounded,
        NSForegroundColorAttributeName, NSImage, NSImageSymbolConfiguration, NSImageResizingMode, NSImageView, NSMenu, NSMenuItem, NSMutableParagraphStyle,
        NSParagraphStyleAttributeName, NSSegmentDistribution, NSSegmentedControl, NSStatusBar, NSStringDrawingOptions, NSSwitch, NSTextAlignment,
        NSTextField, NSTextTab, NSTitlePosition, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    };
    use objc2_foundation::{NSArray, NSAttributedString, NSData, NSDictionary, NSEdgeInsets, NSMutableAttributedString, NSPoint, NSRange, NSRect, NSSize, NSString};
    use tray_icon::TrayIcon;
    use tray_icon::menu::{ContextMenu, Menu, MenuId};

    use super::Node;
    use crate::assets::AppIcon;

    /// A native row: its height, its icon's and label's x, and the right margin of its
    /// trailing content.
    const ROW_HEIGHT: f64 = 24.0;
    const ICON_X: f64 = 15.0;
    const TEXT_X: f64 = 36.0;
    const RIGHT: f64 = 13.0;
    /// Between a label and its trailing text.
    const TRAILING_GAP: f64 = 20.0;
    const SEMIBOLD: f64 = 0.3;
    /// A row's icon.
    const ROW_ICON: f64 = 16.0;

    fn mtm() -> MainThreadMarker {
        MainThreadMarker::new().expect("tray on the main thread")
    }

    fn width(text: &str, font: &NSFont) -> f64 {
        let attributes = NSDictionary::<NSString, AnyObject>::from_slices(&[unsafe { NSFontAttributeName }], &[font.as_ref()]);
        let string = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(text), &attributes) };
        string.size().width
    }

    fn utf16(text: &str) -> usize {
        text.encode_utf16().count()
    }

    fn delay_color(grade: Grade) -> Retained<NSColor> {
        match grade {
            Grade::Good => NSColor::systemGreenColor(),
            Grade::Fair => NSColor::systemOrangeColor(),
            Grade::Bad => NSColor::systemRedColor(),
        }
    }

    pub fn root(menu: &Menu) -> &NSMenu {
        // SAFETY: muda's `ns_menu` is the `NSMenu` the `Menu` owns and keeps alive.
        unsafe { &*(menu.ns_menu() as *const NSMenu) }
    }

    /// An SVG icon as an image of `points`, drawn at 2x: a template, or in `color`.
    fn image(svg: &[u8], points: f64, color: Option<[u8; 3]>) -> Retained<NSImage> {
        let px = (points * 2.0) as u32;
        let mut pixmap = super::render_svg(svg, px, 0);
        if let Some([r, g, b]) = color {
            for pixel in pixmap.pixels_mut() {
                let a = pixel.alpha() as u16;
                let scale = |c: u8| (c as u16 * a / 255) as u8;
                *pixel = resvg::tiny_skia::PremultipliedColorU8::from_rgba(scale(r), scale(g), scale(b), a as u8).expect("premultiplied");
            }
        }
        let png = pixmap.encode_png().expect("icon png");
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png)).expect("icon image");
        image.setSize(NSSize::new(points, points));
        image.setTemplate(color.is_none());
        image
    }

    fn template(svg: &[u8], points: f64) -> Retained<NSImage> {
        image(svg, points, None)
    }

    /// The speed test's orange, the system orange between its light and dark values.
    const ORANGE: [u8; 3] = [255, 154, 5];

    thread_local! {
        static ROW_ICONS: RefCell<HashMap<Icon, Retained<NSImage>>> = RefCell::new(HashMap::new());
    }

    /// A row's icon: a template, the speed test's in orange.
    fn row_image(icon: Icon) -> Retained<NSImage> {
        let color = (icon == Icon::UrlTest).then_some(ORANGE);
        ROW_ICONS.with(|icons| icons.borrow_mut().entry(icon).or_insert_with(|| image(&super::icon_svg(icon), ROW_ICON, color)).clone())
    }

    /// Keeps an item's image visible: from macOS 27 AppKit hides menu item images unless the item
    /// asks for them (`NSMenuItemImageVisibilityVisible`).
    fn show_image(item: &NSMenuItem) {
        if item.respondsToSelector(objc2::sel!(setPreferredImageVisibility:)) {
            const VISIBLE: isize = 1;
            // SAFETY: the selector exists, as checked; it takes an `NSInteger`.
            unsafe {
                let _: () = msg_send![item, setPreferredImageVisibility: VISIBLE];
            }
        }
    }

    /// What sits in a native row's icon column.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Icon(Icon),
        /// A check, or the room of one.
        Check(bool),
    }

    fn mark(entry: &Entry) -> Option<Mark> {
        match entry {
            Entry::Item(item) => item.icon.map(Mark::Icon).or(item.checked.map(Mark::Check)),
            Entry::Submenu(submenu) => submenu.icon.map(Mark::Icon),
            Entry::Switch(_) | Entry::Choice(_) | Entry::Separator | Entry::Header(_) => None,
        }
    }

    thread_local! {
        static CHECKS: [Retained<NSImage>; 2] = [check_image(false), check_image(true)];
    }

    /// A 16 pt template: the system check mark centered, or nothing.
    fn check_image(checked: bool) -> Retained<NSImage> {
        let symbol = checked.then(|| {
            let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(12.0, SEMIBOLD);
            NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("checkmark"), None)
                .and_then(|image| image.imageWithSymbolConfiguration(&config))
                .expect("checkmark")
        });
        let draw = block2::RcBlock::new(move |_: NSRect| -> Bool {
            if let Some(symbol) = &symbol {
                let size = symbol.size();
                let origin = NSPoint::new(((ROW_ICON - size.width) / 2.0).round(), ((ROW_ICON - size.height) / 2.0).round());
                symbol.drawInRect(NSRect::new(origin, size));
            }
            Bool::YES
        });
        let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(ROW_ICON, ROW_ICON), false, &draw);
        image.setTemplate(true);
        image
    }

    fn mark_image(mark: Mark) -> Retained<NSImage> {
        match mark {
            Mark::Icon(icon) => row_image(icon),
            Mark::Check(checked) => CHECKS.with(|checks| checks[checked as usize].clone()),
        }
    }

    /// Sets each native row's icon or check in one menu level, and in its submenus, where it
    /// differs from `shown`. Rows and native items match one to one once [`add_header`] has run;
    /// the rows with views draw their own.
    pub fn set_marks(menu: &NSMenu, entries: &[Entry], shown: Option<&[Entry]>) {
        for (index, entry) in entries.iter().enumerate() {
            let old = shown.and_then(|shown| shown.get(index));
            let Some(native) = menu.itemAtIndex(index as isize) else { continue };
            if let Some(new) = mark(entry).filter(|new| old.and_then(mark) != Some(*new)) {
                native.setImage(Some(&mark_image(new)));
                show_image(&native);
            }
            // The submenu attached to this item; muda's `Submenu` keeps another `NSMenu` per
            // parent menu.
            if let (Entry::Submenu(submenu), Some(child)) = (entry, native.submenu()) {
                let old = match old {
                    Some(Entry::Submenu(old)) => Some(old.entries.as_slice()),
                    _ => None,
                };
                set_marks(&child, &submenu.entries, old);
            }
        }
    }

    /// What trails a native row's label.
    enum Trailing {
        Delay(u32),
        /// A submenu's choice or a count.
        Value(String),
    }

    impl Trailing {
        fn text(&self) -> String {
            match self {
                Trailing::Delay(delay) => app_state::format::delay(*delay),
                Trailing::Value(value) => value.clone(),
            }
        }
    }

    /// A native row's label, whether it is enabled, and what trails it.
    fn title(entry: &Entry) -> Option<(&str, bool, Option<Trailing>)> {
        match entry {
            Entry::Item(item) => {
                let trailing = item.delay.map(Trailing::Delay).or_else(|| item.badge.clone().map(Trailing::Value));
                Some((&item.label, item.enabled, trailing))
            }
            Entry::Submenu(submenu) => Some((&submenu.label, submenu.enabled, submenu.value.clone().map(Trailing::Value))),
            Entry::Switch(_) | Entry::Choice(_) | Entry::Separator | Entry::Header(_) => None,
        }
    }

    /// A text field's inset of its text.
    const TEXT_PADDING: f64 = 2.0;
    /// How far a root row's value ends from the right edge, clear of the submenu arrow.
    const VALUE_RIGHT: f64 = 34.0;

    fn trailing_font(trailing: &Trailing) -> Retained<NSFont> {
        let font = NSFont::menuFontOfSize(0.0);
        match trailing {
            Trailing::Delay(_) => NSFont::monospacedDigitSystemFontOfSize_weight(font.pointSize(), 0.0),
            Trailing::Value(_) => font,
        }
    }

    /// A root row with a value after its label: a group's choice, the profile, the connections.
    fn value_row(entry: &Entry) -> Option<(&str, &str)> {
        match entry {
            Entry::Item(item) => item.badge.as_deref().map(|badge| (item.label.as_str(), badge)),
            Entry::Submenu(submenu) => submenu.value.as_deref().map(|value| (submenu.label.as_str(), value)),
            _ => None,
        }
    }

    /// The root menu's width: the header card's, or more where a row with a value or the modes
    /// need it. AppKit widens the menu for a longer native row, and the views follow.
    pub fn root_width(entries: &[Entry]) -> f64 {
        let font = NSFont::menuFontOfSize(0.0);
        let label = |label: &str| TEXT_X + TEXT_PADDING + width(label, &font) + TRAILING_GAP;
        let rows = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Choice(choice) => Some(label(&choice.label) + mode_width(choice) + RIGHT),
                Entry::Switch(item) => Some(label(&item.label) + SWITCH.width + RIGHT),
                _ => value_row(entry).map(|(text, value)| label(text) + width(value, &font) + VALUE_RIGHT),
            })
            .fold(0.0, f64::max);
        let header = entries.iter().find_map(|entry| match entry {
            Entry::Header(header) => Some(card_width(header)),
            _ => None,
        });
        header.unwrap_or(CARD_MIN).max(rows).ceil()
    }

    /// Sets every native row's title in one menu level. In the root the title is the label, the
    /// rows with values being views; in a submenu what trails a label follows a right tab stop
    /// beyond the longest label, delays in their tone with even digits, values secondary.
    pub fn set_titles(entries: &[Entry], nodes: &[Node], root: bool) {
        let font = NSFont::menuFontOfSize(0.0);
        if root {
            for (entry, node) in entries.iter().zip(nodes) {
                let Some((label, ..)) = title(entry) else { continue };
                let text = super::escape(label);
                match node {
                    Node::Item(native) => native.set_text(text),
                    Node::Submenu(native, _) => native.set_text(text),
                    Node::Separator(_) | Node::Header => {}
                }
            }
            return;
        }
        let rows = || entries.iter().filter_map(title);
        let labels = rows().map(|(label, ..)| width(label, &font)).fold(0.0, f64::max);
        let trailing = rows().filter_map(|(.., t)| t).map(|t| width(&t.text(), &trailing_font(&t))).fold(0.0, f64::max);
        let stop = (labels + TRAILING_GAP + trailing).floor();
        let style = NSMutableParagraphStyle::new();
        let tab = unsafe { NSTextTab::initWithTextAlignment_location_options(NSTextTab::alloc(), NSTextAlignment::Right, stop, &NSDictionary::new()) };
        style.setTabStops(Some(&NSArray::from_retained_slice(&[tab])));

        for (entry, node) in entries.iter().zip(nodes) {
            let Some((label, enabled, trailing)) = title(entry) else { continue };
            let Some(trailing) = trailing else {
                let text = super::escape(label);
                match node {
                    Node::Item(native) => native.set_text(text),
                    Node::Submenu(native, _) => native.set_text(text),
                    Node::Separator(_) | Node::Header => {}
                }
                continue;
            };
            let trailing_text = trailing.text();
            let text = format!("{label}\t{trailing_text}");
            let title = NSMutableAttributedString::from_nsstring(&NSString::from_str(&text));
            let all = NSRange::new(0, utf16(&text));
            let trailing_range = NSRange::new(utf16(label) + 1, utf16(&trailing_text));
            let color = match (&trailing, enabled) {
                (Trailing::Delay(delay), true) => delay_color(Grade::of_delay(*delay)),
                (Trailing::Value(_), true) => NSColor::secondaryLabelColor(),
                _ => NSColor::tertiaryLabelColor(),
            };
            unsafe {
                title.addAttribute_value_range(NSFontAttributeName, &font, all);
                title.addAttribute_value_range(NSFontAttributeName, &trailing_font(&trailing), trailing_range);
                title.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all);
                // An attributed title keeps its colors when the row is disabled.
                if !enabled {
                    title.addAttribute_value_range(NSForegroundColorAttributeName, &NSColor::disabledControlTextColor(), NSRange::new(0, utf16(label)));
                }
                title.addAttribute_value_range(NSForegroundColorAttributeName, &color, trailing_range);
            }
            match node {
                Node::Item(native) => native.set_attributed_title(Some(&title)),
                Node::Submenu(native, _) => native.set_attributed_title(Some(&title)),
                Node::Separator(_) | Node::Header => {}
            }
        }
    }

    pub struct ClickIvars {
        /// Called with the click's point in the view.
        on_click: Box<dyn Fn(NSPoint)>,
        /// Whether a click closes the menu.
        closes: bool,
        enabled: Cell<bool>,
        /// Called when the row's highlight changes, for rows that draw their own.
        on_highlight: Option<Box<dyn Fn(bool)>>,
        highlighted: Cell<bool>,
    }

    define_class!(
        /// A menu row that takes every click within it, its controls only showing state.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "GpuiBoxTrayRowView"]
        #[ivars = ClickIvars]
        pub struct ClickView;

        impl ClickView {
            #[unsafe(method(hitTest:))]
            fn hit_test(&self, point: NSPoint) -> *mut NSView {
                let frame = self.frame();
                let inside = point.x >= frame.origin.x
                    && point.x < frame.origin.x + frame.size.width
                    && point.y >= frame.origin.y
                    && point.y < frame.origin.y + frame.size.height;
                if inside { self as *const Self as *mut NSView } else { std::ptr::null_mut() }
            }

            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, event: &NSEvent) {
                let ivars = self.ivars();
                if !ivars.enabled.get() {
                    return;
                }
                if ivars.closes {
                    // SAFETY: the item belongs to the menu being tracked, which outlives this call.
                    if let Some(menu) = self.enclosingMenuItem().and_then(|item| unsafe { item.menu() }) {
                        menu.cancelTracking();
                    }
                }
                (ivars.on_click)(self.convertPoint_fromView(event.locationInWindow(), None));
            }

            /// AppKit redraws a row's view when its highlight changes, and draws no highlight
            /// behind a view; the row's subviews change before the drawing.
            #[unsafe(method(viewWillDraw))]
            fn view_will_draw(&self) {
                let ivars = self.ivars();
                if let Some(on_highlight) = &ivars.on_highlight {
                    let highlighted = self.enclosingMenuItem().is_some_and(|item| item.isHighlighted());
                    if ivars.highlighted.replace(highlighted) != highlighted {
                        on_highlight(highlighted);
                    }
                }
                unsafe { msg_send![super(self), viewWillDraw] }
            }

            /// Draws nothing; asks AppKit to redraw the row, and so call `viewWillDraw`, when its
            /// highlight changes.
            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: NSRect) {}
        }
    );

    impl ClickView {
        fn new(size: NSSize, closes: bool, on_click: impl Fn(NSPoint) + 'static, mtm: MainThreadMarker) -> Retained<Self> {
            Self::with_ivars(size, ClickIvars { on_click: Box::new(on_click), closes, enabled: Cell::new(true), on_highlight: None, highlighted: Cell::new(false) }, mtm)
        }

        /// A row that shows its own highlight through `on_highlight`.
        fn highlighting(size: NSSize, closes: bool, on_click: impl Fn(NSPoint) + 'static, on_highlight: impl Fn(bool) + 'static, mtm: MainThreadMarker) -> Retained<Self> {
            let ivars = ClickIvars { on_click: Box::new(on_click), closes, enabled: Cell::new(true), on_highlight: Some(Box::new(on_highlight)), highlighted: Cell::new(false) };
            Self::with_ivars(size, ivars, mtm)
        }

        fn with_ivars(size: NSSize, ivars: ClickIvars, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ivars);
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), size)] };
            // The menu widens its views to its own width.
            view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            view
        }
    }

    /// Keeps `view` at its distance from the right edge as the row widens.
    fn pin_right(view: &NSView) {
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    }

    /// Centers `view` of `height` in a row of `row`.
    fn middle(row: f64, height: f64) -> f64 {
        ((row - height) / 2.0).round()
    }

    /// The menu's side inset, the figures box's inset within the card, and the padding inside it.
    const BOX_SIDE: f64 = 10.0;
    const BOX_PADDING: f64 = 12.0;
    const FIGURE_GAP: f64 = 14.0;
    const STAT_ICON: f64 = 13.0;
    const DOT: f64 = 10.0;
    const CARD_MIN: f64 = 280.0;

    /// The dot and the status, the version at the right; under them, while a core runs, the
    /// rates, connections and memory in a rounded box, each a symbol and value over a label.
    pub struct HeaderCard {
        item: Retained<NSMenuItem>,
        health: Cell<Health>,
        dot: Retained<NSImageView>,
        status: Retained<NSTextField>,
        version: Retained<NSTextField>,
        values: Vec<Retained<NSTextField>>,
    }

    fn stat_svg(stat: Stat) -> Vec<u8> {
        let path = match stat {
            Stat::Upload => AppIcon::Upload.path(),
            Stat::Download => AppIcon::Download.path(),
            Stat::Connections => AppIcon::Network.path(),
            Stat::Memory => AppIcon::Cpu.path(),
        };
        super::svg(&path).into_owned()
    }

    /// The widest value each figure shows, so the columns keep their place.
    fn widest(stat: Stat) -> &'static str {
        match stat {
            Stat::Upload | Stat::Download => "8888 MB/s",
            Stat::Connections => "88888",
            Stat::Memory => "8888 MB",
        }
    }

    fn dot_image(health: Health) -> Retained<NSImage> {
        let color = match health {
            Health::Running => NSColor::systemGreenColor(),
            Health::Failed => NSColor::systemRedColor(),
            Health::Idle => NSColor::tertiaryLabelColor(),
        };
        let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(DOT, 0.0);
        let palette = NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[color]));
        let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("circle.fill"), None).expect("circle.fill");
        let image = symbol.imageWithSymbolConfiguration(&size.configurationByApplyingConfiguration(&palette)).expect("dot");
        image.setTemplate(false);
        image
    }

    fn label(text: &str, font: &NSFont, color: Option<Retained<NSColor>>, mtm: MainThreadMarker) -> Retained<NSTextField> {
        let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        field.setFont(Some(font));
        if let Some(color) = color {
            field.setTextColor(Some(&color));
        }
        field.sizeToFit();
        field
    }

    struct CardFonts {
        status: Retained<NSFont>,
        version: Retained<NSFont>,
        value: Retained<NSFont>,
        caption: Retained<NSFont>,
    }

    fn card_fonts() -> CardFonts {
        let plain = NSFont::monospacedDigitSystemFontOfSize_weight(13.0, SEMIBOLD);
        let value = plain.fontDescriptor().fontDescriptorWithDesign(unsafe { NSFontDescriptorSystemDesignRounded }).and_then(|d| NSFont::fontWithDescriptor_size(&d, 13.0)).unwrap_or(plain);
        CardFonts {
            status: NSFont::systemFontOfSize_weight(15.0, SEMIBOLD),
            version: NSFont::monospacedSystemFontOfSize_weight(11.0, 0.0),
            value,
            caption: NSFont::systemFontOfSize(10.0),
        }
    }

    /// Each figure's column: its symbol and its widest value.
    fn columns(header: &Header, fonts: &CardFonts) -> Vec<f64> {
        header.stats.as_deref().unwrap_or_default().iter().map(|(stat, _)| STAT_ICON + 4.0 + width(widest(*stat), &fonts.value).ceil()).collect()
    }

    /// Wide enough for the figures, the status and the version: the menu's least width.
    fn card_width(header: &Header) -> f64 {
        let fonts = card_fonts();
        let columns = columns(header, &fonts);
        let figures = 2.0 * BOX_SIDE + 2.0 * BOX_PADDING + columns.iter().sum::<f64>() + FIGURE_GAP * columns.len().saturating_sub(1) as f64;
        let line = TEXT_X + width("Helper 未安装", &fonts.status) + TRAILING_GAP + width(header.version.as_deref().unwrap_or(""), &fonts.version) + RIGHT;
        figures.max(line).max(CARD_MIN).ceil()
    }

    /// Inserts the card, `width` wide, where the header row is; muda has no custom views.
    /// Clicking it closes the menu and calls `on_click`.
    pub fn add_header(menu: &Menu, entries: &[Entry], width: f64, on_click: impl Fn() + 'static) -> Option<HeaderCard> {
        let (index, header) = entries.iter().enumerate().find_map(|(i, e)| match e {
            Entry::Header(header) => Some((i, header)),
            _ => None,
        })?;
        let mtm = mtm();
        let fonts = card_fonts();
        let columns = columns(header, &fonts);
        let card_width = width;
        let stats = header.stats.as_deref().unwrap_or_default();

        let status = label(&header.status, &fonts.status, None, mtm);
        let version = label(header.version.as_deref().unwrap_or(""), &fonts.version, Some(NSColor::secondaryLabelColor()), mtm);
        let value_height = label("8", &fonts.value, None, mtm).frame().size.height;
        let caption_height = label("8", &fonts.caption, None, mtm).frame().size.height;
        let box_height = if stats.is_empty() { 0.0 } else { 2.0 * 8.0 + value_height + 1.0 + caption_height };
        let status_height = status.frame().size.height;
        let line = status_height.max(ROW_HEIGHT);
        let height = 4.0 + line + if stats.is_empty() { 4.0 } else { 4.0 + box_height + 6.0 };

        let view = ClickView::new(NSSize::new(card_width, height), true, move |_| on_click(), mtm);
        let line_y = height - 4.0 - line;
        status.setFrameOrigin(NSPoint::new(TEXT_X, line_y + middle(line, status_height)));
        let version_size = version.frame().size;
        version.setFrameOrigin(NSPoint::new(card_width - RIGHT - version_size.width, line_y + middle(line, version_size.height)));
        pin_right(&version);
        let dot = NSImageView::imageViewWithImage(&dot_image(header.health), mtm);
        dot.setFrame(NSRect::new(NSPoint::new(ICON_X + (ROW_ICON - DOT) / 2.0, line_y + middle(line, DOT)), NSSize::new(DOT, DOT)));
        for subview in [dot.as_ref() as &NSView, status.as_ref(), version.as_ref()] {
            view.addSubview(subview);
        }

        let mut values = Vec::new();
        if !stats.is_empty() {
            let frame = NSBox::new(mtm);
            frame.setBoxType(NSBoxType::Custom);
            frame.setTitlePosition(NSTitlePosition::NoTitle);
            frame.setBorderColor(&NSColor::clearColor());
            frame.setCornerRadius(8.0);
            frame.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.06));
            frame.setFrame(NSRect::new(NSPoint::new(BOX_SIDE, 6.0), NSSize::new(card_width - 2.0 * BOX_SIDE, box_height)));
            frame.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            view.addSubview(&frame);

            let free = card_width - 2.0 * BOX_SIDE - 2.0 * BOX_PADDING - columns.iter().sum::<f64>();
            let gap = if columns.len() > 1 { free / (columns.len() - 1) as f64 } else { 0.0 };
            let top = 6.0 + box_height - 8.0;
            let mut x = BOX_SIDE + BOX_PADDING;
            // Columns after the first move with a wider menu, in proportion.
            let spread = NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin;
            for (i, ((stat, value), column)) in stats.iter().zip(&columns).enumerate() {
                let icon = NSImageView::imageViewWithImage(&template(&stat_svg(*stat), STAT_ICON), mtm);
                icon.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                icon.setFrame(NSRect::new(NSPoint::new(x, (top - value_height / 2.0 - STAT_ICON / 2.0).round()), NSSize::new(STAT_ICON, STAT_ICON)));
                let field = label(value, &fonts.value, None, mtm);
                field.setFrame(NSRect::new(NSPoint::new(x + STAT_ICON + 4.0, top - value_height), NSSize::new(column - STAT_ICON - 4.0, value_height)));
                let caption = label(stat.label(), &fonts.caption, Some(NSColor::secondaryLabelColor()), mtm);
                caption.setFrameOrigin(NSPoint::new(x, top - value_height - 1.0 - caption_height));
                for subview in [icon.as_ref() as &NSView, field.as_ref(), caption.as_ref()] {
                    if i > 0 {
                        subview.setAutoresizingMask(spread);
                    }
                    view.addSubview(subview);
                }
                values.push(field);
                x += column + gap;
            }
        }

        let item = NSMenuItem::new(mtm);
        item.setView(Some(&view));
        root(menu).insertItem_atIndex(&item, index as isize);
        Some(HeaderCard { item, health: Cell::new(header.health), dot, status, version, values })
    }

    impl HeaderCard {
        /// Takes the card out of `menu`.
        pub fn remove(&self, menu: &NSMenu) {
            menu.removeItem(&self.item);
        }

        /// The texts and dot of a header of the same shape.
        pub fn update(&self, header: &Header) {
            let set = |field: &NSTextField, text: &str| {
                if field.stringValue().to_string() != text {
                    field.setStringValue(&NSString::from_str(text));
                    field.sizeToFit();
                }
            };
            set(&self.status, &header.status);
            if self.health.replace(header.health) != header.health {
                self.dot.setImage(Some(&dot_image(header.health)));
            }
            let version = header.version.as_deref().unwrap_or("");
            if self.version.stringValue().to_string() != version {
                // Grows to the left, its right edge kept.
                let frame = self.version.frame();
                set(&self.version, version);
                let size = self.version.frame().size;
                self.version.setFrameOrigin(NSPoint::new(frame.origin.x + frame.size.width - size.width, frame.origin.y));
            }
            for (field, (_, value)) in self.values.iter().zip(header.stats.as_deref().unwrap_or_default()) {
                if field.stringValue().to_string() != *value {
                    field.setStringValue(&NSString::from_str(value));
                }
            }
        }
    }

    /// A row of the switch: the icon, the label and the switch at the right.
    struct SwitchRow {
        item: Item,
        view: Retained<ClickView>,
        label: Retained<NSTextField>,
        icon: Option<Retained<NSImageView>>,
        switch: Retained<NSSwitch>,
    }

    /// The modes: the icon, the label and a segmented control at the right.
    struct ChoiceRow {
        choice: Choice,
        control: Retained<NSSegmentedControl>,
    }

    /// A row with a value: the icon, the label, the value right-aligned and, for a submenu, the
    /// arrow; its highlight drawn as AppKit draws a native row's.
    struct ValueRow {
        view: Retained<ClickView>,
        kind: Option<Icon>,
        icon: Option<Retained<NSImageView>>,
        /// The images the highlight tints.
        images: Rc<RefCell<Vec<Retained<NSImageView>>>>,
        label: Retained<NSTextField>,
        value: Retained<NSTextField>,
        arrow: Option<Retained<NSImageView>>,
        enabled: bool,
    }

    enum Row {
        Switch(SwitchRow),
        Choice(ChoiceRow),
        Value(ValueRow),
    }

    /// The root menu's rows with views: switches, choices and rows with values, by index.
    #[derive(Default)]
    pub struct Rows(Vec<(usize, Row)>);

    /// The mini switch as AppKit draws it.
    const SWITCH: NSSize = NSSize::new(36.0, 16.0);
    const CHOICE_HEIGHT: f64 = 28.0;

    /// The highlight's inset from the menu's sides and its corner radius, as AppKit draws it.
    const HIGHLIGHT_INSET: f64 = 5.0;
    const HIGHLIGHT_RADIUS: f64 = 7.0;
    /// The material of AppKit's own menu highlight; it has no public name.
    const HIGHLIGHT_MATERIAL: NSVisualEffectMaterial = NSVisualEffectMaterial(36);
    /// The submenu arrow: the symbol, its size, and its frame's distance from the right edge and
    /// the bottom, where AppKit draws its own.
    const ARROW_POINTS: f64 = 11.5;
    const ARROW_RIGHT: f64 = 28.0;
    const ARROW_BOTTOM: f64 = 6.0;

    fn highlight_view(width: f64, mtm: MainThreadMarker) -> Retained<NSVisualEffectView> {
        let side = 2.0 * HIGHLIGHT_RADIUS + 1.0;
        let draw = block2::RcBlock::new(|rect: NSRect| -> Bool {
            NSColor::blackColor().set();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, HIGHLIGHT_RADIUS, HIGHLIGHT_RADIUS).fill();
            Bool::YES
        });
        let mask = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(side, side), false, &draw);
        mask.setCapInsets(NSEdgeInsets { top: HIGHLIGHT_RADIUS, left: HIGHLIGHT_RADIUS, bottom: HIGHLIGHT_RADIUS, right: HIGHLIGHT_RADIUS });
        mask.setResizingMode(NSImageResizingMode::Stretch);
        let view = NSVisualEffectView::new(mtm);
        view.setFrame(NSRect::new(NSPoint::new(HIGHLIGHT_INSET, 0.0), NSSize::new(width - 2.0 * HIGHLIGHT_INSET, ROW_HEIGHT)));
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        view.setMaterial(HIGHLIGHT_MATERIAL);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        view.setEmphasized(true);
        view.setMaskImage(Some(&mask));
        view.setHidden(true);
        view
    }

    fn arrow_image() -> Retained<NSImage> {
        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(ARROW_POINTS, 0.0);
        NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("chevron.right"), None)
            .and_then(|image| image.imageWithSymbolConfiguration(&config))
            .expect("chevron.right")
    }

    /// The modes as a small segmented control of equal segments, fitted to its labels.
    fn mode_control(choice: &Choice, mtm: MainThreadMarker) -> Retained<NSSegmentedControl> {
        let control = NSSegmentedControl::new(mtm);
        control.setSegmentCount(choice.options.len() as isize);
        for (segment, (label, _)) in choice.options.iter().enumerate() {
            control.setLabel_forSegment(&NSString::from_str(label), segment as isize);
        }
        control.setControlSize(NSControlSize::Small);
        control.setFont(Some(&NSFont::systemFontOfSize(NSFont::smallSystemFontSize())));
        control.setSegmentDistribution(NSSegmentDistribution::FillEqually);
        control.sizeToFit();
        control
    }

    thread_local! {
        static MODE_WIDTHS: RefCell<HashMap<Vec<String>, f64>> = RefCell::new(HashMap::new());
    }

    /// The width of the modes' control, measured once per set of modes.
    fn mode_width(choice: &Choice) -> f64 {
        let labels: Vec<String> = choice.options.iter().map(|(label, _)| label.clone()).collect();
        MODE_WIDTHS.with(|widths| *widths.borrow_mut().entry(labels).or_insert_with(|| mode_control(choice, mtm()).frame().size.width))
    }

    fn on(checked: Option<bool>) -> isize {
        if checked == Some(true) { NSControlStateValueOn } else { NSControlStateValueOff }
    }

    fn row_icon(icon: Option<Icon>, height: f64, view: &NSView, mtm: MainThreadMarker) -> Option<Retained<NSImageView>> {
        let icon = NSImageView::imageViewWithImage(&row_image(icon?), mtm);
        icon.setContentTintColor(Some(&NSColor::labelColor()));
        icon.setFrame(NSRect::new(NSPoint::new(ICON_X, middle(height, ROW_ICON)), NSSize::new(ROW_ICON, ROW_ICON)));
        view.addSubview(&icon);
        Some(icon)
    }

    fn row_label(text: &str, height: f64, view: &NSView, mtm: MainThreadMarker) -> Retained<NSTextField> {
        let field = label(text, &NSFont::menuFontOfSize(0.0), None, mtm);
        field.setFrameOrigin(NSPoint::new(TEXT_X, middle(height, field.frame().size.height)));
        view.addSubview(&field);
        field
    }

    impl Rows {
        /// Gives the switches, the modes and the rows with values their views, `row_width` wide. A
        /// click on a switch flips it at once, a click on the modes leaves the pick to the core's
        /// reply; both keep the menu open and send the row's id to `send`. A click on an item with
        /// a value closes the menu and sends its id.
        pub fn add(menu: &NSMenu, entries: &[Entry], nodes: &[Node], row_width: f64, send: impl Fn(MenuId) + Clone + 'static) -> Self {
            let mtm = mtm();
            let mut rows = Vec::new();
            for (index, (entry, node)) in entries.iter().zip(nodes).enumerate() {
                let Some(native) = menu.itemAtIndex(index as isize) else { continue };
                match (entry, node) {
                    (Entry::Switch(item), Node::Item(muda)) => {
                        let switch = NSSwitch::new(mtm);
                        switch.setControlSize(NSControlSize::Mini);
                        switch.setFrame(NSRect::new(NSPoint::new(row_width - RIGHT - SWITCH.width, middle(ROW_HEIGHT, SWITCH.height)), SWITCH));
                        switch.setState(on(item.checked));
                        let id = muda.id().clone();
                        let (send, toggled) = (send.clone(), switch.clone());
                        let view = ClickView::new(NSSize::new(row_width, ROW_HEIGHT), false, move |_| {
                            toggled.setState(if toggled.state() == NSControlStateValueOn { NSControlStateValueOff } else { NSControlStateValueOn });
                            send(id.clone());
                        }, mtm);
                        let icon = row_icon(item.icon, ROW_HEIGHT, &view, mtm);
                        let label = row_label(&item.label, ROW_HEIGHT, &view, mtm);
                        pin_right(&switch);
                        view.addSubview(&switch);
                        native.setView(Some(&view));
                        let row = SwitchRow { item: item.clone(), view, label, icon, switch };
                        row.show_enabled();
                        rows.push((index, Row::Switch(row)));
                    }
                    (Entry::Choice(choice), Node::Item(_)) => {
                        let control = mode_control(choice, mtm);
                        let count = choice.options.len();
                        control.setSelectedSegment(choice.selected.map_or(-1, |i| i as isize));
                        let size = control.frame().size;
                        control.setFrameOrigin(NSPoint::new(row_width - RIGHT - size.width, middle(CHOICE_HEIGHT, size.height)));
                        let (send, picked) = (send.clone(), control.clone());
                        let view = ClickView::new(NSSize::new(row_width, CHOICE_HEIGHT), false, move |point| {
                            let frame = picked.frame();
                            let x = point.x - frame.origin.x;
                            if count == 0 || x < 0.0 || x >= frame.size.width {
                                return;
                            }
                            let option = ((x / (frame.size.width / count as f64)) as usize).min(count - 1);
                            send(super::choice_id(index, option));
                        }, mtm);
                        row_icon(choice.icon, CHOICE_HEIGHT, &view, mtm);
                        row_label(&choice.label, CHOICE_HEIGHT, &view, mtm);
                        pin_right(&control);
                        view.addSubview(&control);
                        native.setView(Some(&view));
                        rows.push((index, Row::Choice(ChoiceRow { choice: choice.clone(), control })));
                    }
                    (Entry::Item(Item { icon, label, badge: Some(value), enabled, .. }), Node::Item(muda)) => {
                        let (id, send) = (muda.id().clone(), send.clone());
                        let row = ValueRow::add(&native, *icon, label, value, *enabled, false, row_width, move || send(id.clone()), mtm);
                        rows.push((index, Row::Value(row)));
                    }
                    (Entry::Submenu(Submenu { icon, label, value: Some(value), enabled, .. }), Node::Submenu(..)) => {
                        let row = ValueRow::add(&native, *icon, label, value, *enabled, true, row_width, || {}, mtm);
                        rows.push((index, Row::Value(row)));
                    }
                    _ => {}
                }
            }
            Self(rows)
        }

        /// Brings the rows to `entries`, the switches and the choices matched in order, the rows
        /// around them possibly changed. A switch follows a new state, and its own once its
        /// command ends; a choice with the same options follows a new pick.
        pub fn update(&mut self, entries: &[Entry]) {
            let mut switches = entries.iter().filter_map(|entry| match entry {
                Entry::Switch(item) => Some(item),
                _ => None,
            });
            let mut choices = entries.iter().filter_map(|entry| match entry {
                Entry::Choice(choice) => Some(choice),
                _ => None,
            });
            let mut values = entries.iter().filter_map(|entry| {
                let enabled = match entry {
                    Entry::Item(item) => item.enabled,
                    Entry::Submenu(submenu) => submenu.enabled,
                    _ => true,
                };
                let icon = match entry {
                    Entry::Item(item) => item.icon,
                    Entry::Submenu(submenu) => submenu.icon,
                    _ => None,
                };
                value_row(entry).map(|(label, value)| (icon, label, value, enabled))
            });
            for (_, row) in &mut self.0 {
                match row {
                    Row::Switch(row) => {
                        let Some(item) = switches.next() else { continue };
                        if row.item.checked != item.checked || (item.enabled && !row.item.enabled) {
                            row.switch.setState(on(item.checked));
                        }
                        if row.item.label != item.label {
                            row.label.setStringValue(&NSString::from_str(&item.label));
                            row.label.sizeToFit();
                        }
                        let enabled = row.item.enabled != item.enabled;
                        row.item = item.clone();
                        if enabled {
                            row.show_enabled();
                        }
                    }
                    Row::Choice(row) => {
                        let Some(choice) = choices.next().filter(|choice| choice.options == row.choice.options) else { continue };
                        if row.choice.selected != choice.selected {
                            row.control.setSelectedSegment(choice.selected.map_or(-1, |i| i as isize));
                        }
                        row.choice = choice.clone();
                    }
                    Row::Value(row) => {
                        let Some((icon, label, value, enabled)) = values.next() else { continue };
                        row.update(icon, label, value, enabled);
                    }
                }
            }
        }
    }

    impl ValueRow {
        /// Gives `native` the row's view. A click on an item closes the menu and calls `on_click`;
        /// a submenu opens as a native one does.
        #[allow(clippy::too_many_arguments)]
        fn add(native: &NSMenuItem, icon: Option<Icon>, label: &str, value: &str, enabled: bool, submenu: bool, width: f64, on_click: impl Fn() + 'static, mtm: MainThreadMarker) -> Self {
            let icon_kind = icon;
            let highlight = highlight_view(width, mtm);
            let fields: Rc<RefCell<Vec<Retained<NSTextField>>>> = Rc::default();
            let images: Rc<RefCell<Vec<Retained<NSImageView>>>> = Rc::default();
            let on_highlight = {
                let (highlight, fields, images) = (highlight.clone(), fields.clone(), images.clone());
                move |on: bool| {
                    highlight.setHidden(!on);
                    let style = if on { NSBackgroundStyle::Emphasized } else { NSBackgroundStyle::Normal };
                    for field in fields.borrow().iter() {
                        if let Some(cell) = field.cell() {
                            cell.setBackgroundStyle(style);
                        }
                    }
                    let tint = if on { NSColor::selectedMenuItemTextColor() } else { NSColor::labelColor() };
                    for image in images.borrow().iter() {
                        image.setContentTintColor(Some(&tint));
                    }
                }
            };
            let view = ClickView::highlighting(NSSize::new(width, ROW_HEIGHT), !submenu, move |_| on_click(), on_highlight, mtm);
            view.addSubview(&highlight);
            let icon = row_icon(icon, ROW_HEIGHT, &view, mtm);
            let label = row_label(label, ROW_HEIGHT, &view, mtm);
            let value_field = self::label(value, &NSFont::menuFontOfSize(0.0), Some(NSColor::secondaryLabelColor()), mtm);
            let size = value_field.frame().size;
            value_field.setFrameOrigin(NSPoint::new(width - VALUE_RIGHT + TEXT_PADDING - size.width, middle(ROW_HEIGHT, size.height)));
            pin_right(&value_field);
            view.addSubview(&value_field);
            let arrow = submenu.then(|| {
                let image = arrow_image();
                let arrow = NSImageView::imageViewWithImage(&image, mtm);
                arrow.setContentTintColor(Some(&NSColor::labelColor()));
                arrow.setFrame(NSRect::new(NSPoint::new(width - ARROW_RIGHT, ARROW_BOTTOM), image.size()));
                pin_right(&arrow);
                view.addSubview(&arrow);
                arrow
            });
            fields.borrow_mut().extend([label.clone(), value_field.clone()]);
            images.borrow_mut().extend(icon.iter().chain(&arrow).cloned());
            native.setView(Some(&view));
            let row = Self { view, kind: icon_kind, icon, images, label, value: value_field, arrow, enabled };
            row.show_enabled();
            row
        }

        fn update(&mut self, icon: Option<Icon>, label: &str, value: &str, enabled: bool) {
            if self.kind != icon {
                self.kind = icon;
                match (self.icon.take(), icon) {
                    (Some(view), Some(icon)) => {
                        view.setImage(Some(&row_image(icon)));
                        self.icon = Some(view);
                    }
                    (Some(view), None) => {
                        view.removeFromSuperview();
                        self.images.borrow_mut().retain(|image| !std::ptr::eq(&**image, &*view));
                    }
                    (None, icon) => {
                        self.icon = row_icon(icon, ROW_HEIGHT, &self.view, mtm());
                        self.images.borrow_mut().extend(self.icon.clone());
                    }
                }
                self.show_enabled();
            }
            if self.label.stringValue().to_string() != label {
                self.label.setStringValue(&NSString::from_str(label));
                self.label.sizeToFit();
            }
            if self.value.stringValue().to_string() != value {
                // Grows to the left, its right edge kept.
                let frame = self.value.frame();
                self.value.setStringValue(&NSString::from_str(value));
                self.value.sizeToFit();
                let size = self.value.frame().size;
                self.value.setFrameOrigin(NSPoint::new(frame.origin.x + frame.size.width - size.width, frame.origin.y));
            }
            if self.enabled != enabled {
                self.enabled = enabled;
                self.show_enabled();
            }
        }

        fn show_enabled(&self) {
            let enabled = self.enabled;
            self.view.ivars().enabled.set(enabled);
            let (label, value) = if enabled {
                (NSColor::labelColor(), NSColor::secondaryLabelColor())
            } else {
                (NSColor::disabledControlTextColor(), NSColor::tertiaryLabelColor())
            };
            self.label.setTextColor(Some(&label));
            self.value.setTextColor(Some(&value));
            for image in self.icon.iter().chain(&self.arrow) {
                image.setAlphaValue(if enabled { 1.0 } else { 0.4 });
            }
        }
    }

    impl SwitchRow {
        fn show_enabled(&self) {
            let enabled = self.item.enabled;
            self.view.ivars().enabled.set(enabled);
            self.switch.setEnabled(enabled);
            let color = if enabled { NSColor::labelColor() } else { NSColor::disabledControlTextColor() };
            self.label.setTextColor(Some(&color));
            if let Some(icon) = &self.icon {
                icon.setAlphaValue(if enabled { 1.0 } else { 0.4 });
            }
        }
    }

    /// The logo at 22 pt, as the icon-only item shows it, drawn at 2x.
    const ICON_POINTS: f64 = 22.0;
    /// Between the logo and the text, between the arrows and the rates, and after the text.
    const SPACING: f64 = 2.0;
    const ARROW_GAP: f64 = 2.0;
    const TRAILING: f64 = 4.0;

    thread_local! {
        /// The menu bar template at 2x and full strength, without and with the attention dot:
        /// the rates, and so this image, show only while the core runs.
        static LOGOS: [Retained<NSImage>; 2] = [false, true].map(|attention| {
            let mut pixmap = super::state_logo(super::ICON_SIZE, super::ICON_INSET, super::IconState { running: true, attention });
            for pixel in pixmap.pixels_mut() {
                *pixel = resvg::tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, pixel.alpha()).expect("black");
            }
            let png = pixmap.encode_png().expect("tray icon png");
            let logo = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png)).expect("tray icon image");
            logo.setSize(NSSize::new(ICON_POINTS, ICON_POINTS));
            logo
        });
    }

    /// Lines in `font`, each `line_height` high, aligned `alignment`; black, for a template.
    fn bar_text(lines: &[&str], font: &NSFont, line_height: f64, alignment: NSTextAlignment) -> Retained<NSMutableAttributedString> {
        let style = NSMutableParagraphStyle::new();
        style.setAlignment(alignment);
        style.setMinimumLineHeight(line_height);
        style.setMaximumLineHeight(line_height);
        let text = lines.join("\n");
        let title = NSMutableAttributedString::from_nsstring(&NSString::from_str(&text));
        let all = NSRange::new(0, utf16(&text));
        unsafe {
            title.addAttribute_value_range(NSFontAttributeName, font, all);
            title.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all);
            title.addAttribute_value_range(NSForegroundColorAttributeName, &NSColor::blackColor(), all);
        }
        title
    }

    /// Shows `lines` beside the logo (with the attention dot when `attention`), as one template
    /// image so the system colors it for the menu bar and the highlighted item: two lines are the
    /// upload and download rates, each after its arrow, the arrows in one column and the rates
    /// right-aligned; one line is the total rate.
    pub fn set_bar(tray: &TrayIcon, lines: &[String], attention: bool) {
        let Some(item) = tray.ns_status_item() else { return };
        let mtm = mtm();
        let Some(button) = item.button(mtm) else { return };

        let logo = LOGOS.with(|logos| logos[usize::from(attention)].clone());

        let two = lines.len() > 1;
        let font = NSFont::monospacedDigitSystemFontOfSize_weight(if two { 9.0 } else { 11.0 }, 0.0);
        let arrow_font = NSFont::systemFontOfSize_weight(if two { 8.0 } else { 10.0 }, SEMIBOLD);
        let line_height = if two { 10.0 } else { 13.0 };
        let arrows: &[&str] = if two { &["↑", "↓"] } else { &[] };
        let arrow_width = arrows.iter().map(|a| width(a, &arrow_font)).fold(0.0, f64::max).ceil();
        let arrow_space = if two { arrow_width + ARROW_GAP } else { 0.0 };
        let text_width = width(WIDEST_RATE, &font).ceil();
        let rates = bar_text(&lines.iter().map(String::as_str).collect::<Vec<_>>(), &font, line_height, NSTextAlignment::Right);
        let arrows = bar_text(arrows, &arrow_font, line_height, NSTextAlignment::Left);

        let height = NSStatusBar::systemStatusBar().thickness();
        let size = NSSize::new(ICON_POINTS + SPACING + arrow_space + text_width + TRAILING, height);
        let text_height = line_height * lines.len() as f64;
        let text_y = ((height - text_height) / 2.0).floor();
        let arrow_rect = NSRect::new(NSPoint::new(ICON_POINTS + SPACING, text_y), NSSize::new(arrow_width, text_height));
        let rate_rect = NSRect::new(NSPoint::new(ICON_POINTS + SPACING + arrow_space, text_y), NSSize::new(text_width, text_height));
        let logo_rect = NSRect::new(NSPoint::new(0.0, ((height - ICON_POINTS) / 2.0).floor()), NSSize::new(ICON_POINTS, ICON_POINTS));
        let draw = block2::RcBlock::new(move |_: NSRect| -> Bool {
            logo.drawInRect(logo_rect);
            arrows.drawWithRect_options_context(arrow_rect, NSStringDrawingOptions::UsesLineFragmentOrigin, None);
            rates.drawWithRect_options_context(rate_rect, NSStringDrawingOptions::UsesLineFragmentOrigin, None);
            Bool::YES
        });
        let image = NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
        image.setTemplate(true);
        button.setImage(Some(&image));
        // Sizes tray-icon's click target to the wider button; the title stays empty.
        tray.set_title(None::<&str>);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    fn alpha(rgba: &[u8], x: u32, y: u32) -> u8 {
        rgba[((y * ICON_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    #[cfg(not(windows))]
    fn icon_is_a_template_of_the_logo_inset_on_every_side() {
        let rgba = icon_rgba(IconState { running: true, attention: false });
        assert_eq!(rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[..3] == [0, 0, 0]));
        let max = |pred: &dyn Fn(u32, u32) -> bool| {
            (0..ICON_SIZE).flat_map(|y| (0..ICON_SIZE).map(move |x| (x, y))).filter(|&(x, y)| pred(x, y)).map(|(x, y)| alpha(&rgba, x, y)).max().unwrap()
        };
        assert_eq!(max(&|x, y| x < ICON_INSET || y < ICON_INSET || x >= ICON_SIZE - ICON_INSET || y >= ICON_SIZE - ICON_INSET), 0);
        assert_eq!(max(&|_, _| true), 255);
    }

    #[test]
    fn stopped_icon_is_the_same_shape_at_reduced_opacity() {
        let (on, off) = (icon_rgba(IconState { running: true, attention: false }), icon_rgba(IconState { running: false, attention: false }));
        for (a, b) in on.as_chunks::<4>().0.iter().zip(off.as_chunks::<4>().0) {
            assert!(b[3].abs_diff((a[3] as f32 * STOPPED_OPACITY).round() as u8) <= 1, "{} vs {}", b[3], a[3]);
        }
    }

    #[test]
    fn the_attention_dot_is_whole_on_a_dimmed_logo_and_leaves_the_rest() {
        for running in [false, true] {
            let plain = icon_rgba(IconState { running, attention: false });
            let marked = icon_rgba(IconState { running, attention: true });
            let size = ICON_SIZE as f32;
            let center = (size - size * 0.2 - ICON_INSET as f32 * 0.5) as u32;
            let at = |rgba: &[u8], x: u32, y: u32| rgba[((y * ICON_SIZE + x) * 4 + 3) as usize];
            assert_eq!(at(&marked, center, center), 255);
            // The top-left quarter is the logo alone.
            for y in 0..ICON_SIZE / 2 {
                for x in 0..ICON_SIZE / 2 {
                    assert_eq!(at(&marked, x, y), at(&plain, x, y));
                }
            }
        }
    }

    #[test]
    fn every_row_icon_is_among_the_assets_and_draws() {
        use spec::Icon as I;
        let icons = [
            I::Selector, I::Automatic, I::UrlTest, I::SystemProxy, I::Tun, I::Mode, I::ProxyCommand, I::CloseConnections, I::Profiles, I::Logs, I::About, I::MainWindow, I::Quit,
        ];
        for icon in icons {
            let pixmap = render_svg(&icon_svg(icon), 32, 0);
            assert!(pixmap.pixels().iter().any(|p| p.alpha() > 0), "{icon:?} draws nothing");
        }
    }
}

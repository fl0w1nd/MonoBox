//! The tray icon and its menu, mirrored from [`app_state::tray::menu`]. The app keeps running
//! here after its window is closed; quitting follows the saved action or the user's choice. Rows
//! carry the app's icons. On macOS the header is a card of the status and the running core's
//! figures, the switches and the modes are rows of controls that keep the menu open, rows with a
//! value show it right-aligned before the arrow, and the menu bar item can show the rate beside
//! the icon. On Windows the switches are check rows and the
//! modes a submenu.

use std::borrow::Cow;
use std::collections::HashMap;

use app_state::profiles::MenuBarRate;
use app_state::tray::{self as spec, Action, Entry};
use gpui_kit::assets::IconNamed;
use gpui_kit::{App, AppContext, AssetSource, ClipboardItem, Context, Entity};
use helper_api::proto::CoreState;
use tokio::sync::mpsc;
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::assets::{AppAssets, AppIcon};
use crate::model::Model;
use crate::view::Page;
use crate::view::widgets::AnyIcon;

pub struct Tray {
    icon: TrayIcon,
    menu: Menu,
    /// The rows the native menu shows, and its items in the same order.
    shown: Vec<Entry>,
    nodes: Vec<Node>,
    actions: HashMap<MenuId, Action>,
    /// Where clicks outside muda's items go, as menu events.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    clicks: mpsc::UnboundedSender<MenuId>,
    #[cfg(target_os = "macos")]
    header: Option<mac::HeaderCard>,
    #[cfg(target_os = "macos")]
    rows: mac::Rows,
    /// The width the macOS rows were laid out for.
    #[cfg(target_os = "macos")]
    width: f64,
    /// The icon's opacity: whether the core runs.
    running: Option<bool>,
    /// The lines beside the macOS menu bar icon; `None`: the icon alone.
    bar: Option<Vec<String>>,
}

/// A native menu item, children included.
enum Node {
    Separator(PredefinedMenuItem),
    /// Off macOS the status row and, while a core runs, a disabled row of figures; on macOS empty,
    /// the card being a view added to the menu directly.
    Header(Vec<MenuItem>),
    /// Also a switch or the modes on macOS, which carry a view.
    Item(MenuItem),
    /// Also a switch off macOS.
    Check(CheckMenuItem),
    /// Also the modes off macOS.
    Submenu(Submenu, Vec<Node>),
}

impl Node {
    fn items(&self) -> Vec<&dyn IsMenuItem> {
        match self {
            Node::Separator(item) => vec![item],
            Node::Header(items) => items.iter().map(|item| item as &dyn IsMenuItem).collect(),
            Node::Item(item) => vec![item],
            Node::Check(item) => vec![item],
            Node::Submenu(item, _) => vec![item],
        }
    }
}

/// The header's id among the menu's.
fn header_id() -> MenuId {
    MenuId::new("tray-header")
}

/// The id of option `option` of the choice at `row`, on macOS, where options are not items.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn choice_id(row: usize, option: usize) -> MenuId {
    MenuId::new(format!("tray-choice-{row}-{option}"))
}

/// What the tray reads from the model.
struct View {
    menu: Vec<Entry>,
    running: bool,
    bar: Option<Vec<String>>,
}

pub fn install(model: Entity<Model>, cx: &mut App) -> Entity<Tray> {
    let builder = TrayIconBuilder::new().with_tooltip("gpui-box");
    #[cfg(windows)]
    let builder = builder.with_menu_on_left_click(false);
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon(false));
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon(false));
    let icon = builder.build().expect("tray icon");

    // Menu events arrive on the main thread's event loop; hand them to a GPUI task.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let clicks = tx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = tx.send(event.id);
    }));

    // The icon keeps this menu; updates change its items in place, so an open menu stays open.
    let menu = Menu::new();
    icon.set_menu(Some(Box::new(menu.clone())));

    let tray = cx.new(|cx: &mut Context<Tray>| {
        cx.observe(&model, |tray: &mut Tray, model, cx| tray.update(model.read(cx).tray_view())).detach();
        Tray {
            icon,
            menu,
            shown: Vec::new(),
            nodes: Vec::new(),
            actions: HashMap::new(),
            #[cfg(target_os = "macos")]
            header: None,
            #[cfg(target_os = "macos")]
            rows: mac::Rows::default(),
            #[cfg(target_os = "macos")]
            width: 0.0,
            running: None,
            bar: None,
            clicks,
        }
    });
    tray.update(cx, |tray, cx| tray.update(model.read(cx).tray_view()));

    #[cfg(windows)]
    {
        use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
        let (tx, mut rx) = mpsc::unbounded_channel();
        let icon_id = tray.read(cx).icon.id().clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if matches!(event, TrayIconEvent::Click { id, button: MouseButton::Left, button_state: MouseButtonState::Up, .. } if id == icon_id) {
                let _ = tx.send(());
            }
        }));
        let model = model.downgrade();
        cx.spawn(async move |cx| {
            while rx.recv().await.is_some() {
                let Some(model) = model.upgrade() else { break };
                cx.update(|cx| crate::show_window(model, cx));
            }
        }).detach();
    }

    let (weak_tray, weak_model) = (tray.downgrade(), model.downgrade());
    cx.spawn(async move |cx| {
        while let Some(id) = rx.recv().await {
            let (Some(tray), Some(model)) = (weak_tray.upgrade(), weak_model.upgrade()) else { return };
            cx.update(|cx| {
                let action = tray.update(cx, |tray, _| {
                    // A native check item flips itself before its event arrives; the model decides.
                    restore_checks(&tray.shown, &tray.nodes);
                    tray.actions.get(&id).cloned()
                });
                if let Some(action) = action {
                    perform(action, model, cx);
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
        Action::Mode(mode) => model.update(cx, |m, cx| m.set_mode(&mode, cx)),
        Action::Select { group, item } => model.update(cx, |m, cx| m.select_outbound(&group, &item, cx)),
        Action::UrlTest(group) => model.update(cx, |m, cx| m.url_test(&group, cx)),
        Action::Profile(id) => model.update(cx, |m, cx| m.pick_profile(id, cx)),
        Action::CloseConnections => model.update(cx, |m, cx| m.close_all_connections(cx)),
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
    fn tray_view(&self) -> View {
        let (status, health) = app_state::helper::status_line(&self.connection);
        let started = self.core_state() == Some(CoreState::Started);
        let version = self.core_version();
        let menu = spec::menu(&spec::Input {
            status,
            health,
            version: version.as_deref(),
            can_switch: self.connected() && !self.busy,
            system_proxy: self.system_proxy_on(),
            tun: self.tun_on(),
            runtime: &self.runtime,
            profiles: &self.list,
            selected: self.settings.selected,
            proxy_port: started.then(|| self.proxy_port()),
            group_selection: self.settings.tray_selection,
        });
        let mode = if cfg!(target_os = "macos") { self.settings.menu_bar_rate } else { MenuBarRate::Off };
        View { menu, running: self.running(), bar: spec::menu_bar_lines(mode, self.runtime.traffic.as_ref()) }
    }
}

impl Tray {
    /// Brings the menu and the icon to `view`. A change of rows, or a row needing more width than
    /// the rows were laid out for, replaces the items in place: an open menu stays open and shows
    /// the new rows. Otherwise only what changed is updated.
    fn update(&mut self, mut view: View) {
        let rebuild = self.shown.is_empty() || !spec::same_shape(&self.shown, &view.menu);
        #[cfg(target_os = "macos")]
        let needed = mac::root_width(&view.menu);
        #[cfg(target_os = "macos")]
        let rebuild = rebuild || needed > self.width;
        if rebuild {
            self.clear();
            self.actions.clear();
            self.nodes = build(&view.menu, &mut self.actions, true);
            for node in &self.nodes {
                for item in node.items() {
                    self.menu.append(item).expect("tray menu");
                }
            }
            #[cfg(target_os = "macos")]
            {
                let clicks = self.clicks.clone();
                let send = move |id: MenuId| {
                    let _ = clicks.send(id);
                };
                let open = send.clone();
                self.width = needed;
                self.header = mac::add_header(&self.menu, &view.menu, needed, move || open(header_id()));
                self.rows = mac::Rows::add(mac::root(&self.menu), &view.menu, &self.nodes, needed, send);
            }
        } else {
            patch(&self.shown, &view.menu, &self.nodes, &mut self.actions, true);
        }
        #[cfg(target_os = "macos")]
        {
            mac::set_marks(mac::root(&self.menu), &view.menu, (!rebuild).then_some(self.shown.as_slice()));
            if let (Some(card), Some(Entry::Header(header))) = (&self.header, view.menu.first()) {
                card.update(header);
            }
            self.rows.update(&view.menu);
        }
        #[cfg(windows)]
        win::set_icons(tray_icon::menu::ContextMenu::hpopupmenu(&self.menu), &view.menu, &self.nodes, (!rebuild).then_some(self.shown.as_slice()));
        self.shown = std::mem::take(&mut view.menu);
        self.update_icon(view);
    }

    /// Empties the menu, the header card included.
    fn clear(&mut self) {
        // The card is not muda's; muda addresses its items by their position among its own.
        #[cfg(target_os = "macos")]
        if let Some(card) = self.header.take() {
            card.remove(mac::root(&self.menu));
        }
        while self.menu.remove_at(0).is_some() {}
    }

    fn update_icon(&mut self, view: View) {
        if self.running != Some(view.running) || self.bar != view.bar {
            match &view.bar {
                None => set_icon(&self.icon, view.running),
                #[cfg(target_os = "macos")]
                Some(lines) => mac::set_bar(&self.icon, lines),
                #[cfg(not(target_os = "macos"))]
                Some(_) => {}
            }
            self.running = Some(view.running);
            self.bar = view.bar;
        }
    }
}

/// The SVG of a row's icon: the app's own where it has one, Lucide otherwise.
fn icon_svg(icon: spec::Icon) -> Cow<'static, [u8]> {
    use spec::Icon as I;
    let path = match icon {
        I::Selector => AnyIcon::Send.path(),
        I::Automatic => AnyIcon::Gauge.path(),
        I::UrlTest => AnyIcon::Zap.path(),
        I::SystemProxy => AnyIcon::EthernetPort.path(),
        I::Tun => AnyIcon::Cable.path(),
        I::Mode => AnyIcon::Route.path(),
        I::ProxyCommand => AnyIcon::Terminal.path(),
        I::CloseConnections => AnyIcon::Unplug.path(),
        I::Profiles => AppIcon::Profiles.path(),
        I::Logs => AppIcon::Logs.path(),
        I::About => AppIcon::About.path(),
        I::MainWindow => AnyIcon::AppWindowMac.path(),
        I::Quit => AnyIcon::Power.path(),
    };
    svg(&path)
}

/// An icon from the app's assets.
fn svg(path: &str) -> Cow<'static, [u8]> {
    AppAssets.load(path).ok().flatten().unwrap_or_else(|| panic!("{path} is not among the app's assets"))
}

/// Builds one menu level; `width` is the root menu's on macOS, `None` for a submenu.
/// The native items of one menu level, `root` or a submenu.
fn build(entries: &[Entry], actions: &mut HashMap<MenuId, Action>, root: bool) -> Vec<Node> {
    let nodes: Vec<Node> = entries
        .iter()
        .enumerate()
        .map(|(row, entry)| match entry {
            Entry::Separator => Node::Separator(PredefinedMenuItem::separator()),
            Entry::Header(header) => {
                actions.insert(header_id(), header.action.clone());
                if cfg!(target_os = "macos") {
                    Node::Header(Vec::new())
                } else {
                    let status = MenuItem::with_id(header_id(), plain(entry), true, None);
                    let figures = header.stats.as_ref().map(|stats| MenuItem::new(stats_line(stats), false, None));
                    Node::Header(std::iter::once(status).chain(figures).collect())
                }
            }
            Entry::Item(item) | Entry::Switch(item) => {
                let text = plain(entry);
                // On macOS a check is the row's image and a switch a view on a plain item: a
                // checked item would add the check column to its whole menu, out of line with the
                // icons.
                let check = if cfg!(target_os = "macos") { None } else { item.checked };
                let (node, id) = match check {
                    Some(checked) => {
                        let native = CheckMenuItem::new(text, item.enabled, checked, None);
                        let id = native.id().clone();
                        (Node::Check(native), id)
                    }
                    None => {
                        let native = MenuItem::new(text, item.enabled, None);
                        let id = native.id().clone();
                        (Node::Item(native), id)
                    }
                };
                if let Some(action) = &item.action {
                    actions.insert(id, action.clone());
                }
                node
            }
            Entry::Choice(choice) => {
                if cfg!(target_os = "macos") {
                    for (option, (_, action)) in choice.options.iter().enumerate() {
                        actions.insert(choice_id(row, option), action.clone());
                    }
                    Node::Item(MenuItem::new(plain(entry), true, None))
                } else {
                    let native = Submenu::new(plain(entry), true);
                    let children = choice
                        .options
                        .iter()
                        .enumerate()
                        .map(|(option, (label, action))| {
                            let check = CheckMenuItem::new(escape(label), true, choice.selected == Some(option), None);
                            actions.insert(check.id().clone(), action.clone());
                            native.append(&check).expect("tray submenu");
                            Node::Check(check)
                        })
                        .collect();
                    Node::Submenu(native, children)
                }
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
    set_titles(entries, &nodes, root, None);
    nodes
}

/// Brings items of the same shape from `old` to `new`.
fn patch(old: &[Entry], new: &[Entry], nodes: &[Node], actions: &mut HashMap<MenuId, Action>, root: bool) {
    let mut retitle = false;
    for ((old, new), node) in old.iter().zip(new).zip(nodes) {
        match (old, new, node) {
            (Entry::Header(o), Entry::Header(n), Node::Header(rows)) => {
                if let Some(status) = rows.first().filter(|_| o.status != n.status || o.version != n.version) {
                    status.set_text(plain(&Entry::Header(n.clone())));
                }
                if let (Some(figures), Some(stats)) = (rows.get(1), &n.stats)
                    && o.stats != n.stats
                {
                    figures.set_text(stats_line(stats));
                }
                actions.insert(header_id(), n.action.clone());
            }
            (Entry::Item(o) | Entry::Switch(o), Entry::Item(n) | Entry::Switch(n), Node::Item(_) | Node::Check(_)) => {
                retitle |= o.label != n.label || o.delay != n.delay || o.badge != n.badge || o.enabled != n.enabled;
                let id = match node {
                    Node::Item(native) => {
                        if o.enabled != n.enabled {
                            native.set_enabled(n.enabled);
                        }
                        native.id()
                    }
                    Node::Check(native) => {
                        if o.enabled != n.enabled {
                            native.set_enabled(n.enabled);
                        }
                        if o.checked != n.checked {
                            native.set_checked(n.checked == Some(true));
                        }
                        native.id()
                    }
                    _ => unreachable!(),
                };
                if o.action != n.action {
                    match &n.action {
                        Some(action) => actions.insert(id.clone(), action.clone()),
                        None => actions.remove(id),
                    };
                }
            }
            (Entry::Choice(o), Entry::Choice(n), Node::Submenu(_, children)) if o.selected != n.selected => {
                retitle = true;
                for (option, child) in children.iter().enumerate() {
                    if let Node::Check(native) = child {
                        native.set_checked(n.selected == Some(option));
                    }
                }
            }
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
        set_titles(new, nodes, root, Some(old));
    }
}

/// Sets every row's text in one menu level, `root` or a submenu; off macOS only the texts that
/// differ from `shown`, as each change redraws an open menu.
fn set_titles(entries: &[Entry], nodes: &[Node], root: bool, shown: Option<&[Entry]>) {
    #[cfg(target_os = "macos")]
    {
        let _ = shown;
        mac::set_titles(entries, nodes, root);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = root;
    #[cfg(not(target_os = "macos"))]
    for (index, (entry, node)) in entries.iter().zip(nodes).enumerate() {
        if shown.and_then(|shown| shown.get(index)).is_some_and(|old| plain(old) == plain(entry)) {
            continue;
        }
        match node {
            Node::Item(native) => native.set_text(plain(entry)),
            Node::Check(native) => native.set_text(plain(entry)),
            Node::Submenu(native, _) => native.set_text(plain(entry)),
            Node::Separator(_) | Node::Header(_) => {}
        }
    }
}

fn restore_checks(entries: &[Entry], nodes: &[Node]) {
    for (entry, node) in entries.iter().zip(nodes) {
        match (entry, node) {
            (Entry::Item(item) | Entry::Switch(item), Node::Check(native)) => native.set_checked(item.checked == Some(true)),
            (Entry::Choice(choice), Node::Submenu(_, children)) => {
                for (option, child) in children.iter().enumerate() {
                    if let Node::Check(native) = child {
                        native.set_checked(choice.selected == Some(option));
                    }
                }
            }
            (Entry::Submenu(submenu), Node::Submenu(_, children)) => restore_checks(&submenu.entries, children),
            _ => {}
        }
    }
}

/// `&` doubled: a single one marks a mnemonic.
fn escape(text: &str) -> String {
    text.replace('&', "&&")
}

/// `↑ 1.00 KB/s  ↓ 3.00 MB/s  连接 6  内存 40.0 MB`.
fn stats_line(stats: &[(spec::Stat, String)]) -> String {
    stats
        .iter()
        .map(|(stat, value)| (stat, steady(value)))
        .map(|(stat, value)| match stat {
            spec::Stat::Upload => format!("↑ {value}"),
            spec::Stat::Download => format!("↓ {value}"),
            _ => format!("{} {value}", stat.label()),
        })
        .collect::<Vec<_>>()
        .join("  ")
}

/// `value` followed by a figure space for each digit short of four and, for a value with a unit
/// that has no decimal point, a punctuation space: digits of the same width keep the row, and an
/// open menu, from changing width as the figures change.
fn steady(value: &str) -> String {
    let (number, unit) = value.split_once(' ').map_or((value, None), |(number, unit)| (number, Some(unit)));
    let digits = number.chars().filter(char::is_ascii_digit).count();
    let mut text = value.to_owned();
    text.extend(std::iter::repeat_n('\u{2007}', 4usize.saturating_sub(digits)));
    if unit.is_some() && !number.contains('.') {
        text.push('\u{2008}');
    }
    text
}

/// A row's text and what trails it: the header's version, a delay, a count, the current choice.
fn parts(entry: &Entry) -> Option<(&str, Option<String>)> {
    Some(match entry {
        Entry::Header(header) => (&header.status, header.version.clone()),
        Entry::Item(item) => (&item.label, item.delay.map(spec::delay_text).or_else(|| item.badge.clone())),
        Entry::Switch(item) => (&item.label, None),
        Entry::Choice(choice) => (&choice.label, choice.selected.map(|i| choice.options[i].0.clone())),
        Entry::Submenu(submenu) => (&submenu.label, submenu.value.clone()),
        Entry::Separator => return None,
    })
}

/// A row's plain text. macOS shows the label alone and sets the trailing text in an attributed
/// title; Windows puts it after a tab, which its menus draw right-aligned.
fn plain(entry: &Entry) -> String {
    // Off macOS the version follows the status: in the tab column it would widen every row's.
    if let Entry::Header(spec::Header { status, version: Some(version), .. }) = entry
        && cfg!(not(target_os = "macos"))
    {
        return format!("{}  {}", escape(status), escape(version));
    }
    let Some((label, trailing)) = parts(entry) else { return String::new() };
    match trailing {
        Some(trailing) if cfg!(not(target_os = "macos")) => format!("{}\t{}", escape(label), escape(&trailing)),
        _ => escape(label),
    }
}

/// The logo, at 35% opacity unless the core runs. On macOS a template image (black + alpha,
/// recolored by the system) of the menu bar logo; elsewhere the app icon in color.
fn icon(running: bool) -> Icon {
    Icon::from_rgba(icon_rgba(running), ICON_SIZE, ICON_SIZE).expect("tray icon image")
}

/// macOS uses a 36 px template with 5 px insets; Windows uses the full 32 px app icon.
const ICON_SIZE: u32 = if cfg!(windows) { 32 } else { 36 };
const ICON_INSET: u32 = if cfg!(windows) { 0 } else { 5 };
const ICON_TEMPLATE: bool = cfg!(not(windows));
#[cfg(not(windows))]
const ICON_SVG: &[u8] = crate::assets::MENU_BAR_LOGO;
#[cfg(windows)]
const ICON_SVG: &[u8] = crate::assets::LOGO_SVG;

fn set_icon(tray: &TrayIcon, running: bool) {
    #[cfg(target_os = "macos")]
    let _ = tray.set_icon_templated(Some(icon(running)));
    #[cfg(not(target_os = "macos"))]
    let _ = tray.set_icon(Some(icon(running)));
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
fn icon_rgba(running: bool) -> Vec<u8> {
    let opacity = if running { 1.0 } else { 0.35 };
    render_logo(ICON_SIZE, ICON_INSET)
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            let a = (c.alpha() as f32 * opacity).round() as u8;
            if ICON_TEMPLATE { [0, 0, 0, a] } else { [c.red(), c.green(), c.blue(), a] }
        })
        .collect()
}

#[cfg(windows)]
mod win {
    //! Row icons drawn at the system DPI; muda draws its menu icons at 16 px whatever the scale.

    use std::cell::RefCell;
    use std::collections::HashMap;

    use app_state::tray::{Entry, Icon};
    use tray_icon::menu::ContextMenu;
    use windows_sys::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, HBITMAP};
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{HMENU, MENUITEMINFOW, MIIM_BITMAP, SetMenuItemInfoW};

    use super::Node;

    /// Grey, legible on light and dark menus.
    const GREY: u8 = 0x80;

    thread_local! {
        /// One bitmap per icon for the life of the app; menus do not own their bitmaps.
        static BITMAPS: RefCell<HashMap<Icon, HBITMAP>> = RefCell::new(HashMap::new());
    }

    /// A 16 px icon scaled to the system DPI, as a premultiplied 32-bit top-down DIB.
    fn bitmap(icon: Icon) -> HBITMAP {
        BITMAPS.with(|bitmaps| {
            *bitmaps.borrow_mut().entry(icon).or_insert_with(|| {
                let size = (16 * unsafe { GetDpiForSystem() } / 96).max(16);
                let pixmap = super::render_svg(&super::icon_svg(icon), size, size / 16);
                let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..unsafe { std::mem::zeroed() }
                };
                let mut bits = std::ptr::null_mut();
                let hbitmap = unsafe { CreateDIBSection(std::ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
                if !hbitmap.is_null() && !bits.is_null() {
                    let out = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize) };
                    for (pixel, source) in out.as_chunks_mut::<4>().0.iter_mut().zip(pixmap.pixels()) {
                        let a = source.alpha();
                        let c = (GREY as u16 * a as u16 / 255) as u8;
                        *pixel = [c, c, c, a];
                    }
                }
                hbitmap
            })
        })
    }

    fn set(menu: HMENU, position: u32, icon: Icon) {
        let info = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_BITMAP, hbmpItem: bitmap(icon), ..unsafe { std::mem::zeroed() } };
        unsafe { SetMenuItemInfoW(menu, position, 1, &info) };
    }

    fn icon(entry: &Entry) -> Option<Icon> {
        match entry {
            Entry::Item(item) => item.icon,
            Entry::Submenu(submenu) => submenu.icon,
            Entry::Choice(choice) => choice.icon,
            _ => None,
        }
    }

    /// Sets the icon of each row in one menu level and its submenus where it differs from
    /// `shown`, as each change redraws an open menu; check rows, the switches among them, keep
    /// the check mark alone.
    pub fn set_icons(menu: isize, entries: &[Entry], nodes: &[Node], shown: Option<&[Entry]>) {
        let menu = menu as HMENU;
        let mut position = 0u32;
        for (index, (entry, node)) in entries.iter().zip(nodes).enumerate() {
            let old = shown.and_then(|shown| shown.get(index));
            let checked = matches!(node, Node::Check(_));
            if let Some(new) = icon(entry).filter(|new| !checked && old.and_then(icon) != Some(*new)) {
                set(menu, position, new);
            }
            if let (Entry::Submenu(submenu), Node::Submenu(native, children)) = (entry, node) {
                let old = match old {
                    Some(Entry::Submenu(old)) => Some(old.entries.as_slice()),
                    _ => None,
                };
                set_icons(native.hpopupmenu(), &submenu.entries, children, old);
            }
            position += node.items().len() as u32;
        }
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
    use app_state::tray::{Choice, Entry, Header, Icon, Item, Stat, Submenu, Tone, WIDEST_RATE, delay_text, tone};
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
    use crate::view::widgets::AnyIcon;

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

    fn delay_color(tone: Tone) -> Retained<NSColor> {
        match tone {
            Tone::Good => NSColor::systemGreenColor(),
            Tone::Medium => NSColor::systemOrangeColor(),
            Tone::Bad => NSColor::systemRedColor(),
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
                Trailing::Delay(delay) => delay_text(*delay),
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
                    Node::Check(native) => native.set_text(text),
                    Node::Submenu(native, _) => native.set_text(text),
                    Node::Separator(_) | Node::Header(_) => {}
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
                    Node::Check(native) => native.set_text(text),
                    Node::Submenu(native, _) => native.set_text(text),
                    Node::Separator(_) | Node::Header(_) => {}
                }
                continue;
            };
            let trailing_text = trailing.text();
            let text = format!("{label}\t{trailing_text}");
            let title = NSMutableAttributedString::from_nsstring(&NSString::from_str(&text));
            let all = NSRange::new(0, utf16(&text));
            let trailing_range = NSRange::new(utf16(label) + 1, utf16(&trailing_text));
            let color = match (&trailing, enabled) {
                (Trailing::Delay(delay), true) => delay_color(tone(*delay)),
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
                Node::Check(native) => native.set_attributed_title(Some(&title)),
                Node::Submenu(native, _) => native.set_attributed_title(Some(&title)),
                Node::Separator(_) | Node::Header(_) => {}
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
            Stat::Connections => AnyIcon::Network.path(),
            Stat::Memory => AnyIcon::Cpu.path(),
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
        /// The 36 px template with 5 px insets, at 2x.
        static LOGO: Retained<NSImage> = {
            let mut pixmap = super::render_logo(44, 6);
            for pixel in pixmap.pixels_mut() {
                *pixel = resvg::tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, pixel.alpha()).expect("black");
            }
            let png = pixmap.encode_png().expect("tray icon png");
            let logo = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png)).expect("tray icon image");
            logo.setSize(NSSize::new(ICON_POINTS, ICON_POINTS));
            logo
        };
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

    /// Shows `lines` beside the logo, as one template image so the system colors it for the menu
    /// bar and the highlighted item: two lines are the upload and download rates, each after its
    /// arrow, the arrows in one column and the rates right-aligned; one line is the total rate.
    pub fn set_bar(tray: &TrayIcon, lines: &[String]) {
        let Some(item) = tray.ns_status_item() else { return };
        let mtm = mtm();
        let Some(button) = item.button(mtm) else { return };

        let logo = LOGO.with(Clone::clone);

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
        let rgba = icon_rgba(true);
        assert_eq!(rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[..3] == [0, 0, 0]));
        let max = |pred: &dyn Fn(u32, u32) -> bool| {
            (0..ICON_SIZE).flat_map(|y| (0..ICON_SIZE).map(move |x| (x, y))).filter(|&(x, y)| pred(x, y)).map(|(x, y)| alpha(&rgba, x, y)).max().unwrap()
        };
        assert_eq!(max(&|x, y| x < ICON_INSET || y < ICON_INSET || x >= ICON_SIZE - ICON_INSET || y >= ICON_SIZE - ICON_INSET), 0);
        assert_eq!(max(&|_, _| true), 255);
    }

    #[test]
    fn stopped_icon_is_the_same_shape_at_35_percent() {
        let (on, off) = (icon_rgba(true), icon_rgba(false));
        for (a, b) in on.as_chunks::<4>().0.iter().zip(off.as_chunks::<4>().0) {
            assert_eq!(b[3], (a[3] as f32 * 0.35).round() as u8);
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

    #[test]
    fn plain_text_doubles_ampersands_and_puts_the_trailing_text_after_a_tab_off_macos() {
        let header = |version: Option<&str>| {
            Entry::Header(spec::Header { status: "A&B".into(), health: app_state::helper::Health::Idle, version: version.map(Into::into), stats: None, action: Action::ShowWindow })
        };
        assert_eq!(plain(&header(None)), "A&&B");
        let expected = if cfg!(target_os = "macos") { "A&&B" } else { "A&&B  v1.13.0" };
        assert_eq!(plain(&header(Some("v1.13.0"))), expected);
    }

    #[test]
    fn figures_read_as_one_line_off_macos() {
        use spec::Stat;
        let stats = [(Stat::Upload, "1.00 KB/s".to_owned()), (Stat::Download, "3.00 MB/s".to_owned()), (Stat::Connections, "6".to_owned()), (Stat::Memory, "40.0 MB".to_owned())];
        let (f, p) = ('\u{2007}', '\u{2008}');
        assert_eq!(stats_line(&stats), format!("↑ 1.00 KB/s{f}  ↓ 3.00 MB/s{f}  连接 6{f}{f}{f}  内存 40.0 MB{f}"));
        assert_eq!(steady("512 B/s"), format!("512 B/s{f}{p}"));
    }
}


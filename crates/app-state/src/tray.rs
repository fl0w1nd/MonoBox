//! The tray menu as data: each row's text, state and marks, and what clicking it does. The app
//! mirrors it into the native menu, rebuilding that only when [`same_shape`] says the rows
//! changed, and updating texts and marks in place otherwise. Also the text beside the macOS menu
//! bar icon and the terminal proxy command.

use crate::core::{SessionId, Snapshot, Traffic};
use crate::format;
use crate::helper::Health;
use crate::profiles::{MenuBarRate, Profile, ProfileId};

/// What the menu is made from.
pub struct Input<'a> {
    /// The status, as the sidebar says it.
    pub status: &'a str,
    pub health: Health,
    /// The installed core's version.
    pub version: Option<&'a str>,
    /// helperd is connected: the switches can change.
    pub can_switch: bool,
    pub system_proxy: bool,
    /// The system proxy's problems in a few words ([`crate::events::Problems::note`]).
    pub system_proxy_note: Option<&'static str>,
    pub tun: bool,
    /// The tun switch's problems in a few words.
    pub tun_note: Option<&'static str>,
    /// Modes and groups of the running core; empty while none runs.
    pub runtime: &'a Snapshot,
    /// The running core's latest traffic sample, of the session `runtime` is from.
    pub traffic: Option<&'a Traffic>,
    pub profiles: &'a [Profile],
    /// No core is up or on its way: picking a profile selects it without replacing a core.
    pub can_switch_profile: bool,
    pub selected_profile_id: ProfileId,
    /// The profile the running core runs, while a process is up (also while a replacement is
    /// checked); the menu's runtime data is its.
    pub running_profile_id: Option<ProfileId>,
    /// The running core's local proxy port; `None` while no core runs.
    pub proxy_port: Option<u16>,
    /// Group rows show their selected node.
    pub group_selection: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Separator,
    Header(Header),
    Item(Item),
    /// An on-off row; `checked` is always `Some`.
    Switch(Item),
    /// One of several options, all in the row.
    Choice(Choice),
    Submenu(Submenu),
}

/// The status, the core's version and the running core's figures; clicking opens the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub status: String,
    pub health: Health,
    pub version: Option<String>,
    /// `None` while no core runs.
    pub stats: Option<Vec<(Stat, String)>>,
    pub action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stat {
    /// Bytes per second.
    Upload,
    Download,
    Connections,
    Memory,
}

impl Stat {
    pub fn label(self) -> &'static str {
        match self {
            Stat::Upload => "上传",
            Stat::Download => "下载",
            Stat::Connections => "连接",
            Stat::Memory => "内存",
        }
    }
}

/// A symbol before a row's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    /// A group the user picks in.
    Selector,
    /// A group that picks on its own.
    Automatic,
    UrlTest,
    SystemProxy,
    Tun,
    Mode,
    ProxyCommand,
    CloseConnections,
    Profiles,
    Logs,
    About,
    MainWindow,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub icon: Option<Icon>,
    /// A delay, right-aligned after the label.
    pub delay: Option<u32>,
    /// A count or state at the trailing edge.
    pub badge: Option<String>,
    pub enabled: bool,
    /// `Some` for a row with a check mark.
    pub checked: Option<bool>,
    /// `None`: not clickable.
    pub action: Option<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub icon: Option<Icon>,
    /// Each option and what picking it does.
    pub options: Vec<(String, Action)>,
    pub selected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submenu {
    pub label: String,
    pub icon: Option<Icon>,
    /// The current choice inside, at the trailing edge.
    pub value: Option<String>,
    pub enabled: bool,
    pub entries: Vec<Entry>,
}

/// A page of the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Logs,
    About,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SystemProxy(bool),
    Tun(bool),
    /// Commands to the core session the menu was made from.
    Mode { session: Option<SessionId>, mode: String },
    Select { session: Option<SessionId>, group: String, item: String },
    UrlTest { session: Option<SessionId>, group: String },
    Profile(ProfileId),
    CloseConnections { session: Option<SessionId> },
    /// Copies [`proxy_command`] for this port.
    CopyProxyCommand(u16),
    ShowWindow,
    ShowPage(Page),
    Quit,
}

impl Item {
    fn new(label: impl Into<String>, enabled: bool, action: Option<Action>) -> Self {
        Self { label: label.into(), icon: None, delay: None, badge: None, enabled, checked: None, action }
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Entry::Item(item)
    }
}

fn button(label: impl Into<String>, enabled: bool, action: Action) -> Item {
    Item::new(label, enabled, Some(action))
}

/// `42 ms`.
pub fn delay_text(delay: u32) -> String {
    format!("{delay} ms")
}

/// From top to bottom: the header (opens the window); the outbound groups; the switches, modes,
/// proxy command and closing connections; profiles, logs and about; the main window and quitting.
/// Figures, groups, modes and the connection count appear while the running core reports them.
pub fn menu(input: &Input) -> Vec<Entry> {
    let runtime = input.runtime;
    let session = runtime.session;
    let mut entries = vec![Entry::Header(Header {
        status: input.status.to_owned(),
        health: input.health,
        version: input.version.filter(|v| !v.is_empty()).map(|v| if v.starts_with('v') { v.to_owned() } else { format!("v{v}") }),
        stats: input.traffic.map(stats),
        action: Action::ShowWindow,
    })];

    if !runtime.groups.is_empty() {
        entries.push(Entry::Separator);
        entries.extend(runtime.groups.iter().map(|group| {
            let testing = runtime.is_group_testing(&group.tag);
            let mut rows = vec![button(if testing { "测速中…" } else { "测速" }, !testing, Action::UrlTest { session, group: group.tag.clone() }).icon(Icon::UrlTest).into(), Entry::Separator];
            rows.extend(group.items.iter().map(|item| {
                // The selected member closes the menu and sends nothing.
                let action = (group.selectable && item.tag != group.selected).then(|| Action::Select { session, group: group.tag.clone(), item: item.tag.clone() });
                // A member that is a group itself shows what it picked.
                let label = match runtime.groups.iter().find(|g| g.tag == item.tag && !g.selected.is_empty()) {
                    Some(inner) => format!("{} ({})", item.tag, inner.selected),
                    None => item.tag.clone(),
                };
                Item { delay: item.delay, ..Item::new(label, group.selectable, action) }.checked(item.tag == group.selected).into()
            }));
            let icon = if group.selectable { Icon::Selector } else { Icon::Automatic };
            let value = (input.group_selection && !group.selected.is_empty()).then(|| group.selected.clone());
            Entry::Submenu(Submenu { label: group.tag.clone(), icon: Some(icon), value, enabled: true, entries: rows })
        }));
    }

    entries.push(Entry::Separator);
    let proxy_label = match input.system_proxy_note {
        Some(note) => format!("系统代理 · {note}"),
        None => "系统代理".into(),
    };
    entries.push(Entry::Switch(button(proxy_label, input.can_switch, Action::SystemProxy(!input.system_proxy)).checked(input.system_proxy).icon(Icon::SystemProxy)));
    let tun_label = match input.tun_note {
        Some(note) => format!("虚拟网卡 · {note}"),
        None => "虚拟网卡".into(),
    };
    entries.push(Entry::Switch(button(tun_label, input.can_switch, Action::Tun(!input.tun)).checked(input.tun).icon(Icon::Tun)));
    if let Some(modes) = &runtime.modes {
        entries.push(Entry::Choice(Choice {
            label: "出站模式".into(),
            icon: Some(Icon::Mode),
            options: modes.list.iter().map(|mode| (mode.clone(), Action::Mode { session, mode: mode.clone() })).collect(),
            selected: modes.list.iter().position(|mode| *mode == modes.current),
        }));
    }
    entries.push(button("复制终端代理命令", input.proxy_port.is_some(), Action::CopyProxyCommand(input.proxy_port.unwrap_or(0))).icon(Icon::ProxyCommand).into());
    entries.push(
        Item { badge: input.traffic.map(|t| format!("{} 活跃", t.connections)), ..button("断开所有连接", input.traffic.is_some(), Action::CloseConnections { session }) }
            .icon(Icon::CloseConnections)
            .into(),
    );

    entries.push(Entry::Separator);
    // Named after the profile the runtime data above belongs to; nothing when it is not listed.
    let shown = input.running_profile_id.unwrap_or(input.selected_profile_id);
    let current = input.profiles.iter().find(|p| p.id == shown);
    entries.push(Entry::Submenu(Submenu {
        label: "配置".into(),
        icon: Some(Icon::Profiles),
        value: current.map(|p| p.name.clone()).filter(|name| !name.is_empty()),
        enabled: !input.profiles.is_empty() && input.can_switch_profile,
        entries: input
            .profiles
            .iter()
            .map(|p| button(&p.name, input.can_switch_profile, Action::Profile(p.id)).checked(p.id == input.selected_profile_id).into())
            .collect(),
    }));
    entries.push(button("日志", true, Action::ShowPage(Page::Logs)).icon(Icon::Logs).into());
    entries.push(button("关于", true, Action::ShowPage(Page::About)).icon(Icon::About).into());

    entries.push(Entry::Separator);
    entries.push(button("主窗口", true, Action::ShowWindow).icon(Icon::MainWindow).into());
    entries.push(button("退出", true, Action::Quit).icon(Icon::Quit).into());
    entries
}

/// The rates, connections and memory.
fn stats(traffic: &Traffic) -> Vec<(Stat, String)> {
    vec![
        (Stat::Upload, format::rate(traffic.up)),
        (Stat::Download, format::rate(traffic.down)),
        (Stat::Connections, traffic.connections.to_string()),
        (Stat::Memory, format::bytes(traffic.memory)),
    ]
}

/// The same rows of the same kinds, submenus included: the native menu can be updated in place.
/// Texts, marks, states and actions may differ; whether a row has a trailing count or value may
/// not.
pub fn same_shape(a: &[Entry], b: &[Entry]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (Entry::Separator, Entry::Separator) => true,
            (Entry::Header(x), Entry::Header(y)) => x.stats.is_some() == y.stats.is_some() && x.version.is_some() == y.version.is_some(),
            (Entry::Item(x), Entry::Item(y)) => x.checked.is_some() == y.checked.is_some() && x.badge.is_some() == y.badge.is_some(),
            (Entry::Switch(_), Entry::Switch(_)) => true,
            (Entry::Choice(x), Entry::Choice(y)) => x.options == y.options,
            (Entry::Submenu(x), Entry::Submenu(y)) => x.value.is_some() == y.value.is_some() && same_shape(&x.entries, &y.entries),
            _ => false,
        })
}

/// The tray icon: the logo bright while the core runs, dimmed otherwise, and marked while
/// something needs the user: the core failed, helperd is unreachable or another build, or a
/// switch has a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconState {
    pub running: bool,
    pub attention: bool,
}

impl IconState {
    pub fn new(health: Health, running: bool, switch_problem: bool) -> Self {
        Self { running, attention: health == Health::Failed || switch_problem }
    }
}

/// The lines beside the menu bar icon; `None`: the icon alone (also while no core runs).
pub fn menu_bar_lines(mode: MenuBarRate, traffic: Option<&Traffic>) -> Option<Vec<String>> {
    let traffic = traffic?;
    match mode {
        MenuBarRate::Off => None,
        MenuBarRate::Split => Some(vec![format::rate(traffic.up), format::rate(traffic.down)]),
        MenuBarRate::Total => Some(vec![format::rate(traffic.up + traffic.down)]),
    }
}

/// At least as wide as any text [`format::rate`] gives, to keep the menu bar item from changing
/// width.
pub const WIDEST_RATE: &str = "8888 MB/s";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// sh, bash, zsh.
    Posix,
    PowerShell,
}

impl Shell {
    /// zsh on macOS, PowerShell on Windows.
    pub const CURRENT: Self = if cfg!(windows) { Self::PowerShell } else { Self::Posix };
}

/// Sets the proxy variables to the local mixed inbound on `port`.
pub fn proxy_command(shell: Shell, port: u16) -> String {
    let http = format!("http://127.0.0.1:{port}");
    let socks = format!("socks5://127.0.0.1:{port}");
    match shell {
        Shell::Posix => format!("export https_proxy={http} http_proxy={http} all_proxy={socks}"),
        Shell::PowerShell => format!("$env:HTTPS_PROXY=\"{http}\"; $env:HTTP_PROXY=\"{http}\"; $env:ALL_PROXY=\"{socks}\""),
    }
}

/// A rectangle on the screen, in one unit throughout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The top left corner of a pop-up menu `width` × `height` opened by a click at `pointer`: right
/// of the pointer where the menu fits in `area`, otherwise left of it; below it where it fits,
/// otherwise above it. Fitting on neither side, it opens on the side with more room and is moved
/// inside `area`, its top left corner kept inside when the menu is larger.
pub fn popup_origin(pointer: (f32, f32), width: f32, height: f32, area: Rect) -> (f32, f32) {
    let place = |at: f32, length: f32, start: f32, extent: f32| {
        let end = start + extent;
        let after = at + length <= end || (at - length < start && end - at >= at - start);
        let origin = if after { at } else { at - length };
        origin.min(end - length).max(start)
    };
    (place(pointer.0, width, area.x, area.width), place(pointer.1, height, area.y, area.height))
}

/// The side of the menu a submenu opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// A pop-up menu with room for one submenu beside it, in one window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cascade {
    pub window: Rect,
    /// The menu's top left corner inside the window.
    pub menu: (f32, f32),
    pub side: Side,
}

/// The window of a menu `menu` (width, height) opened by a click at `pointer`, with room for a
/// submenu up to `submenu` (width, height) and `margin` on every side. The menu sits where
/// [`popup_origin`] puts it; a submenu opens on its right where it fits in `area`, otherwise on its
/// left, otherwise on the side with more room. The window's content, the menu and the tallest
/// submenu, grows away from the pointer and stays inside `area`; heights are cut to `area`'s.
pub fn cascade(pointer: (f32, f32), menu: (f32, f32), submenu: (f32, f32), margin: f32, area: Rect) -> Cascade {
    let (menu_width, menu_height) = (menu.0, menu.1.min(area.height));
    let submenu_width = submenu.0;
    let content_height = menu_height.max(submenu.1.min(area.height));
    let (x, y) = popup_origin(pointer, menu_width, menu_height, area);
    let right = area.x + area.width;
    let side = if x + menu_width + submenu_width <= right {
        Side::Right
    } else if x - submenu_width >= area.x {
        Side::Left
    } else if right - (x + menu_width) >= x - area.x {
        Side::Right
    } else {
        Side::Left
    };
    let left = if side == Side::Right { x } else { x - submenu_width };
    // Opened above the pointer: the content ends where the menu does.
    let top = if y + menu_height <= pointer.1 { y + menu_height - content_height } else { y };
    let top = top.min(area.y + area.height - content_height).max(area.y);
    Cascade {
        window: Rect { x: left - margin, y: top - margin, width: menu_width + submenu_width + 2. * margin, height: content_height + 2. * margin },
        menu: (x - left + margin, y - top + margin),
        side,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::core::{Group, Item as Member, Modes};
    use crate::profiles::{DEFAULT_ID, Source};

    fn profile(n: u128, name: &str) -> Profile {
        let id = ProfileId::test(n);
        Profile { id, name: name.into(), builtin: id == DEFAULT_ID, source: Source::Local, file_metadata: None }
    }

    fn group(tag: &str, selectable: bool, selected: &str, items: &[(&str, Option<u32>)]) -> Group {
        Group {
            tag: tag.into(),
            kind: if selectable { "selector" } else { "urltest" }.into(),
            selectable,
            selected: selected.into(),
            items: items.iter().map(|&(tag, delay)| Member { tag: tag.into(), kind: "shadowsocks".into(), delay }).collect(),
        }
    }

    const TRAFFIC: Traffic = Traffic { up: 1024, down: 3 * 1024 * 1024, up_total: 2048, down_total: 5 * 1024 * 1024, connections: 6, memory: 40 * 1024 * 1024 };

    fn running() -> Snapshot {
        Snapshot {
            sampled: true,
            groups: vec![
                group("节点选择", true, "香港", &[("香港", Some(120)), ("日本", Some(900)), ("美国", None)]),
                group("自动", false, "日本", &[("香港", Some(120)), ("日本", Some(1600))]),
            ],
            modes: Some(Modes { list: vec!["Rule".into(), "Global".into()], current: "Rule".into() }),
            testing: BTreeMap::from([("自动".to_owned(), 1)]),
            ..Default::default()
        }
    }

    fn input<'a>(runtime: &'a Snapshot, profiles: &'a [Profile]) -> Input<'a> {
        Input {
            status: "运行中",
            health: Health::Running,
            version: Some("1.13.0"),
            can_switch: true,
            system_proxy: true,
            system_proxy_note: None,
            tun: false,
            tun_note: None,
            runtime,
            traffic: runtime.sampled.then_some(&TRAFFIC),
            profiles,
            can_switch_profile: true,
            selected_profile_id: DEFAULT_ID,
            running_profile_id: None,
            proxy_port: runtime.sampled.then_some(7890),
            group_selection: true,
        }
    }

    fn labels(entries: &[Entry]) -> Vec<&str> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Separator => "—",
                Entry::Header(_) => "[header]",
                Entry::Item(i) | Entry::Switch(i) => i.label.as_str(),
                Entry::Choice(c) => c.label.as_str(),
                Entry::Submenu(s) => s.label.as_str(),
            })
            .collect()
    }

    fn header(entries: &[Entry]) -> &Header {
        let Entry::Header(header) = &entries[0] else { panic!("no header") };
        header
    }

    fn submenu<'a>(entries: &'a [Entry], label: &str) -> &'a Submenu {
        entries.iter().find_map(|e| match e { Entry::Submenu(s) if s.label == label => Some(s), _ => None }).unwrap()
    }

    fn item<'a>(entries: &'a [Entry], label: &str) -> &'a Item {
        entries.iter().find_map(|e| match e { Entry::Item(i) | Entry::Switch(i) if i.label == label => Some(i), _ => None }).unwrap()
    }

    fn switch<'a>(entries: &'a [Entry], label: &str) -> &'a Item {
        entries.iter().find_map(|e| match e { Entry::Switch(i) if i.label == label => Some(i), _ => None }).unwrap()
    }

    #[test]
    fn a_running_core_shows_its_figures_groups_and_modes() {
        let runtime = running();
        let profiles = [profile(0, "默认配置"), profile(1, "订阅")];
        let menu = menu(&input(&runtime, &profiles));
        assert_eq!(
            labels(&menu),
            [
                "[header]", "—", "节点选择", "自动", "—", "系统代理", "虚拟网卡", "出站模式", "复制终端代理命令", "断开所有连接", "—", "配置", "日志",
                "关于", "—", "主窗口", "退出",
            ]
        );
        assert_eq!(
            header(&menu),
            &Header {
                status: "运行中".into(),
                health: Health::Running,
                version: Some("v1.13.0".into()),
                stats: Some(vec![
                    (Stat::Upload, "1.00 KB/s".into()),
                    (Stat::Download, "3.00 MB/s".into()),
                    (Stat::Connections, "6".into()),
                    (Stat::Memory, "40.0 MB".into()),
                ]),
                action: Action::ShowWindow,
            }
        );
        let Some(Entry::Choice(modes)) = menu.iter().find(|e| matches!(e, Entry::Choice(_))) else { panic!("no modes") };
        assert_eq!(
            modes,
            &Choice {
                label: "出站模式".into(),
                icon: Some(Icon::Mode),
                options: vec![("Rule".into(), Action::Mode { session: None, mode: "Rule".into() }), ("Global".into(), Action::Mode { session: None, mode: "Global".into() })],
                selected: Some(0),
            }
        );
        let proxy = switch(&menu, "系统代理");
        assert_eq!((proxy.checked, &proxy.action), (Some(true), &Some(Action::SystemProxy(false))));
        let noted = super::menu(&Input { system_proxy_note: Some("被修改"), ..input(&runtime, &profiles) });
        assert_eq!(switch(&noted, "系统代理 · 被修改").action, Some(Action::SystemProxy(false)));
        assert!(same_shape(&menu, &noted));
        let tun = switch(&menu, "虚拟网卡");
        assert_eq!((tun.checked, &tun.action), (Some(false), &Some(Action::Tun(true))));
        let noted = super::menu(&Input { tun_note: Some("出错"), ..input(&runtime, &profiles) });
        assert_eq!(switch(&noted, "虚拟网卡 · 出错").action, Some(Action::Tun(true)));
        assert!(same_shape(&menu, &noted));
        assert_eq!(item(&menu, "复制终端代理命令").action, Some(Action::CopyProxyCommand(7890)));
        let close = item(&menu, "断开所有连接");
        assert_eq!((close.enabled, close.badge.as_deref()), (true, Some("6 活跃")));
        assert_eq!(submenu(&menu, "节点选择").value.as_deref(), Some("香港"));
        assert_eq!(item(&menu, "日志").action, Some(Action::ShowPage(Page::Logs)));
        assert_eq!(item(&menu, "关于").action, Some(Action::ShowPage(Page::About)));
        assert_eq!(item(&menu, "主窗口").action, Some(Action::ShowWindow));
        let rows = ["系统代理", "虚拟网卡", "复制终端代理命令", "断开所有连接", "日志", "关于", "主窗口", "退出"];
        assert_eq!(
            rows.map(|l| item(&menu, l).icon.unwrap()),
            [Icon::SystemProxy, Icon::Tun, Icon::ProxyCommand, Icon::CloseConnections, Icon::Logs, Icon::About, Icon::MainWindow, Icon::Quit]
        );

        let profiles_menu = submenu(&menu, "配置");
        assert_eq!((profiles_menu.icon, profiles_menu.value.as_deref()), (Some(Icon::Profiles), Some("默认配置")));
        assert_eq!(item(&profiles_menu.entries, "订阅").action, Some(Action::Profile(ProfileId::test(1))));
        assert_eq!(item(&profiles_menu.entries, "默认配置").checked, Some(true));
    }

    #[test]
    fn the_profiles_value_names_the_profile_the_running_core_runs() {
        let runtime = running();
        let profiles = [profile(0, "默认配置"), profile(1, "订阅")];
        // 默认配置 runs while 订阅, selected, is checked: the runtime data is 默认配置's.
        let checking = menu(&Input { status: "启动中…", selected_profile_id: ProfileId::test(1), running_profile_id: Some(DEFAULT_ID), ..input(&runtime, &profiles) });
        let profiles_menu = submenu(&checking, "配置");
        assert_eq!(profiles_menu.value.as_deref(), Some("默认配置"));
        assert_eq!(item(&profiles_menu.entries, "订阅").checked, Some(true));
        // Without a process, the selected one.
        let idle = Snapshot::default();
        let stopped = menu(&Input { selected_profile_id: ProfileId::test(1), ..input(&idle, &profiles) });
        assert_eq!(submenu(&stopped, "配置").value.as_deref(), Some("订阅"));
        // A running profile that is not listed is not named.
        let unlisted = menu(&Input { running_profile_id: Some(ProfileId::test(9)), ..input(&runtime, &profiles) });
        assert_eq!(submenu(&unlisted, "配置").value, None);
    }

    #[test]
    fn profiles_can_be_picked_only_while_no_core_is_up_or_on_its_way() {
        let runtime = running();
        let profiles = [profile(0, "默认配置"), profile(1, "订阅")];
        // Running, starting or checking a config.
        let running = menu(&Input { can_switch_profile: false, running_profile_id: Some(DEFAULT_ID), ..input(&runtime, &profiles) });
        let profiles_menu = submenu(&running, "配置");
        assert!(!profiles_menu.enabled);
        assert_eq!(profiles_menu.value.as_deref(), Some("默认配置"), "still named");
        assert!(profiles_menu.entries.iter().all(|entry| matches!(entry, Entry::Item(item) if !item.enabled)));
        // Stopped or failed.
        let idle = Snapshot::default();
        let stopped = menu(&Input { status: "未运行", ..input(&idle, &profiles) });
        let profiles_menu = submenu(&stopped, "配置");
        assert!(profiles_menu.enabled);
        assert!(item(&profiles_menu.entries, "订阅").enabled);
        // Nothing to pick.
        assert!(!submenu(&menu(&input(&idle, &[])), "配置").enabled);
    }

    #[test]
    fn a_selector_picks_and_an_automatic_group_only_shows() {
        let runtime = running();
        let menu = menu(&input(&runtime, &[]));

        let manual = submenu(&menu, "节点选择");
        assert_eq!(manual.icon, Some(Icon::Selector));
        assert_eq!(labels(&manual.entries), ["测速", "—", "香港", "日本", "美国"]);
        assert_eq!(item(&manual.entries, "测速").icon, Some(Icon::UrlTest));
        let picked = item(&manual.entries, "香港");
        assert_eq!((picked.checked, picked.enabled, picked.delay, picked.icon, &picked.action), (Some(true), true, Some(120), None, &None));
        assert_eq!(item(&manual.entries, "日本").action, Some(Action::Select { session: None, group: "节点选择".into(), item: "日本".into() }));
        assert_eq!(item(&manual.entries, "美国").delay, None);

        let auto = submenu(&menu, "自动");
        assert_eq!((auto.icon, auto.value.as_deref()), (Some(Icon::Automatic), Some("日本")));
        assert!(!item(&auto.entries, "测速中…").enabled);
        let chosen = item(&auto.entries, "日本");
        assert_eq!((chosen.checked, chosen.enabled, &chosen.action), (Some(true), false, &None));
    }

    #[test]
    fn testing_every_group_holds_each_groups_own_test() {
        let mut runtime = running();
        runtime.testing = BTreeMap::from([(crate::core::groups::ALL_GROUPS_TEST.to_owned(), 1)]);
        let menu = menu(&input(&runtime, &[]));
        for label in ["节点选择", "自动"] {
            let entries = &submenu(&menu, label).entries;
            assert_eq!(labels(entries)[0], "测速中…", "{label}");
            assert!(!item(entries, "测速中…").enabled, "{label}");
        }
        runtime.testing.clear();
        let idle = super::menu(&input(&runtime, &[]));
        assert!(item(&submenu(&idle, "节点选择").entries, "测速").enabled);
    }

    #[test]
    fn without_a_core_only_the_fixed_rows_remain() {
        let runtime = Snapshot::default();
        let profiles = [profile(0, "默认配置")];
        let mut input = input(&runtime, &profiles);
        (input.status, input.health, input.can_switch) = ("未运行", Health::Idle, false);
        let menu = menu(&input);
        assert_eq!(labels(&menu), ["[header]", "—", "系统代理", "虚拟网卡", "复制终端代理命令", "断开所有连接", "—", "配置", "日志", "关于", "—", "主窗口", "退出"]);
        assert_eq!(header(&menu).stats, None);
        assert!(!item(&menu, "系统代理").enabled);
        let close = item(&menu, "断开所有连接");
        assert_eq!((close.enabled, &close.badge), (false, &None));
        assert!(!item(&menu, "复制终端代理命令").enabled);
    }

    #[test]
    fn a_group_inside_a_group_shows_its_pick_and_rows_can_hide_theirs() {
        let mut runtime = running();
        runtime.groups[0].items.push(Member { tag: "自动".into(), kind: "urltest".into(), delay: Some(130) });
        let mut input = input(&runtime, &[]);
        let menu = menu(&input);
        let nested = item(&submenu(&menu, "节点选择").entries, "自动 (日本)");
        assert_eq!(nested.action, Some(Action::Select { session: None, group: "节点选择".into(), item: "自动".into() }));

        input.group_selection = false;
        let menu = super::menu(&input);
        assert_eq!([submenu(&menu, "节点选择").value.clone(), submenu(&menu, "自动").value.clone()], [None, None]);
    }

    #[test]
    fn a_profile_without_modes_has_no_mode_row() {
        let mut runtime = running();
        runtime.modes = None;
        let menu = menu(&input(&runtime, &[]));
        assert!(!menu.iter().any(|e| matches!(e, Entry::Choice(_))));
    }

    #[test]
    fn delays_read_in_milliseconds() {
        assert_eq!(delay_text(42), "42 ms");
    }

    #[test]
    fn a_version_reads_with_one_v() {
        let runtime = Snapshot::default();
        let mut input = input(&runtime, &[]);
        input.version = Some("v1.12.0");
        assert_eq!(header(&menu(&input)).version.as_deref(), Some("v1.12.0"));
        input.version = Some("");
        assert_eq!(header(&menu(&input)).version, None);
    }

    #[test]
    fn shape_ignores_values_but_not_rows() {
        let runtime = running();
        let profiles = [profile(0, "默认配置")];
        let before = menu(&input(&runtime, &profiles));

        let mut changed = running();
        let slower = Traffic { down: 1, ..TRAFFIC };
        changed.groups[0].selected = "日本".into();
        changed.groups[0].items[2].delay = Some(50);
        changed.testing.clear();
        assert!(same_shape(&before, &menu(&Input { traffic: Some(&slower), ..input(&changed, &profiles) })));

        let busier = Traffic { connections: 40, ..TRAFFIC };
        assert!(same_shape(&before, &menu(&Input { traffic: Some(&busier), ..input(&runtime, &profiles) })));

        let mut fewer = running();
        fewer.groups[1].items.pop();
        assert!(!same_shape(&before, &menu(&input(&fewer, &profiles))));
        let stopped = Snapshot::default();
        assert!(!same_shape(&before, &menu(&input(&stopped, &profiles))));

        let hidden = menu(&Input { group_selection: false, ..input(&runtime, &profiles) });
        assert!(!same_shape(&before, &hidden));
    }

    #[test]
    fn menu_bar_lines_follow_the_setting_while_a_core_runs() {
        let traffic = Traffic { up: 1024, down: 2048, ..Default::default() };
        assert_eq!(menu_bar_lines(MenuBarRate::Split, Some(&traffic)), Some(vec!["1.00 KB/s".into(), "2.00 KB/s".into()]));
        assert_eq!(menu_bar_lines(MenuBarRate::Total, Some(&traffic)), Some(vec!["3.00 KB/s".into()]));
        assert_eq!(menu_bar_lines(MenuBarRate::Off, Some(&traffic)), None);
        assert_eq!(menu_bar_lines(MenuBarRate::Split, None), None);
    }

    #[test]
    fn menu_bar_rates_stay_within_the_widest_text() {
        const MB: u64 = 1024 * 1024;
        let rates = [500, 1023 * 1024, MB + MB / 4, 99 * MB, 1023 * MB, 1024 * MB];
        assert!(rates.map(format::rate).iter().all(|r| r.chars().count() <= WIDEST_RATE.len()));
    }

    #[test]
    fn proxy_commands_point_every_variable_at_the_mixed_inbound() {
        assert_eq!(
            proxy_command(Shell::Posix, 7890),
            "export https_proxy=http://127.0.0.1:7890 http_proxy=http://127.0.0.1:7890 all_proxy=socks5://127.0.0.1:7890"
        );
        assert_eq!(
            proxy_command(Shell::PowerShell, 7890),
            "$env:HTTPS_PROXY=\"http://127.0.0.1:7890\"; $env:HTTP_PROXY=\"http://127.0.0.1:7890\"; $env:ALL_PROXY=\"socks5://127.0.0.1:7890\""
        );
    }

    #[test]
    fn a_popup_opens_beside_the_pointer_where_it_fits_and_stays_on_the_screen() {
        let area = Rect { x: 0., y: 0., width: 1920., height: 1032. };
        // Taskbar at the bottom, icon near the right: left of and above the pointer.
        assert_eq!(popup_origin((1800., 1050.), 300., 400., area), (1500., 632.));
        // Room on both sides: right of and below the pointer.
        assert_eq!(popup_origin((100., 100.), 300., 400., area), (100., 100.));
        // Fits neither below nor above: inside the area, at its bottom.
        assert_eq!(popup_origin((100., 300.), 300., 900., area), (100., 132.));
        // Taller than the area: its top at the area's top.
        assert_eq!(popup_origin((100., 1000.), 300., 1200., area), (100., 0.));
        // A second monitor left of the first, taskbar on top.
        let left = Rect { x: -1280., y: 40., width: 1280., height: 984. };
        assert_eq!(popup_origin((-20., 20.), 300., 400., left), (-320., 40.));
    }

    #[test]
    fn a_cascade_keeps_the_menu_at_the_pointer_and_the_submenu_on_the_side_with_room() {
        let area = Rect { x: 0., y: 0., width: 1920., height: 1032. };
        // Taskbar at the bottom, icon at the right: the menu above and left of the pointer, the
        // submenu on its left, the content growing upward from the menu's bottom.
        let c = cascade((1800., 1050.), (300., 400.), (250., 600.), 10., area);
        assert_eq!(c.side, Side::Left);
        assert_eq!(c.window, Rect { x: 1240., y: 422., width: 570., height: 620. });
        assert_eq!(c.menu, (260., 210.));
        // Room on the right and below: the content grows downward from the menu's top.
        let c = cascade((100., 100.), (300., 400.), (250., 600.), 10., area);
        assert_eq!(c.side, Side::Right);
        assert_eq!(c.window, Rect { x: 90., y: 90., width: 570., height: 620. });
        assert_eq!(c.menu, (10., 10.));
        // A submenu taller than the room under the menu: the content moves up, the menu stays.
        let c = cascade((100., 700.), (300., 200.), (250., 600.), 10., area);
        assert_eq!((c.window.y, c.menu.1), (422., 278.));
        // Heights are cut to the area.
        let c = cascade((100., 100.), (300., 1200.), (250., 1500.), 10., area);
        assert_eq!((c.window.y, c.window.height, c.menu.1), (-10., 1052., 10.));
        // No room for the submenu on either side: the side with more room.
        let narrow = Rect { x: 0., y: 0., width: 500., height: 1032. };
        assert_eq!(cascade((50., 100.), (300., 400.), (250., 600.), 10., narrow).side, Side::Right);
        assert_eq!(cascade((450., 100.), (300., 400.), (250., 600.), 10., narrow).side, Side::Left);
    }

    #[test]
    fn the_icon_is_marked_for_a_failure_or_a_switch_problem() {
        assert_eq!(IconState::new(Health::Running, true, false), IconState { running: true, attention: false });
        assert_eq!(IconState::new(Health::Idle, false, false), IconState { running: false, attention: false });
        assert_eq!(IconState::new(Health::Failed, false, false), IconState { running: false, attention: true });
        assert_eq!(IconState::new(Health::Running, true, true), IconState { running: true, attention: true });
    }
}

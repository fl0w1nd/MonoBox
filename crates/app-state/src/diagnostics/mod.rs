use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream, UdpSocket};
use std::time::Duration;

use helper_api::proto::CoreState;
use netdev::Interface;
use netdev::prelude::InterfaceType;
use tokio::runtime::Handle;

use crate::core::{Ends, Grade, Live};
use crate::helper::{Connection, status_line};
use crate::{Error, format};

mod connectivity;
mod dns;
mod echo;
pub mod export;
mod host;
mod nameserver;
mod ping;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
mod platform;
mod sections;

pub use connectivity::{Check, Checks, Outcome};
pub use dns::{LOOKUP_DOMAIN, LOOKUP_SERVERS, Lookup, queried_domain};
pub use ping::{PING_COUNT, PING_TARGET, Ping};
pub use sections::{Details, Section};

type Failure = Box<dyn std::error::Error + Send + Sync>;

const NONE: &str = "—";
const PUBLIC: [IpAddr; 2] = [IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111))];
const LOOPBACK_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tun {
    pub addresses: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreStatus {
    pub state: CoreState,
    pub text: &'static str,
}

impl CoreStatus {
    pub fn known(connection: &Connection) -> Option<Self> {
        let Connection::Connected { status } = connection else { return None };
        Some(Self { state: status.state(), text: status_line(connection).0 })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonoBox {
    pub core: Option<CoreStatus>,
    pub core_version: Option<String>,
    pub system_proxy: bool,
    pub proxy_port: Option<u16>,
    pub occupied_proxy_port: Option<u16>,
    pub tun: Option<Tun>,
}

impl MonoBox {
    fn owns(&self, address: IpAddr) -> bool {
        self.tun.as_ref().is_some_and(|tun| tun.addresses.contains(&address))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nic {
    pub name: String,
    pub virtual_: bool,
    pub addresses: Vec<IpAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkInfo {
    Wifi { band: Option<&'static str>, channel: u32, rssi: i32 },
    Speed(u64),
}

impl LinkInfo {
    fn text(&self) -> String {
        match self {
            Self::Wifi { band, channel, rssi } => band
                .map(str::to_owned)
                .into_iter()
                .chain([format!("信道 {channel}"), format!("{rssi} dBm")])
                .collect::<Vec<_>>()
                .join(" · "),
            Self::Speed(bits) => {
                let (value, unit) = format::bitrate(*bits);
                format!("{value} {unit}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uplink {
    pub index: u32,
    pub name: String,
    pub label: String,
    pub link: Option<LinkInfo>,
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
    pub gateway: IpAddr,
    pub dns: Vec<IpAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyServer {
    pub host: String,
    pub port: u16,
    pub reachable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SystemProxy {
    #[default]
    Off,
    Servers(Vec<ProxyServer>),
    Pac(String),
    AutoDetect,
    Unreadable(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct System {
    pub proxy: SystemProxy,
    pub nics: Vec<Nic>,
    pub exit: Option<IpAddr>,
    pub dns: Vec<IpAddr>,
    pub uplink: Option<Uplink>,
}

impl System {
    pub fn read(monobox: &MonoBox) -> Self {
        let interfaces = netdev::get_interfaces();
        let nics: Vec<Nic> = interfaces.iter().map(nic).collect();
        let exit = PUBLIC.into_iter().find_map(local_address);
        let candidates = interfaces.iter().filter(|i| i.is_up() && has_gateway(i) && !virtual_interface(i) && !i.ip_addrs().into_iter().any(|ip| monobox.owns(ip)));
        let uplink = platform::primary(candidates.collect());
        let exit_interface = exit.and_then(|ip| interfaces.iter().find(|i| i.ip_addrs().contains(&ip)));
        let dns = platform::dns(exit_interface, uplink);
        Self {
            proxy: platform::system_proxy(),
            nics,
            exit,
            dns: dns.system,
            uplink: uplink.and_then(|interface| {
                let gateway = interface.gateway.as_ref()?;
                Some(Uplink {
                    index: interface.index,
                    name: interface.name.clone(),
                    label: platform::label(interface),
                    link: platform::link(interface),
                    ipv4: interface.ipv4_addrs().into_iter().find(|ip| !ip.is_link_local()),
                    ipv6: interface.global_ipv6_addrs().into_iter().next(),
                    gateway: gateway.ipv4.first().map(|ip| IpAddr::V4(*ip)).or_else(|| gateway.ipv6.first().map(|ip| IpAddr::V6(*ip)))?,
                    dns: dns.uplink,
                })
            }),
        }
    }

    fn holder(&self, addresses: &[IpAddr]) -> Option<&Nic> {
        self.nics.iter().find(|nic| nic.addresses.iter().any(|ip| addresses.contains(ip)))
    }

    fn same_network(&self, other: &Self) -> bool {
        let settled = |system: &Self| {
            let mut system = system.clone();
            if let Some(LinkInfo::Wifi { rssi, .. }) = system.uplink.as_mut().and_then(|uplink| uplink.link.as_mut()) {
                *rssi = 0;
            }
            system
        };
        settled(self) == settled(other)
    }
}

impl Uplink {
    fn address(&self, ipv4: bool) -> std::io::Result<IpAddr> {
        let address = if ipv4 { self.ipv4.map(IpAddr::V4) } else { self.ipv6.map(IpAddr::V6) };
        address.ok_or_else(|| std::io::ErrorKind::AddrNotAvailable.into())
    }
}

fn local_address(target: IpAddr) -> Option<IpAddr> {
    let any = if target.is_ipv4() { IpAddr::V4(Ipv4Addr::UNSPECIFIED) } else { IpAddr::V6(Ipv6Addr::UNSPECIFIED) };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect((target, 443)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

struct Dns {
    system: Vec<IpAddr>,
    uplink: Vec<IpAddr>,
}

fn nic(interface: &Interface) -> Nic {
    Nic {
        name: platform::name(interface),
        virtual_: virtual_interface(interface),
        addresses: interface.ip_addrs(),
    }
}

fn has_gateway(interface: &Interface) -> bool {
    interface.gateway.as_ref().is_some_and(|gateway| !gateway.ipv4.is_empty() || !gateway.ipv6.is_empty())
}

fn virtual_interface(interface: &Interface) -> bool {
    use InterfaceType as T;
    interface.is_tun() || interface.is_loopback() || matches!(interface.if_type, T::Loopback | T::Ppp | T::Slip | T::ProprietaryVirtual | T::Tunnel | T::Bridge | T::PeerToPeerWireless)
}

fn listening(host: &str, port: u16) -> bool {
    let address = match host {
        "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        _ => match host.parse::<IpAddr>() {
            Ok(ip) if ip.is_loopback() => ip,
            _ => return true,
        },
    };
    TcpStream::connect_timeout(&(address, port).into(), LOOPBACK_TIMEOUT).is_ok()
}

fn servers(entries: impl IntoIterator<Item = (String, u16)>) -> Vec<ProxyServer> {
    let mut servers: Vec<ProxyServer> = Vec::new();
    for (host, port) in entries {
        if !servers.iter().any(|s| s.host == host && s.port == port) {
            let reachable = listening(&host, port);
            servers.push(ProxyServer { host, port, reachable });
        }
    }
    servers
}

#[cfg(any(windows, test))]
fn parse_wininet_servers(text: &str) -> Vec<(String, u16)> {
    text.split([';', ' '])
        .filter_map(|entry| {
            let (scheme, address) = entry.split_once('=').unwrap_or(("http", entry));
            let address = address.split_once("://").map_or(address, |(_, rest)| rest).trim_end_matches('/');
            let (host, port) = address.rsplit_once(':').and_then(|(host, port)| Some((host, port.parse().ok()?))).unwrap_or((address, if scheme == "socks" { 1080 } else { 80 }));
            (!host.is_empty()).then(|| (host.trim_matches(['[', ']']).to_owned(), port))
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub grade: Option<Grade>,
    reason: Option<&'static str>,
}

impl Row {
    pub fn new(label: impl Into<String>, value: impl Into<String>, grade: Option<Grade>) -> Self {
        Self { label: label.into(), value: value.into(), grade, reason: None }
    }

    pub fn text(&self) -> String {
        match self.reason {
            Some(reason) => format!("{} · {reason}", self.value),
            None => self.value.clone(),
        }
    }
}

fn joined(addresses: &[IpAddr]) -> String {
    if addresses.is_empty() { NONE.to_owned() } else { addresses.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", ") }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub at: i64,
    pub monobox: MonoBox,
    pub system: System,
}

impl Reading {
    pub fn status(&self) -> Vec<Row> {
        let mut rows = vec![self.proxy_row(), self.exit_row(), self.dns_row()];
        rows.sort_by_key(|row| match row.grade {
            Some(Grade::Bad) => 0,
            Some(Grade::Fair) => 1,
            Some(Grade::Good) | None => 2,
        });
        rows
    }

    fn proxy_row(&self) -> Row {
        let own_port = self.monobox.proxy_port;
        let wanted = self.monobox.system_proxy && own_port.is_some();
        let mut row = match &self.system.proxy {
            SystemProxy::Off => Row::new("系统代理", "未设置", None),
            SystemProxy::AutoDetect => Row::new("系统代理", "自动检测", None),
            SystemProxy::Pac(url) => Row::new("系统代理", url, Some(Grade::Fair)),
            SystemProxy::Unreadable(error) => return Row::new("系统代理", error, Some(Grade::Bad)),
            SystemProxy::Servers(servers) => {
                let value = servers.iter().map(|s| if s.host.contains(':') { format!("[{}]:{}", s.host, s.port) } else { format!("{}:{}", s.host, s.port) }).collect::<Vec<_>>().join(", ");
                let own = own_port.is_some_and(|port| servers.iter().all(|s| s.host == "127.0.0.1" && s.port == port));
                let mut row = Row::new("系统代理", value, Some(if own { Grade::Good } else { Grade::Fair }));
                if servers.iter().any(|s| !s.reachable) {
                    row.grade = Some(Grade::Bad);
                    row.reason = Some(if servers.iter().any(|s| s.reachable) { "部分地址不可达" } else { "不可达" });
                    return row;
                }
                row
            }
        };
        if wanted && row.grade != Some(Grade::Good) {
            row.grade = Some(Grade::Bad);
            row.reason = Some("与核心设置不符");
        }
        row
    }

    fn exit_row(&self) -> Row {
        let nic = self.system.exit.and_then(|ip| self.system.holder(&[ip]));
        let (value, grade) = match (self.system.exit, nic) {
            (None, _) => ("无".to_owned(), Grade::Bad),
            (Some(ip), None) => (ip.to_string(), Grade::Fair),
            (Some(_), Some(nic)) => {
                let expected = match &self.monobox.tun {
                    Some(tun) => nic.addresses.iter().any(|ip| tun.addresses.contains(ip)),
                    None => !nic.virtual_,
                };
                (nic.name.clone(), if expected { Grade::Good } else { Grade::Fair })
            }
        };
        Row::new("公网出口", value, Some(grade))
    }

    fn dns_row(&self) -> Row {
        let servers = &self.system.dns;
        if servers.is_empty() {
            return Row::new("DNS", "无", Some(Grade::Bad));
        }
        let expected = self.monobox.tun.as_ref().is_none_or(|tun| tun.dns.is_empty() || servers.iter().any(|ip| tun.dns.contains(ip)));
        Row::new("DNS", joined(servers), Some(if expected { Grade::Good } else { Grade::Fair }))
    }

    pub fn network(&self) -> Vec<Row> {
        let Some(uplink) = &self.system.uplink else {
            return ["网卡", "IPv4", "IPv6", "网关", "DNS"].map(|label| Row::new(label, NONE, None)).to_vec();
        };
        let or_none = |text: Option<String>| text.unwrap_or_else(|| NONE.to_owned());
        vec![
            Row::new(&*uplink.label, or_none(uplink.link.as_ref().map(LinkInfo::text)), None),
            Row::new("IPv4", or_none(uplink.ipv4.map(|ip| ip.to_string())), None),
            Row::new("IPv6", or_none(uplink.ipv6.map(|ip| ip.to_string())), None),
            Row::new("网关", uplink.gateway.to_string(), None),
            Row::new("DNS", joined(&uplink.dns), None),
        ]
    }

    pub fn monobox(&self) -> Vec<Row> {
        let m = &self.monobox;
        let port = match (m.occupied_proxy_port, m.proxy_port) {
            (Some(port), _) => Row::new("代理端口", format!("{port} 被占用"), Some(Grade::Bad)),
            (None, Some(port)) => Row::new("代理端口", port.to_string(), None),
            (None, None) => Row::new("代理端口", NONE, None),
        };
        let nic = m.tun.as_ref().and_then(|tun| self.system.holder(&tun.addresses));
        let tun = match (&m.tun, nic) {
            (_, Some(nic)) => Row::new("虚拟网卡", &*nic.name, None),
            (Some(_), None) => Row::new("虚拟网卡", "无", Some(Grade::Bad)),
            (None, None) => Row::new("虚拟网卡", NONE, None),
        };
        let core = match m.core {
            Some(CoreStatus { state, text }) => Row::new("核心", text, (state == CoreState::Failed).then_some(Grade::Bad)),
            None => Row::new("核心", NONE, None),
        };
        vec![core, port, tun]
    }
}

#[derive(Clone, Copy)]
pub struct Source {
    pub system: fn(&MonoBox) -> System,
    pub details: fn() -> Details,
}

impl Source {
    pub const DEVICE: Self = Self { system: System::read, details: Details::read_device };
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnosis {
    pub reading: Option<Reading>,
    pub checks: Checks,
    pub checking: bool,
}

impl Ends for Diagnosis {
    fn end(&mut self, _: Option<Error>) {
        self.checking = false;
        self.checks.current = None;
    }
}

impl Diagnosis {
    pub fn read(runtime: &Handle, previous: Self, monobox: MonoBox, source: Source) -> Live<Self> {
        Live::spawn(runtime, previous, |state| async move {
            let reading = read(monobox, source).await?;
            state.send_modify(|s| {
                let same = s.reading.as_ref().is_some_and(|old| old.monobox == reading.monobox && old.system.same_network(&reading.system));
                if !same {
                    s.checks = Checks::default();
                }
                s.reading = Some(reading);
            });
            Ok(())
        })
    }

    pub fn check(runtime: &Handle, previous: Self, monobox: MonoBox, source: Source) -> Live<Self> {
        let checks = Checks { current: Some(Check::ALL[0]), ..Checks::default() };
        Live::spawn(runtime, Self { checks, checking: true, ..previous }, |state| async move {
            let reading = read(monobox, source).await?;
            state.send_modify(|s| s.reading = Some(reading.clone()));
            for check in Check::ALL {
                state.send_modify(|s| s.checks.current = Some(check));
                let outcome = check.run(&reading).await;
                state.send_modify(|s| s.checks.set(check, outcome));
            }
            Ok(())
        })
    }
}

async fn read(monobox: MonoBox, source: Source) -> Result<Reading, Error> {
    Ok(tokio::task::spawn_blocking(move || {
        let system = (source.system)(&monobox);
        Reading { at: format::now_ms(), monobox, system }
    })
    .await?)
}

impl Ends for Details {
    fn end(&mut self, _: Option<Error>) {}
}

impl Details {
    pub fn read(runtime: &Handle, previous: Self, source: Source) -> Live<Self> {
        Live::spawn(runtime, previous, |state| async move {
            let details = tokio::task::spawn_blocking(source.details).await?;
            state.send_replace(details);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn system() -> System {
        let nic = |name: &str, virtual_, address| Nic { name: name.into(), virtual_, addresses: vec![ip(address)] };
        System {
            proxy: SystemProxy::Off,
            nics: vec![nic("en0", false, "192.168.1.23"), nic("utun4", true, "172.19.0.1"), nic("utun6", true, "10.8.0.2")],
            exit: Some(ip("192.168.1.23")),
            dns: vec![ip("192.168.1.1")],
            uplink: Some(Uplink {
                index: 14,
                name: "en0".into(),
                label: "Wi-Fi (en0)".into(),
                link: Some(LinkInfo::Wifi { band: Some("5 GHz"), channel: 44, rssi: -51 }),
                ipv4: Some(Ipv4Addr::new(192, 168, 1, 23)),
                ipv6: None,
                gateway: ip("192.168.1.1"),
                dns: vec![ip("192.168.1.1")],
            }),
        }
    }

    fn running() -> MonoBox {
        MonoBox { core: Some(CoreStatus { state: CoreState::Running, text: "运行中" }), proxy_port: Some(7890), system_proxy: true, ..Default::default() }
    }

    fn tunneled() -> MonoBox {
        MonoBox { tun: Some(Tun { addresses: vec![ip("172.19.0.1")], dns: vec![ip("172.19.0.2")] }), ..running() }
    }

    fn servers_at(host: &str, port: u16, reachable: bool) -> SystemProxy {
        SystemProxy::Servers(vec![ProxyServer { host: host.into(), port, reachable }])
    }

    fn row(monobox: MonoBox, system: System, pick: fn(&Reading) -> Row) -> (String, Option<Grade>) {
        let row = pick(&Reading { at: 0, monobox, system });
        (row.value, row.grade)
    }

    #[test]
    fn the_system_proxy_is_judged_against_the_running_core() {
        let judge = |monobox: MonoBox, proxy| row(monobox, System { proxy, ..system() }, Reading::proxy_row);
        let stopped = MonoBox { proxy_port: None, ..running() };
        let without = MonoBox { system_proxy: false, ..running() };
        let address = |port: u16| format!("127.0.0.1:{port}");
        assert_eq!(judge(running(), servers_at("127.0.0.1", 7890, true)), (address(7890), Some(Grade::Good)));
        assert_eq!(judge(running(), servers_at("127.0.0.1", 7897, true)), (address(7897), Some(Grade::Bad)));
        assert_eq!(judge(running(), SystemProxy::Off), ("未设置".into(), Some(Grade::Bad)));
        assert_eq!(judge(running(), SystemProxy::Pac("http://wpad/proxy.pac".into())).1, Some(Grade::Bad));
        assert_eq!(judge(without.clone(), SystemProxy::Off), ("未设置".into(), None));
        assert_eq!(judge(without.clone(), servers_at("127.0.0.1", 7890, true)).1, Some(Grade::Good));
        assert_eq!(judge(without.clone(), servers_at("10.0.0.2", 8080, true)).1, Some(Grade::Fair));
        assert_eq!(judge(stopped.clone(), SystemProxy::Off).1, None);
        assert_eq!(judge(stopped, servers_at("127.0.0.1", 7890, false)).1, Some(Grade::Bad));
        let mixed = SystemProxy::Servers(vec![
            ProxyServer { host: "127.0.0.1".into(), port: 7890, reachable: true },
            ProxyServer { host: "10.0.0.2".into(), port: 1080, reachable: true },
        ]);
        assert_eq!(judge(without, mixed), ("127.0.0.1:7890, 10.0.0.2:1080".into(), Some(Grade::Fair)));
    }

    #[test]
    fn proxy_diagnostics_explain_the_warning_without_changing_the_copied_address() {
        for (port, reachable, expected) in [
            (7890, true, "127.0.0.1:7890"),
            (7897, true, "127.0.0.1:7897 · 与核心设置不符"),
            (7890, false, "127.0.0.1:7890 · 不可达"),
            (7897, false, "127.0.0.1:7897 · 不可达"),
        ] {
            let system = System { proxy: servers_at("127.0.0.1", port, reachable), ..system() };
            let reading = Reading { at: 0, monobox: running(), system };
            let row = reading.proxy_row();
            assert_eq!(row.value, format!("127.0.0.1:{port}"));
            assert_eq!(row.text(), expected);
            let diagnosis = Diagnosis { reading: Some(reading), ..Default::default() };
            assert!(export::report(&diagnosis, &Details::default(), "").contains(&format!("系统代理: {expected}\n")));
        }
    }

    #[test]
    fn traffic_is_expected_to_leave_through_the_tunnel_only_while_it_runs() {
        let judge = |monobox: MonoBox, exit: Option<&str>| row(monobox, System { exit: exit.map(ip), ..system() }, Reading::exit_row);
        assert_eq!(judge(tunneled(), Some("172.19.0.1")), ("utun4".into(), Some(Grade::Good)));
        assert_eq!(judge(tunneled(), Some("10.8.0.2")), ("utun6".into(), Some(Grade::Fair)));
        assert_eq!(judge(tunneled(), Some("192.168.1.23")), ("en0".into(), Some(Grade::Fair)));
        assert_eq!(judge(running(), Some("192.168.1.23")), ("en0".into(), Some(Grade::Good)));
        assert_eq!(judge(running(), Some("172.19.0.1")), ("utun4".into(), Some(Grade::Fair)));
        assert_eq!(judge(running(), None), ("无".into(), Some(Grade::Bad)));
    }

    #[test]
    fn the_system_dns_is_expected_to_be_the_tunnels_only_when_it_has_one() {
        let judge = |monobox: MonoBox, dns: &[&str]| row(monobox, System { dns: dns.iter().map(|s| ip(s)).collect(), ..system() }, Reading::dns_row);
        assert_eq!(judge(tunneled(), &["172.19.0.2", "fdfe::2"]), ("172.19.0.2, fdfe::2".into(), Some(Grade::Good)));
        assert_eq!(judge(tunneled(), &["192.168.1.1"]).1, Some(Grade::Fair));
        let without = MonoBox { tun: Some(Tun { dns: vec![], ..tunneled().tun.unwrap() }), ..running() };
        assert_eq!(judge(without, &["192.168.1.1"]).1, Some(Grade::Good));
        assert_eq!(judge(running(), &[]), ("无".into(), Some(Grade::Bad)));
    }

    #[test]
    fn abnormal_rows_come_first() {
        let labels = |reading: Reading| reading.status().into_iter().map(|row| row.label).collect::<Vec<_>>();
        let normal = System { proxy: servers_at("127.0.0.1", 7890, true), ..system() };
        assert_eq!(labels(Reading { at: 0, monobox: running(), system: normal.clone() }), ["系统代理", "公网出口", "DNS"]);
        assert_eq!(labels(Reading { at: 0, monobox: running(), system: System { exit: Some(ip("10.8.0.2")), dns: vec![], ..normal } }), ["DNS", "公网出口", "系统代理"]);
    }

    #[test]
    fn details_name_the_link_and_dash_what_is_absent() {
        let values = |rows: Vec<Row>| rows.into_iter().map(|row| format!("{}={}", row.label, row.value)).collect::<Vec<_>>();
        let reading = Reading { at: 0, monobox: tunneled(), system: system() };
        assert_eq!(values(reading.network()), ["Wi-Fi (en0)=5 GHz · 信道 44 · -51 dBm", "IPv4=192.168.1.23", "IPv6=—", "网关=192.168.1.1", "DNS=192.168.1.1"]);
        assert_eq!(values(reading.monobox()), ["核心=运行中", "代理端口=7890", "虚拟网卡=utun4"]);
        let offline = Reading { at: 0, monobox: MonoBox { core: Some(CoreStatus { state: CoreState::Failed, text: "端口不可用" }), occupied_proxy_port: Some(7890), ..Default::default() }, system: System::default() };
        assert_eq!(values(offline.network())[0], "网卡=—");
        assert_eq!(values(offline.monobox()), ["核心=端口不可用", "代理端口=7890 被占用", "虚拟网卡=—"]);
    }

    #[tokio::test]
    async fn only_a_core_known_to_be_down_counts_as_not_running() {
        let connected = |state: CoreState| Connection::Connected { status: Box::new(helper_api::proto::Status { state: state.into(), ..Default::default() }) };
        let bad = Some(Grade::Bad);
        for (connection, core, grade, outcome) in [
            (connected(CoreState::Stopped), "未运行", None, Outcome::CoreStopped),
            (connected(CoreState::Failed), "启动失败", bad, Outcome::CoreStopped),
            (connected(CoreState::CheckingConfig), "启动中…", None, Outcome::Unavailable),
            (connected(CoreState::Starting), "启动中…", None, Outcome::Unavailable),
            (connected(CoreState::Replacing), "启动中…", None, Outcome::Unavailable),
            (connected(CoreState::Stopping), "停止中…", None, Outcome::Unavailable),
            (Connection::Connecting, NONE, None, Outcome::Unavailable),
            (Connection::EndpointMissing, NONE, None, Outcome::Unavailable),
            (Connection::Mismatch, NONE, None, Outcome::Unavailable),
            (Connection::Unreachable("gone".into()), NONE, None, Outcome::Unavailable),
        ] {
            let monobox = MonoBox { core: CoreStatus::known(&connection), ..Default::default() };
            let reading = Reading { at: 0, monobox, system: system() };
            assert_eq!(reading.monobox()[0], Row::new("核心", core, grade), "{connection:?}");
            let checked = Check::Proxy.run(&reading).await;
            assert_eq!((checked, checked.text().as_str(), Check::Proxy.grade(checked)), (outcome, NONE, None), "{connection:?}");
        }
    }

    #[test]
    fn windows_proxy_servers_are_split_by_scheme() {
        let parsed = |text| parse_wininet_servers(text).into_iter().map(|(host, port)| format!("{host} {port}")).collect::<Vec<_>>();
        assert_eq!(parsed("127.0.0.1:7890"), ["127.0.0.1 7890"]);
        assert_eq!(parsed("http=127.0.0.1:7890;https=127.0.0.1:7891;socks=10.0.0.1"), ["127.0.0.1 7890", "127.0.0.1 7891", "10.0.0.1 1080"]);
        assert_eq!(parsed("http://proxy.corp:8080/"), ["proxy.corp 8080"]);
        assert_eq!(parsed("[::1]:7890"), ["::1 7890"]);
        assert!(parsed("").is_empty());
    }

    #[test]
    fn a_loopback_proxy_is_reachable_only_while_something_listens() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(listening("127.0.0.1", port) && listening("localhost", port));
        drop(listener);
        assert!(!listening("127.0.0.1", port));
        assert!(listening("proxy.corp", port));
    }

    async fn finished(live: &Live<Diagnosis>) -> Diagnosis {
        let mut changes = live.subscribe();
        changes.wait_for(|d| d.reading.as_ref().is_some_and(|r| r.at > 0) && !d.checking).await.unwrap().clone()
    }

    #[tokio::test]
    async fn results_last_until_the_network_changes() {
        const fn source(system: fn(&MonoBox) -> System) -> Source {
            Source { system, details: Details::default }
        }
        let runtime = Handle::current();
        let mut previous = Diagnosis { reading: Some(Reading { at: 0, monobox: running(), system: system() }), ..Default::default() };
        previous.checks.set(Check::Direct, Outcome::Timeout);
        let weaker = source(|_| {
            let mut system = system();
            system.uplink.as_mut().unwrap().link = Some(LinkInfo::Wifi { band: Some("5 GHz"), channel: 44, rssi: -70 });
            system
        });
        let read = |monobox, source| Diagnosis::read(&runtime, previous.clone(), monobox, source);
        assert_eq!(finished(&read(running(), weaker)).await.checks, previous.checks);
        let moved = source(|_| System { dns: vec![ip("8.8.8.8")], ..system() });
        assert_eq!(finished(&read(running(), moved)).await.checks, Checks::default());
        assert_eq!(finished(&read(tunneled(), source(|_| system()))).await.checks, Checks::default());
    }

    #[tokio::test]
    async fn a_check_without_network_or_core_ends_and_a_stopped_one_keeps_what_it_has() {
        let source = Source { system: |_| System::default(), details: Details::default };
        let live = Diagnosis::check(&Handle::current(), Diagnosis::default(), MonoBox::default(), source);
        assert!(live.get().checking && live.get().checks.current == Some(Check::Gateway));
        live.subscribe().wait_for(|d| d.checks.current == Some(Check::Dns)).await.unwrap();
        live.stop();
        let stopped = live.get().clone();
        assert!(!stopped.checking && stopped.checks.current.is_none());
        assert_eq!(stopped.checks.get(Check::Gateway), Some(Outcome::NoNetwork));
        assert_eq!(stopped.checks.get(Check::Proxy), None);
    }
}

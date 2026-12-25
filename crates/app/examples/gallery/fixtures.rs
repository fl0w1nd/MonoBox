use std::net::{IpAddr, Ipv4Addr};

use app_state::diagnostics::{Details, LinkInfo, MonoBox, Nic, ProxyServer, Section, Source, System, SystemProxy, Uplink};
use app_state::profiles::Settings;
use core_client::proto as core;
use helper_api::proto as helper;

use crate::backend::{CoreState, HelperState};
use crate::system::NOW;
use crate::{Profile, World};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const LAST_WEEK: i64 = NOW - 7 * DAY;
const API_PORT: u32 = 19090;
const NODES: [(&str, &str, i32); 12] = [
    ("香港 IEPL 专线 高速中转节点 HKG-A01", "shadowsocks", 38),
    ("香港 IEPL 专线 高速中转节点 HKG-A02", "shadowsocks", 41),
    ("日本 东京 软银 原生住宅节点 TYO-B07", "vless", 72),
    ("日本 东京 软银 原生住宅节点 TYO-B08", "vless", 0),
    ("新加坡 AWS 游戏加速节点 SIN-C01", "trojan", 96),
    ("新加坡 AWS 游戏加速节点 SIN-C02", "trojan", 840),
    ("美国 洛杉矶 CN2 GIA 精品节点 LAX-D11", "hysteria2", 168),
    ("美国 洛杉矶 CN2 GIA 精品节点 LAX-D12", "hysteria2", 1720),
    ("德国 法兰克福 FRA-E01", "tuic", 231),
    ("英国 伦敦 LON-F01", "wireguard", 0),
    ("台湾 中华电信 TPE-G01", "vmess", 55),
    ("韩国 首尔 SEL-H01", "anytls", 63),
];

const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 23);
const ROUTER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));

pub const DIAGNOSTICS: Source = Source { system, details };

fn system(monobox: &MonoBox) -> System {
    let tun = monobox.tun.as_ref();
    let nic = |name: &str, virtual_, addresses| Nic { name: name.into(), virtual_, addresses };
    let mut nics = vec![nic("en0", false, vec![LAN.into()])];
    nics.extend(tun.map(|tun| nic("utun4", true, tun.addresses.clone())));
    System {
        proxy: monobox.proxy_port.map_or(SystemProxy::Off, |_| SystemProxy::Servers(vec![ProxyServer { host: "127.0.0.1".into(), port: 7897, reachable: true }])),
        nics,
        exit: tun.and_then(|tun| tun.addresses.first().copied()).or(Some(LAN.into())),
        dns: tun.map(|tun| tun.dns.clone()).filter(|dns| !dns.is_empty()).unwrap_or_else(|| vec![ROUTER]),
        uplink: Some(Uplink {
            index: 14,
            name: "en0".into(),
            label: "Wi-Fi (en0)".into(),
            link: Some(LinkInfo::Wifi { band: Some("5 GHz"), channel: 44, rssi: -51 }),
            ipv4: Some(LAN),
            ipv6: None,
            gateway: ROUTER,
            dns: vec![ROUTER],
        }),
    }
}

fn details() -> Details {
    let text = "Destination        Gateway            Flags               Netif Expire\n0/1                utun4              UScg                utun4\ndefault            192.168.1.1        UGScg                 en0\n127                127.0.0.1          UCS                   lo0\n192.168.1          link#14            UCS                   en0      !";
    Details { os: "macOS 27.0".into(), sections: Section::pending().into_iter().map(|section| Section { text: text.into(), ..section }).collect() }
}

fn nodes() -> Vec<core::GroupItem> {
    NODES.iter().map(|&(tag, kind, delay)| core::GroupItem { tag: tag.into(), r#type: kind.into(), url_test_time: 1, url_test_delay: delay }).collect()
}

fn group(tag: &str, kind: &str, selected: usize, items: Vec<core::GroupItem>) -> core::Group {
    core::Group { tag: tag.into(), r#type: kind.into(), selectable: kind == "selector", selected: items[selected].tag.clone(), is_expand: true, items }
}

fn provider(index: usize) -> core::OutboundProviderStatus {
    let failed = index % 3 == 2;
    let share = 100_000_000_000 * index as i64;
    core::OutboundProviderStatus {
        tag: format!("{} 订阅", ["极速云", "星际互联", "备用机场", "北美家宽", "亚太专线", "流媒体"][index % 6].to_owned() + &format!(" {:02}", index + 1)),
        r#type: "remote".into(),
        updated_at: (NOW - 5 * HOUR) / 1000,
        last_error: if failed { format!("Get \"https://sub{index}.provider.example.com/api/v1/client/subscribe?token=5f4dcc3b5aa765d61d8327deb882cf99\": dial tcp 203.0.113.{index}:443: i/o timeout") } else { String::new() },
        subscription_info: (!failed).then_some(core::OutboundProviderSubscriptionInfo { upload: 3_000_000_000, download: share, total: 1_000_000_000_000, expire_time: (NOW + 60 * DAY) / 1000 }),
        items: nodes().into_iter().skip(index % 4).step_by(2).map(|n| core::OutboundProviderItem { tag: format!("{} · {}", n.tag, index + 1), r#type: n.r#type, url_test_time: 1, url_test_delay: n.url_test_delay }).collect(),
        ..Default::default()
    }
}

fn connection(index: usize) -> core::Connection {
    const HOSTS: [(&str, &str, i64); 9] = [
        ("video-weaver.fra02.hls.ttvnw.net", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", 168_000),
        ("api.github.com", "/usr/bin/git", 99_960),
        ("objects.githubusercontent.com", "/usr/bin/git", 10_240),
        ("gateway.icloud.com", "/System/Library/PrivateFrameworks/ApplePushService.framework/apsd", 8_400),
        ("telemetry.individual.githubcopilot.com", "/Applications/Visual Studio Code.app/Contents/MacOS/Electron", 5_100),
        ("registry.npmjs.org", "/opt/homebrew/bin/node", 1_023),
        ("a-very-long-subdomain-name.assets.cdn.example-enterprise-storage.com", "/Applications/Safari.app/Contents/MacOS/Safari", 640),
        ("www.wikipedia.org", "/Applications/Safari.app/Contents/MacOS/Safari", 96),
        ("mtalk.google.com", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", 12),
    ];
    let (domain, path, bytes) = HOSTS[index % HOSTS.len()];
    let node = NODES[index % 4].0;
    core::Connection {
        id: format!("connection-{index}"),
        inbound: "mixed-in".into(),
        inbound_type: "mixed".into(),
        ip_version: 4,
        network: if index % 5 == 4 { "udp" } else { "tcp" }.into(),
        source: format!("127.0.0.1:{}", 50_000 + index),
        destination: format!("203.0.113.{}:443", index + 1),
        domain: domain.into(),
        protocol: "tls".into(),
        created_at: NOW - (index as i64 + 1) * 97_000,
        uplink_total: bytes / 8,
        downlink_total: bytes,
        rule: "rule_set=geosite-geolocation-!cn => route(节点选择)".into(),
        outbound: node.into(),
        outbound_type: NODES[index % 4].1.into(),
        chain_list: vec![node.into(), "自动选择".into(), "节点选择".into()],
        process_info: Some(core::ProcessInfo { process_id: 900 + index as u32, user_id: 501, user_name: "user".into(), process_path: path.into(), ..Default::default() }),
        ..Default::default()
    }
}

fn logs() -> Vec<core::log::Message> {
    use core::LogLevel::{Debug, Error, Info, Warn};
    (0..60)
        .map(|i| {
            let id = 1_000_000_000u32 + i * 7_919;
            let (level, text) = match i % 6 {
                0 => (Info, format!("[{id} 0ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:{}", 50_000 + i)),
                1 => (Info, format!("[{id} 2ms] outbound/shadowsocks[{}]: outbound connection to api.github.com:443", NODES[0].0)),
                2 => (Debug, format!("[{id} 3ms] router: match[4] rule_set=geosite-geolocation-!cn => route(节点选择)")),
                3 => (Warn, format!("[{id} 5.01s] dns: exchange failed for registry.npmjs.org. IN AAAA: context deadline exceeded")),
                4 => (Error, format!("[{id} 5.02s] connection: open connection to 203.0.113.{i}:443 using outbound/vless[{}]: dial tcp 203.0.113.{i}:443: i/o timeout", NODES[3].0)),
                _ => (Info, format!("[{id} 8ms] dns: exchanged A gateway.icloud.com. 60 IN A 203.0.113.9")),
            };
            core::log::Message { level: level.into(), message: format!("INFO[{:04}] {text}", i * 2) }
        })
        .collect()
}

fn dns_queries() -> Vec<core::DnsQueryLogEntry> {
    let upstream = |server: &str, kind: &str, address: &str, duration, rcode: &str, answers: &[&str]| core::DnsQueryLogUpstream {
        server: server.into(),
        r#type: kind.into(),
        address: address.into(),
        query_type: "A".into(),
        duration,
        rcode: rcode.into(),
        answers: answers.iter().map(|a| a.to_string()).collect(),
        ..Default::default()
    };
    let rule = |index, rule: &str, action: &str| core::DnsQueryLogRule { index, rule: rule.into(), action: action.into(), ..Default::default() };
    let local = |rcode: &str, answers: &[&str]| upstream("local-dns", "udp", "udp://223.5.5.5", 8_420, rcode, answers);
    let base = || core::DnsQueryLogEntry {
        duration: 8_600,
        method: "exchange".into(),
        query_type: "A".into(),
        inbound: "tun-in".into(),
        inbound_type: "tun".into(),
        process: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
        status: "upstream".into(),
        rcode: "NOERROR".into(),
        ttl: 300,
        ..Default::default()
    };
    let kinds = [
        core::DnsQueryLogEntry { domain: "api.github.com".into(), answers: vec!["A 20.205.243.168".into()], upstreams: vec![local("NOERROR", &["A 20.205.243.168"])], rules: vec![rule(3, "rule_set=geosite-geolocation-!cn", "route(remote-dns)")], ..base() },
        core::DnsQueryLogEntry {
            domain: "a-very-long-subdomain-name.assets.cdn.example-enterprise-storage.com".into(), query_type: "AAAA".into(), duration: 128_400,
            answers: ["CNAME assets.cdn.example-enterprise-storage.com.edgekey.net.", "CNAME e1234.dscb.akamaiedge.net.", "AAAA 2600:1417:4400:1a2::1b9f", "AAAA 2600:1417:4400:19c::1b9f", "AAAA 2600:1417:4400:1a5::1b9f"].map(String::from).into(),
            upstreams: vec![
                core::DnsQueryLogUpstream { rejected: true, ..local("NOERROR", &["AAAA 240e:97c:2f:3000::4c"]) },
                core::DnsQueryLogUpstream { server: "remote-dns".into(), r#type: "https".into(), address: "https://dns.google/dns-query".into(), detour: "节点选择".into(), duration: 119_000, ..local("NOERROR", &["AAAA 2600:1417:4400:1a2::1b9f", "AAAA 2600:1417:4400:19c::1b9f"]) },
            ],
            rules: vec![rule(1, "rule_set=[geosite-cn geosite-apple-cn] query_type=[A AAAA]", "route(local-dns)"), rule(3, "rule_set=geosite-geolocation-!cn", "route(remote-dns)")],
            ..base()
        },
        core::DnsQueryLogEntry { domain: "gateway.icloud.com".into(), status: "cached".into(), duration: 40, answers: vec!["A 17.248.216.66".into(), "A 17.248.216.71".into()], process: "/usr/libexec/apsd".into(), ..base() },
        core::DnsQueryLogEntry { domain: "no-such-host.example.com".into(), rcode: "NXDOMAIN".into(), ttl: 0, upstreams: vec![local("NXDOMAIN", &[])], ..base() },
        core::DnsQueryLogEntry {
            domain: "registry.npmjs.org".into(), status: "error".into(), rcode: String::new(), ttl: 0, duration: 10_000_812, error: "context deadline exceeded".into(),
            upstreams: vec![core::DnsQueryLogUpstream { duration: 10_000_600, error: "context deadline exceeded".into(), ..local("", &[]) }], ..base()
        },
        core::DnsQueryLogEntry { domain: "ads.doubleclick.net".into(), status: "rejected".into(), rcode: "REFUSED".into(), ttl: 0, duration: 90, rules: vec![rule(0, "rule_set=geosite-category-ads-all", "reject")], ..base() },
        core::DnsQueryLogEntry { domain: "cloudflare.com".into(), query_type: "HTTPS".into(), status: "optimistic".into(), duration: 60, answers: vec!["HTTPS 1 . alpn=\"h3,h2\" ipv4hint=\"104.16.132.229,104.16.133.229\" ipv6hint=\"2606:4700::6810:84e5,2606:4700::6810:85e5\"".into()], ..base() },
        core::DnsQueryLogEntry { domain: "proxy.example.net".into(), query_type: "A,AAAA".into(), method: "lookup".into(), process: String::new(), inbound: String::new(), inbound_type: String::new(), outbound: "香港 IEPL 专线 HKG-A01".into(), destination: "proxy.example.net:443".into(), ttl: 0, answers: vec!["203.0.113.9".into()], ..base() },
        core::DnsQueryLogEntry { domain: "www.netflix.com".into(), status: "fakeip".into(), answers: vec!["A 198.18.0.27".into()], ttl: 600, duration: 210, upstreams: vec![core::DnsQueryLogUpstream { server: "fakeip".into(), r#type: "fakeip".into(), query_type: "A".into(), rcode: "NOERROR".into(), answers: vec!["A 198.18.0.27".into()], ..Default::default() }], ..base() },
        core::DnsQueryLogEntry { domain: "ipv4only.arpa".into(), query_type: "AAAA".into(), ttl: 0, upstreams: vec![local("NOERROR", &[])], ..base() },
    ];
    (0..60)
        .map(|i| {
            let entry = kinds[i as usize % kinds.len()].clone();
            let source = if entry.method == "lookup" { String::new() } else { format!("172.19.0.1:{}", 51_000 + i) };
            core::DnsQueryLogEntry { id: 60 - i, time: NOW - i as i64 * 41 * 60_000, source, ..entry }
        })
        .collect()
}

fn sample(up: i64, down: i64) -> core::Status {
    core::Status { memory: 58_720_256, connections_in: 24, traffic_available: true, uplink: up, downlink: down, uplink_total: 734_003_200, downlink_total: 12_884_901_888, ..Default::default() }
}

fn busy_samples() -> Vec<core::Status> {
    (0..120).map(|i: i64| sample(40_000 + (i * 7_919) % 90_000, if i == 70 { 9_800_000 } else { 600_000 + (i * 104_729) % 1_900_000 })).collect()
}

fn peer(id: &str, name: &str, os: &str, last: u8, online: bool) -> core::TailscalePeer {
    core::TailscalePeer {
        stable_id: id.into(),
        host_name: name.into(),
        dns_name: format!("{name}.tailnet-example.ts.net."),
        os: os.into(),
        tailscale_i_ps: vec![format!("100.64.0.{last}"), format!("fd7a:115c:a1e0::{last}")],
        online,
        exit_node_option: last == 3,
        last_seen: LAST_WEEK / 1000,
        can_receive_files: true,
        ..Default::default()
    }
}

fn endpoint() -> core::TailscaleEndpointStatus {
    core::TailscaleEndpointStatus {
        endpoint_tag: "ts".into(),
        backend_state: "Running".into(),
        network_name: "tailnet-example.ts.net".into(),
        self_: Some(peer("self", "studio", "macOS", 1, true)),
        user_groups: vec![core::TailscaleUserGroup {
            user_id: 1,
            login_name: "user@example.com".into(),
            display_name: "User".into(),
            peers: vec![peer("phone", "phone", "iOS", 2, true), peer("server", "server", "linux", 3, true), peer("tablet", "tablet", "android", 4, false)],
            ..Default::default()
        }],
        can_share_files: true,
        waiting_file_count: 2,
        unread_file_count: 1,
        ..Default::default()
    }
}

fn config() -> String {
    let outbounds = NODES.iter().map(|(tag, kind, _)| json(&[("type", kind), ("tag", tag), ("server", "203.0.113.1")])).collect::<Vec<_>>().join(",");
    format!(
        r#"{{"log":{{"level":"info"}},"dns":{{"servers":[{{"type":"tls","tag":"remote","server":"1.1.1.1"}},{{"type":"dhcp","tag":"local"}}],"rules":[{{"rule_set":"geosite-cn","server":"local"}}]}},"inbounds":[{{"type":"mixed","tag":"in","listen":"::","listen_port":1080}}],"outbounds":[{{"type":"selector","tag":"节点选择","outbounds":["自动选择","{first}"]}},{{"type":"direct","tag":"direct"}},{outbounds}],"route":{{"rules":[{{"action":"sniff"}},{{"protocol":"dns","action":"hijack-dns"}},{{"rule_set":"geosite-cn","outbound":"direct"}}],"rule_set":[{{"type":"remote","tag":"geosite-cn","format":"binary","url":"https://example.com/geosite-cn.srs"}}],"final":"节点选择"}}}}"#,
        first = NODES[0].0,
    )
}

fn json(fields: &[(&str, &str)]) -> String {
    format!("{{{}}}", fields.iter().map(|(key, value)| format!("{key:?}:{value:?}")).collect::<Vec<_>>().join(","))
}

fn profiles() -> Vec<Profile> {
    vec![
        Profile { name: "家庭网络", url: Some("http://127.0.0.1:9/api/v1/client/subscribe?token=5f4dcc3b5aa765d61d8327deb882cf99&flag=sing-box&types=all"), subscription: None, content: config() },
        Profile { name: "办公网络", url: None, subscription: None, content: config() },
        Profile { name: "出差备用线路（按流量计费，仅限移动网络下使用）", url: Some("http://127.0.0.1:9/backup"), subscription: None, content: r#"{"outbounds":[{"type":"direct","tag":"direct"}]}"#.into() },
    ]
}

fn no_settings(_: &mut Settings) {}

fn both_switches(settings: &mut Settings) {
    settings.auto_run = true;
    settings.system_proxy = true;
    settings.tun = true;
}

fn event(hours: i64, detail: &str) -> helper::Event {
    helper::Event {
        kind: helper::EventKind::SystemDnsFailed.into(),
        start_time_ms: NOW - hours * HOUR,
        end_time_ms: Some(NOW - hours * HOUR + 90_000),
        operation: helper::Operation::Apply.into(),
        detail: detail.into(),
        ..Default::default()
    }
}

fn helper_state(status: helper::Status) -> HelperState {
    HelperState {
        status,
        work_dir: helper::WorkingDirectory { path: "/Library/Application Support/MonoBox/helper/working-directory/sing-box".into(), size_bytes: 48_234_496 },
        events: vec![event(1, "networksetup -setdnsservers \"USB 10/100/1000 LAN\" 172.19.0.2: You must run this tool with root privileges to make this change"), event(30, "exit status 14")],
    }
}

pub fn stopped() -> World {
    World { helper: helper_state(helper::Status::default()), core: CoreState::default(), profiles: profiles(), settings: no_settings }
}

pub fn failed() -> World {
    let status = helper::Status {
        state: helper::CoreState::Failed.into(),
        failure_reason: helper::FailureReason::PortUnavailable.into(),
        last_error: "the proxy port 7890 cannot be bound".into(),
        unavailable_ports: vec![helper::PortUnavailable { kind: helper::PortKind::Proxy.into(), port: 7890, suggested: Some(7891) }],
        ..Default::default()
    };
    World { helper: helper_state(status), ..stopped() }
}

fn running_status() -> helper::Status {
    helper::Status {
        state: helper::CoreState::Running.into(),
        invocation_id: 1,
        api: Some(helper::ApiEndpoint { port: API_PORT, secret: "gallery-secret".into(), web_dashboard: true }),
        core_version: "1.14.0-alpha.21-reF1nd-extended.7".into(),
        pid: 4242,
        overrides: Some(helper::Overrides { proxy_port: 7890, api_port: API_PORT, api_secret: "gallery-secret".into(), api_web_dashboard: Some(true), tun: Some(helper::TunOverrides::default()), ..Default::default() }),
        tun: Some(helper::TunStatus { address: vec!["172.19.0.1/30".into(), "fdfe:dcba:9876::1/126".into()], ..Default::default() }),
        spawn_time_ms: NOW - 3 * DAY,
        ..Default::default()
    }
}

fn running_core() -> CoreState {
    let groups = vec![
        group("节点选择", "selector", 1, [vec![core::GroupItem { tag: "自动选择".into(), r#type: "urltest".into(), url_test_time: 1, url_test_delay: 38 }], nodes()].concat()),
        group("自动选择", "urltest", 0, nodes()),
        group("流媒体", "selector", 2, nodes()),
        group("漏网之鱼", "selector", 0, vec![core::GroupItem { tag: "direct".into(), r#type: "direct".into(), ..Default::default() }]),
    ];
    CoreState {
        started_at: NOW - 3 * DAY,
        samples: busy_samples(),
        groups,
        outbounds: nodes(),
        providers: (0..4).map(provider).collect(),
        modes: core::ClashModeStatus { mode_list: vec!["rule".into(), "global".into(), "direct".into()], current_mode: "rule".into() },
        connections: (0..24).map(connection).collect(),
        logs: logs(),
        endpoints: vec![endpoint()],
        dns_queries: dns_queries(),
    }
}

pub fn running() -> World {
    World { helper: helper_state(running_status()), core: running_core(), profiles: profiles(), settings: both_switches }
}


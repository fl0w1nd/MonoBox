use app_state::subscription::SubscriptionInfo;
use core_client::proto as core;

use crate::fixtures;
use crate::system::NOW;
use crate::{Profile, World};

const GB: u64 = 1 << 30;
const DAY: i64 = 86_400_000;
const LONG: &str = "🇭🇰 出差备用线路（按流量计费，仅限移动网络下使用，请勿下载大文件）";

type Nodes = Vec<(&'static str, usize)>;

fn usage(upload: u64, download: u64, quota: u64, days: Option<i64>) -> Option<SubscriptionInfo> {
    Some(SubscriptionInfo { upload: upload * GB, download: download * GB, quota_bytes: quota * GB, expire_time_ms: days.map(|days| NOW + days * DAY) })
}

fn local(name: &'static str) -> Option<Profile> {
    Some(Profile { name, url: None, subscription: None, content: r#"{"outbounds":[]}"#.into() })
}

fn remote(name: &'static str, subscription: Option<SubscriptionInfo>) -> Option<Profile> {
    Some(Profile { url: Some("http://127.0.0.1:9/subscribe"), subscription, ..local(name).unwrap() })
}

fn items(prefix: &str, nodes: &Nodes) -> Vec<core::GroupItem> {
    nodes.iter().flat_map(|&(kind, count)| (0..count).map(move |i| (kind, i))).map(|(kind, i)| core::GroupItem { tag: format!("{prefix}{kind}-{i}"), r#type: kind.into(), ..Default::default() }).collect()
}

fn provider(tag: &str, nodes: Nodes, usage: Option<SubscriptionInfo>, error: &str) -> core::OutboundProviderStatus {
    core::OutboundProviderStatus {
        tag: tag.into(),
        r#type: "remote".into(),
        updated_at: if nodes.is_empty() { 0 } else { (NOW - 5 * 3_600_000) / 1000 },
        last_error: error.into(),
        subscription_info: usage.map(|u| core::OutboundProviderSubscriptionInfo { upload: u.upload as i64, download: u.download as i64, total: u.quota_bytes as i64, expire_time: u.expire_time_ms.unwrap_or(0) / 1000 }),
        items: items(tag, &nodes).into_iter().map(|n| core::OutboundProviderItem { tag: n.tag, r#type: n.r#type, ..Default::default() }).collect(),
        ..Default::default()
    }
}

pub struct Case {
    pub name: &'static str,
    pub world: World,
    pub fails: bool,
}

pub fn all() -> Vec<Case> {
    let timeout = "Get \"https://sub.example.com/api/v1/client/subscribe\": dial tcp 203.0.113.7:443: i/o timeout";
    let mixed = || vec![("vless", 38), ("shadowsocks", 22), ("trojan", 14), ("hysteria2", 9), ("tuic", 4), ("anytls", 2)];
    let few = || vec![("vless", 12), ("trojan", 5)];
    let case = |name: &'static str, profile: Option<Profile>, statics: Nodes, providers: Vec<core::OutboundProviderStatus>, fails| {
        let mut world = fixtures::running();
        world.profiles = profile.into_iter().collect();
        if let Some(running) = &mut world.helper.status.overrides {
            running.allow_lan = name.len().is_multiple_of(2);
        }
        world.core.outbounds = items("", &statics);
        world.core.providers = providers;
        world.core.groups.clear();
        Case { name, world, fails }
    };
    vec![
        case("builtin", None, vec![], vec![], false),
        case("local-empty", local("本地"), vec![], vec![], false),
        case("local-one-kind", local("自建"), vec![("vless", 3)], vec![], false),
        case("local-mixed-long", local(LONG), mixed(), vec![], false),
        case("remote-quota", remote("机场", usage(12, 88, 200, Some(23))), mixed(), vec![], false),
        case("remote-quota-no-expiry", remote("机场", usage(12, 88, 200, None)), mixed(), vec![], false),
        case("remote-low-long", remote(LONG, usage(1000, 950_000, 1_000_000, Some(2))), vec![("vless", 1234)], vec![], false),
        case("remote-out-expired", remote("机场", usage(20, 200, 200, Some(-3))), few(), vec![], false),
        case("remote-unlimited", remote("机场", usage(3, 412, 0, Some(300))), mixed(), vec![], false),
        case("remote-unlimited-no-expiry", remote("机场", usage(999_000, 999_000, 0, None)), mixed(), vec![], false),
        case("remote-expiry-only", remote("机场", usage(0, 0, 0, Some(40))), mixed(), vec![], false),
        case("remote-failed", remote(LONG, usage(12, 88, 200, Some(23))), mixed(), vec![], true),
        case("one-provider", local("自建"), vec![], vec![provider("主订阅", mixed(), usage(12, 88, 200, Some(23)), "")], false),
        case("one-provider-long", remote(LONG, None), vec![], vec![provider(LONG, mixed(), None, "")], false),
        case("one-provider-empty", local("自建"), vec![], vec![provider("主订阅", vec![], None, "")], false),
        case("one-provider-failed", local("自建"), vec![], vec![provider("主订阅", few(), usage(12, 88, 200, Some(23)), timeout)], false),
        case("tabs", local("自建"), few(), vec![provider("主订阅", mixed(), usage(12, 88, 200, Some(23)), ""), provider("备用", few(), None, "")], false),
        case("picker-many", remote("家庭网络", None), few(), ["东", "西", "南", "北"].map(|tag| provider(tag, mixed(), usage(3, 412, 0, None), "")).into(), false),
        case("both-failed", remote(LONG, None), few(), vec![provider(LONG, mixed(), usage(12, 88, 200, Some(2)), timeout), provider("备用", few(), None, "")], true),
    ]
}

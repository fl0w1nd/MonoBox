use app_state::profiles::{DnsCacheMode, DnsMode, NatBehavior, Overrides};

use super::field::Field;
use crate::assets::AppIcon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    WebDashboard,
    WebDashboardUrl,
    WebDashboardUpdate,
    WebDashboardClient,
    ApiOrigin,
    ApiPrivateNetwork,
    TunStrictRoute,
    TunExclude,
    TunExcludeSet,
    TunRoute,
    TunRouteSet,
    TunDnsMode,
    TunMtu,
    TunUdpTimeout,
    TunUdpMapping,
    TunUdpFiltering,
    TunUdpNatMax,
    DnsCacheMode,
    DnsCacheCapacity,
    StoreDns,
    StoreFakeip,
    CacheFilePath,
    CacheFileBuffer,
    CacheFileFlush,
    UnifiedDelay,
    ClashController,
    ClashSecret,
    ClashOrigin,
    ClashPrivateNetwork,
    ClashMode,
    ClashUi,
    ClashUiUrl,
    ClashUiDetour,
}

const ITEMS: [Item; 33] = [
    Item::WebDashboard,
    Item::WebDashboardUrl,
    Item::WebDashboardUpdate,
    Item::WebDashboardClient,
    Item::ApiOrigin,
    Item::ApiPrivateNetwork,
    Item::TunStrictRoute,
    Item::TunExclude,
    Item::TunExcludeSet,
    Item::TunRoute,
    Item::TunRouteSet,
    Item::TunDnsMode,
    Item::TunMtu,
    Item::TunUdpTimeout,
    Item::TunUdpMapping,
    Item::TunUdpFiltering,
    Item::TunUdpNatMax,
    Item::DnsCacheMode,
    Item::DnsCacheCapacity,
    Item::StoreDns,
    Item::StoreFakeip,
    Item::CacheFilePath,
    Item::CacheFileBuffer,
    Item::CacheFileFlush,
    Item::UnifiedDelay,
    Item::ClashController,
    Item::ClashSecret,
    Item::ClashOrigin,
    Item::ClashPrivateNetwork,
    Item::ClashMode,
    Item::ClashUi,
    Item::ClashUiUrl,
    Item::ClashUiDetour,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    Api,
    Tun,
    DnsCache,
    CacheFile,
    DelayTest,
    ClashApi,
}

#[cfg(test)]
pub const CARDS: [Card; 6] = [Card::Api, Card::Tun, Card::DnsCache, Card::CacheFile, Card::DelayTest, Card::ClashApi];

pub type Group = (&'static str, &'static [Item]);

const ROUTES: &[Item] = if cfg!(windows) {
    &[Item::TunStrictRoute, Item::TunExclude, Item::TunExcludeSet, Item::TunRoute, Item::TunRouteSet]
} else {
    &[Item::TunExclude, Item::TunExcludeSet, Item::TunRoute, Item::TunRouteSet]
};

impl Card {
    pub fn id(self) -> &'static str {
        match self {
            Card::Api => "api",
            Card::Tun => "tun",
            Card::DnsCache => "dns-cache",
            Card::CacheFile => "cache-file",
            Card::DelayTest => "delay-test",
            Card::ClashApi => "clash-api",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Card::Api => "API",
            Card::Tun => "虚拟网卡",
            Card::DnsCache => "DNS 缓存",
            Card::CacheFile => "缓存文件",
            Card::DelayTest => "延迟测试",
            Card::ClashApi => "Clash API",
        }
    }

    pub fn groups(self) -> &'static [Group] {
        match self {
            Card::Api => &[
                ("Web 面板", &[Item::WebDashboard, Item::WebDashboardUrl, Item::WebDashboardUpdate, Item::WebDashboardClient]),
                ("访问控制", &[Item::ApiOrigin, Item::ApiPrivateNetwork]),
            ],
            Card::Tun => &[
                ("路由", ROUTES),
                ("网卡", &[Item::TunDnsMode, Item::TunMtu]),
                ("UDP", &[Item::TunUdpTimeout, Item::TunUdpMapping, Item::TunUdpFiltering, Item::TunUdpNatMax]),
            ],
            Card::DnsCache => &[("DNS 缓存", &[Item::DnsCacheMode, Item::DnsCacheCapacity])],
            Card::CacheFile => {
                &[("缓存文件", &[Item::StoreDns, Item::StoreFakeip, Item::CacheFilePath, Item::CacheFileBuffer, Item::CacheFileFlush])]
            }
            Card::DelayTest => &[("延迟测试", &[Item::UnifiedDelay])],
            Card::ClashApi => &[
                ("监听", &[Item::ClashController, Item::ClashSecret]),
                ("访问控制", &[Item::ClashOrigin, Item::ClashPrivateNetwork]),
                ("模式", &[Item::ClashMode]),
                ("外部面板", &[Item::ClashUi, Item::ClashUiUrl, Item::ClashUiDetour]),
            ],
        }
    }

    pub fn items(self) -> impl Iterator<Item = Item> {
        self.groups().iter().flat_map(|(_, items)| items.iter().copied())
    }
}

pub struct Switch {
    pub get: fn(&Overrides) -> Option<bool>,
    pub set: fn(&mut Overrides, Option<bool>),
}

pub type Named = (&'static str, &'static str, &'static str);

pub struct Choice {
    pub options: &'static [Named],
    pub get: fn(&Overrides) -> Option<&'static str>,
    pub set: fn(&mut Overrides, Option<&str>),
    preset: &'static str,
}

pub enum Kind {
    Switch(Switch),
    Text(Field),
    Choice(Choice),
}

macro_rules! switch {
    ($($path:ident).+) => {
        Kind::Switch(Switch { get: |o| o.$($path).+, set: |o, on| o.$($path).+ = on })
    };
}

impl Item {
    pub fn of(field: Field) -> Option<Self> {
        ITEMS.into_iter().find(|item| matches!(item.kind(), Kind::Text(own) if own == field))
    }

    pub fn kind(self) -> Kind {
        match self {
            Item::WebDashboard => switch!(api.web_dashboard),
            Item::WebDashboardUrl => Kind::Text(Field::WebDashboardUrl),
            Item::WebDashboardUpdate => Kind::Text(Field::WebDashboardUpdate),
            Item::WebDashboardClient => Kind::Text(Field::WebDashboardClient),
            Item::ApiOrigin => Kind::Text(Field::ApiOrigin),
            Item::ApiPrivateNetwork => switch!(api.allow_private_network),
            Item::TunStrictRoute => switch!(tun.strict_route),
            Item::TunExclude => Kind::Text(Field::TunExclude),
            Item::TunExcludeSet => Kind::Text(Field::TunExcludeSet),
            Item::TunRoute => Kind::Text(Field::TunRoute),
            Item::TunRouteSet => Kind::Text(Field::TunRouteSet),
            Item::TunDnsMode => Kind::Choice(Choice {
                options: if cfg!(windows) {
                    &[
                        ("hijack", "hijack", "严格路由时阻断其他网卡的 DNS"),
                        ("native", "native", "只设置虚拟网卡的 DNS"),
                        ("disabled", "disabled", "不设置虚拟网卡的 DNS"),
                    ]
                } else {
                    &[
                        ("hijack", "hijack", "与 native 相同"),
                        ("native", "native", "系统 DNS 指向虚拟网卡"),
                        ("disabled", "disabled", "不修改系统 DNS"),
                    ]
                },
                get: |o| o.tun.dns_mode.map(DnsMode::as_str),
                set: |o, mode| o.tun.dns_mode = mode.and_then(DnsMode::parse),
                preset: "hijack",
            }),
            Item::TunMtu => Kind::Text(Field::TunMtu),
            Item::TunUdpTimeout => Kind::Text(Field::TunUdpTimeout),
            Item::TunUdpMapping => Kind::Choice(Choice {
                options: &[
                    ("endpoint_independent", "endpoint_independent", "所有目标使用同一端口"),
                    ("address_dependent", "address_dependent", "每个目标地址使用一个端口"),
                    ("address_and_port_dependent", "address_and_port_dependent", "每个目标地址与端口使用一个端口"),
                ],
                get: |o| o.tun.udp_mapping.map(NatBehavior::as_str),
                set: |o, behavior| o.tun.udp_mapping = behavior.and_then(NatBehavior::parse),
                preset: "endpoint_independent",
            }),
            Item::TunUdpFiltering => Kind::Choice(Choice {
                options: &[
                    ("endpoint_independent", "endpoint_independent", "接受任意地址"),
                    ("address_dependent", "address_dependent", "只接受发送过的地址"),
                    ("address_and_port_dependent", "address_and_port_dependent", "只接受发送过的地址与端口"),
                ],
                get: |o| o.tun.udp_filtering.map(NatBehavior::as_str),
                set: |o, behavior| o.tun.udp_filtering = behavior.and_then(NatBehavior::parse),
                preset: "endpoint_independent",
            }),
            Item::TunUdpNatMax => Kind::Text(Field::TunUdpNatMax),
            Item::DnsCacheMode => Kind::Choice(Choice {
                options: &[
                    ("normal", "正常", "按记录的 TTL 过期"),
                    ("optimistic", "乐观缓存", "过期后先返回旧记录，并在后台更新"),
                    ("never_expire", "永不过期", "忽略记录的 TTL"),
                    ("disabled", "关闭", "不缓存 DNS 记录"),
                ],
                get: |o| o.dns_cache.mode.map(DnsCacheMode::as_str),
                set: |o, mode| o.dns_cache.mode = mode.and_then(DnsCacheMode::parse),
                preset: "normal",
            }),
            Item::DnsCacheCapacity => Kind::Text(Field::DnsCacheCapacity),
            Item::StoreDns => switch!(cache_file.store_dns),
            Item::StoreFakeip => switch!(cache_file.store_fakeip),
            Item::CacheFilePath => Kind::Text(Field::CacheFilePath),
            Item::CacheFileBuffer => Kind::Text(Field::CacheFileBuffer),
            Item::CacheFileFlush => Kind::Text(Field::CacheFileFlush),
            Item::UnifiedDelay => switch!(unified_delay),
            Item::ClashController => Kind::Text(Field::ClashController),
            Item::ClashSecret => Kind::Text(Field::ClashSecret),
            Item::ClashOrigin => Kind::Text(Field::ClashOrigin),
            Item::ClashPrivateNetwork => switch!(clash_api.allow_private_network),
            Item::ClashMode => Kind::Text(Field::ClashMode),
            Item::ClashUi => Kind::Text(Field::ClashUi),
            Item::ClashUiUrl => Kind::Text(Field::ClashUiUrl),
            Item::ClashUiDetour => Kind::Text(Field::ClashUiDetour),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Item::WebDashboard => "Web 面板",
            Item::WebDashboardUrl => "面板下载地址",
            Item::WebDashboardUpdate => "面板更新间隔",
            Item::WebDashboardClient => "面板下载客户端",
            Item::ApiOrigin => "CORS 允许来源",
            Item::ApiPrivateNetwork => "Private Network Access",
            Item::TunStrictRoute => "严格路由",
            Item::TunExclude => "排除网段",
            Item::TunExcludeSet => "排除规则集",
            Item::TunRoute => "路由网段",
            Item::TunRouteSet => "路由规则集",
            Item::TunDnsMode => "DNS 模式",
            Item::TunMtu => "MTU",
            Item::TunUdpTimeout => "UDP 超时",
            Item::TunUdpMapping => "UDP NAT 映射",
            Item::TunUdpFiltering => "UDP NAT 过滤",
            Item::TunUdpNatMax => "UDP NAT 会话上限",
            Item::DnsCacheMode => "缓存模式",
            Item::DnsCacheCapacity => "缓存容量",
            Item::StoreDns => "保存 DNS 缓存",
            Item::StoreFakeip => "保存 FakeIP",
            Item::CacheFilePath => "文件路径",
            Item::CacheFileBuffer => "写入缓冲大小",
            Item::CacheFileFlush => "写入间隔",
            Item::UnifiedDelay => "统一延迟",
            Item::ClashController => "监听地址",
            Item::ClashSecret => "密钥",
            Item::ClashOrigin => "CORS 允许来源",
            Item::ClashPrivateNetwork => "Private Network Access",
            Item::ClashMode => "默认模式",
            Item::ClashUi => "外部面板目录",
            Item::ClashUiUrl => "面板下载地址",
            Item::ClashUiDetour => "面板下载出站",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Item::WebDashboard => "由核心下载，在 API 地址的 /dashboard/ 提供",
            Item::WebDashboardUrl => "面板 ZIP 压缩包的下载地址",
            Item::WebDashboardUpdate => "核心检查并下载新版面板的间隔",
            Item::WebDashboardClient => "下载面板使用的 HTTP 客户端，填写配置中的标签",
            Item::ApiOrigin => "允许跨域访问 API 的网页来源，核心默认允许全部来源",
            Item::ApiPrivateNetwork => "允许公网网页访问位于本机或局域网的 API",
            Item::TunStrictRoute => "使不支持的网络不可达，DNS 模式为 hijack 时阻止其他网卡的 DNS 查询",
            Item::TunExclude => "目标地址在这些网段内的流量不经过虚拟网卡，与配置中的排除网段合并",
            Item::TunExcludeSet => "规则集中的网段加入排除网段，填写配置中的规则集标签",
            Item::TunRoute => "只有目标地址在这些网段内的流量经过虚拟网卡，IPv4 与 IPv6 分别生效",
            Item::TunRouteSet => "规则集中的网段加入路由网段，填写配置中的规则集标签",
            Item::TunDnsMode => "虚拟网卡处理 DNS 的方式",
            Item::TunMtu => "虚拟网卡的最大传输单元",
            Item::TunUdpTimeout => "UDP 会话没有数据后保留的时间",
            Item::TunUdpMapping => "同一来源发往不同目标时，外部端口是否相同",
            Item::TunUdpFiltering => "允许哪些外部地址向 UDP 会话发送数据",
            Item::TunUdpNatMax => "同时保留的 UDP 会话数量",
            Item::DnsCacheMode => "DNS 记录的过期与更新方式",
            Item::DnsCacheCapacity => "内存中保留的 DNS 记录数量，DNS 缓存写入缓存文件时不使用",
            Item::StoreDns => "DNS 缓存写入缓存文件，核心重启后保留",
            Item::StoreFakeip => "FakeIP 与域名的对应关系写入缓存文件，核心重启后保留",
            Item::CacheFilePath => "缓存文件的位置，相对路径以核心工作目录为准",
            Item::CacheFileBuffer => "写入文件前在内存中暂存的数据量",
            Item::CacheFileFlush => "定时将暂存数据写入文件，核心默认不定时写入",
            Item::UnifiedDelay => "延迟测试不计入建立连接的时间",
            Item::ClashController => "Clash API 的监听地址，供第三方面板连接",
            Item::ClashSecret => "访问 Clash API 的密钥",
            Item::ClashOrigin => "允许跨域访问 Clash API 的网页来源，核心默认允许全部来源",
            Item::ClashPrivateNetwork => "允许公网网页访问位于本机或局域网的 Clash API",
            Item::ClashMode => "缓存文件中没有模式记录时使用的模式",
            Item::ClashUi => "面板文件所在目录，在监听地址的 /ui 提供，相对路径以核心工作目录为准",
            Item::ClashUiUrl => "面板目录为空时，从此地址下载 ZIP 压缩包",
            Item::ClashUiDetour => "下载面板使用的出站，填写配置中的标签",
        }
    }

    pub fn icon(self) -> AppIcon {
        match self {
            Item::TunDnsMode => AppIcon::Globe,
            Item::DnsCacheMode => AppIcon::Clock,
            _ => AppIcon::Network,
        }
    }

    pub fn is_set(self, o: &Overrides) -> bool {
        match self.kind() {
            Kind::Switch(switch) => (switch.get)(o).is_some(),
            Kind::Text(field) => !field.saved(o).is_empty(),
            Kind::Choice(choice) => (choice.get)(o).is_some(),
        }
    }

    pub fn add(self, o: &mut Overrides) {
        match self.kind() {
            Kind::Switch(switch) => (switch.set)(o, Some(true)),
            Kind::Text(field) => {
                if let Some(preset) = field.preset() {
                    field.apply(&preset, o).expect("a valid preset");
                }
            }
            Kind::Choice(choice) => (choice.set)(o, Some(choice.preset)),
        }
    }

    pub fn remove(self, o: &mut Overrides) {
        match self.kind() {
            Kind::Switch(switch) => (switch.set)(o, None),
            Kind::Text(field) => field.apply("", o).expect("an optional field"),
            Kind::Choice(choice) => (choice.set)(o, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_is_added_and_removed_without_touching_the_others() {
        for item in ITEMS {
            let mut empty = Overrides::default();
            ITEMS.into_iter().for_each(|item| item.remove(&mut empty));
            assert!(!ITEMS.into_iter().any(|item| item.is_set(&empty)));
            let mut added = empty.clone();
            item.add(&mut added);
            let set: Vec<_> = ITEMS.into_iter().filter(|item| item.is_set(&added)).collect();
            let presets = !matches!(item.kind(), Kind::Text(field) if field.preset().is_none());
            assert_eq!(set, if presets { vec![item] } else { vec![] }, "{item:?}");
            item.remove(&mut added);
            assert_eq!(added, empty, "{item:?}");
        }
    }

    #[test]
    fn every_item_is_on_one_card() {
        let listed: Vec<_> = CARDS.into_iter().flat_map(Card::items).collect();
        for (index, item) in ITEMS.into_iter().enumerate() {
            assert_eq!(item as usize, index);
            let shown = cfg!(windows) || item != Item::TunStrictRoute;
            assert_eq!(listed.iter().filter(|listed| **listed == item).count(), usize::from(shown), "{item:?}");
            if let Kind::Choice(choice) = item.kind() {
                assert!(choice.options.iter().any(|(value, ..)| *value == choice.preset), "{item:?}");
            }
        }
    }
}

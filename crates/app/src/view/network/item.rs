use app_state::profiles::{DnsMode, Overrides};

use super::field::Field;
use crate::assets::AppIcon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    WebDashboard,
    WebDashboardUrl,
    ApiOrigin,
    ApiPrivateNetwork,
    TunStrictRoute,
    TunExclude,
    TunDnsMode,
}

const ITEMS: [Item; 7] = [
    Item::WebDashboard,
    Item::WebDashboardUrl,
    Item::ApiOrigin,
    Item::ApiPrivateNetwork,
    Item::TunStrictRoute,
    Item::TunExclude,
    Item::TunDnsMode,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    Api,
    Tun,
}

#[cfg(test)]
const CARDS: [Card; 2] = [Card::Api, Card::Tun];

pub type Group = (&'static str, &'static [Item]);

impl Card {
    pub fn title(self) -> &'static str {
        match self {
            Card::Api => "API",
            Card::Tun => "虚拟网卡",
        }
    }

    pub fn groups(self) -> &'static [Group] {
        match self {
            Card::Api => &[("Web 面板", &[Item::WebDashboard, Item::WebDashboardUrl]), ("访问控制", &[Item::ApiOrigin, Item::ApiPrivateNetwork])],
            Card::Tun if cfg!(windows) => &[("路由", &[Item::TunStrictRoute, Item::TunExclude]), ("DNS", &[Item::TunDnsMode])],
            Card::Tun => &[("路由", &[Item::TunExclude]), ("DNS", &[Item::TunDnsMode])],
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

pub struct Choice {
    pub options: &'static [(&'static str, &'static str)],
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
            Item::ApiOrigin => Kind::Text(Field::ApiOrigin),
            Item::ApiPrivateNetwork => switch!(api.allow_private_network),
            Item::TunStrictRoute => switch!(tun.strict_route),
            Item::TunExclude => Kind::Text(Field::TunExclude),
            Item::TunDnsMode => Kind::Choice(Choice {
                options: if cfg!(windows) {
                    &[("hijack", "严格路由时阻断其他网卡的 DNS"), ("native", "只设置虚拟网卡的 DNS"), ("disabled", "不设置虚拟网卡的 DNS")]
                } else {
                    &[("hijack", "与 native 相同"), ("native", "系统 DNS 指向虚拟网卡"), ("disabled", "不修改系统 DNS")]
                },
                get: |o| o.tun.dns_mode.map(DnsMode::as_str),
                set: |o, mode| o.tun.dns_mode = mode.and_then(DnsMode::parse),
                preset: "hijack",
            }),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Item::WebDashboard => "Web 面板",
            Item::WebDashboardUrl => "面板下载地址",
            Item::ApiOrigin => "CORS 允许来源",
            Item::ApiPrivateNetwork => "Private Network Access",
            Item::TunStrictRoute => "严格路由",
            Item::TunExclude => "排除网段",
            Item::TunDnsMode => "DNS 模式",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Item::WebDashboard => "由核心下载，在 API 地址的 /dashboard/ 提供",
            Item::WebDashboardUrl => "面板 ZIP 压缩包的下载地址",
            Item::ApiOrigin => "允许跨域访问 API 的网页来源，核心默认允许全部来源",
            Item::ApiPrivateNetwork => "允许公网网页访问位于本机或局域网的 API",
            Item::TunStrictRoute => "使不支持的网络不可达，并阻止 DNS 查询从其他网卡发出",
            Item::TunExclude => "目标地址在这些网段内的流量不经过虚拟网卡，与配置中的排除网段合并",
            Item::TunDnsMode => "虚拟网卡处理 DNS 的方式",
        }
    }

    pub fn icon(self) -> AppIcon {
        match self {
            Item::TunDnsMode => AppIcon::Globe,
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
                    field.apply(preset, o).expect("a valid preset");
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
                assert!(choice.options.iter().any(|(value, _)| *value == choice.preset), "{item:?}");
            }
        }
    }
}

use std::collections::{BTreeMap, BTreeSet};

use crate::core::groups::GroupOrder;
use crate::core::{Grade, Item, Snapshot, Traffic};
use crate::format;
use crate::paths::InterfaceAddress;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Card { Upload, Download, ServiceStatus, Groups, Lan, System, Profile, Top }

pub const GAP: f32 = 14.0;
pub const WIDE: f32 = 780.0;
pub const STACKED_GROUPS: f32 = 102.0;

const SERVICE_PAIR: f32 = 290.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ServiceGrid {
    pub columns: usize,
    pub rows: usize,
    pub width: f32,
}

pub fn service_grid(snapshot: &Snapshot, traffic: Option<&Traffic>, profile: bool, width: f32) -> ServiceGrid {
    let card = rows(snapshot, traffic, profile, width).iter().find_map(|row| {
        let index = row.columns.iter().position(|(cards, _)| cards.contains(&Card::ServiceStatus))?;
        Some(row.widths(width)[index])
    }).unwrap_or(width);
    ServiceGrid { columns: if card >= SERVICE_PAIR { 2 } else { 1 }, rows: if width >= WIDE { 2 } else { 1 }, width: card }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub height: f32,
    pub columns: Vec<(Vec<Card>, usize)>,
}

impl Row {
    pub fn widths(&self, width: f32) -> Vec<f32> {
        let spans: usize = self.columns.iter().map(|(_, span)| span).sum();
        let track = (width - GAP * spans.saturating_sub(1) as f32).max(0.0) / spans.max(1) as f32;
        self.columns.iter().map(|&(_, span)| track * span as f32 + GAP * (span - 1) as f32).collect()
    }
}

pub fn rows(snapshot: &Snapshot, traffic: Option<&Traffic>, profile: bool, width: f32) -> Vec<Row> {
    let wide = width >= WIDE;
    let stacked = !wide && !snapshot.groups.is_empty();
    let row = |height: f32, columns: &[(&[Card], usize)]| Row {
        height,
        columns: columns
            .iter()
            .map(|&(cards, span)| (cards.iter().copied().filter(|&card| available(card, snapshot, traffic.is_some(), profile)).collect::<Vec<_>>(), span))
            .filter(|(cards, _)| !cards.is_empty())
            .collect(),
    };
    let groups: &[Card] = if wide { &[Card::Groups] } else { &[] };
    let (services, narrow_services): (&[Card], &[Card]) = if wide { (&[Card::ServiceStatus], &[]) } else { (&[], &[Card::ServiceStatus]) };
    let side: &[Card] = if stacked { &[Card::Groups, Card::Top] } else { &[Card::Top] };
    [
        row(if wide { 184.0 } else { 168.0 }, &[(&[Card::Upload], 1), (&[Card::Download], 1), (services, if snapshot.groups.is_empty() { 2 } else { 1 }), (groups, 1)]),
        row(112.0, &[(narrow_services, 1)]),
        row(114.0, &[(&[Card::Lan], 1), (&[Card::System], 1)]),
        row(if stacked { 288.0 } else { 276.0 }, &[(&[Card::Profile], 1), (side, 1)]),
    ]
    .into_iter()
    .filter(|row| !row.columns.is_empty())
    .collect()
}

fn available(card: Card, snapshot: &Snapshot, traffic: bool, profile: bool) -> bool {
    match card {
        Card::Groups => !snapshot.groups.is_empty(),
        Card::Profile => profile,
        Card::Upload | Card::Download => traffic,
        Card::ServiceStatus | Card::Lan | Card::System | Card::Top => true,
    }
}

pub fn layered(snapshot: &Snapshot) -> bool {
    !snapshot.providers.is_empty()
}

pub fn shown_lan_address<'a>(addresses: &'a [InterfaceAddress], picked: Option<&str>) -> Option<&'a InterfaceAddress> {
    picked.and_then(|ip| addresses.iter().find(|address| address.ip.to_string() == ip)).or(addresses.first())
}

pub fn fit(space: f32, row: f32, gap: f32) -> (usize, f32) {
    let count = ((space + gap) / (row + gap)).floor().max(1.0) as usize;
    let height = ((space - gap * (count - 1) as f32) / count as f32).max(0.0);
    (count, height)
}

pub fn protocol_summary<'a>(nodes: impl IntoIterator<Item = &'a Item>) -> String {
    let kinds: BTreeSet<&str> = nodes.into_iter().map(|n| n.kind.as_str()).collect();
    match kinds.len() {
        0 => String::new(),
        1 => format::outbound_kind(kinds.iter().next().copied().unwrap_or_default()),
        n => format!("{n} 种协议"),
    }
}

pub const OTHER_PROTOCOLS: &str = "其他";

pub fn protocol_counts<'a>(nodes: impl IntoIterator<Item = &'a Item>) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for node in nodes {
        *counts.entry(format::outbound_kind(&node.kind)).or_default() += 1;
    }
    let mut counts: Vec<(String, usize)> = counts.into_iter().collect();
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    if counts.len() > 4 {
        let rest = counts.split_off(3).into_iter().map(|(_, n)| n).sum();
        counts.push((OTHER_PROTOCOLS.into(), rest));
    }
    counts
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DelaySpread {
    pub good: usize,
    pub fair: usize,
    pub bad: usize,
    pub missing: usize,
    pub median: Option<u32>,
}

impl DelaySpread {
    pub fn measured(&self) -> usize {
        self.good + self.fair + self.bad
    }
}

pub fn delay_spread<'a>(nodes: impl IntoIterator<Item = &'a Item>) -> DelaySpread {
    let mut spread = DelaySpread::default();
    let mut delays = Vec::new();
    for node in nodes {
        match node.delay {
            Some(ms) => {
                delays.push(ms);
                match Grade::of_delay(ms) {
                    Grade::Good => spread.good += 1,
                    Grade::Fair => spread.fair += 1,
                    Grade::Bad => spread.bad += 1,
                }
            }
            None => spread.missing += 1,
        }
    }
    delays.sort_unstable();
    spread.median = delays.get(delays.len().saturating_sub(1) / 2).copied();
    spread
}

pub fn filter_nodes<'a>(nodes: &[&'a Item], query: &str, order: GroupOrder) -> Vec<&'a Item> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut kept: Vec<&'a Item> = nodes
        .iter()
        .copied()
        .filter(|node| {
            let tag = node.tag.to_lowercase();
            let kind = node.kind.to_lowercase();
            let shown_kind = format::outbound_kind(&node.kind).to_lowercase();
            terms.iter().all(|term| tag.contains(term) || kind.contains(term) || shown_kind.contains(term))
        })
        .collect();
    if order == GroupOrder::Delay {
        kept.sort_by_key(|node| (node.delay.is_none(), node.delay.unwrap_or(u32::MAX)));
    }
    kept
}

pub fn source_test_key(provider: Option<&str>) -> String {
    match provider {
        Some(tag) => format!("\u{0}provider:{tag}"),
        None => "\u{0}static".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Card::*, *};

    fn columns(row: &Row) -> Vec<Vec<Card>> {
        row.columns.iter().map(|(cards, _)| cards.clone()).collect()
    }

    fn node(tag: &str, kind: &str) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay: None }
    }

    fn timed(tag: &str, kind: &str, delay: Option<u32>) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay }
    }

    fn with_groups() -> Snapshot {
        use crate::core::Group;
        Snapshot {
            groups: vec![Group { tag: "proxy".into(), kind: "selector".into(), selectable: true, selected: "node".into(), items: Vec::new() }],
            outbounds: vec![node("node", "vless")],
            ..Default::default()
        }
    }

    #[test]
    fn a_wide_dashboard_puts_rates_services_and_groups_in_one_row() {
        let rows = rows(&with_groups(), Some(&Traffic::default()), true, 900.0);
        assert_eq!(rows.iter().map(columns).collect::<Vec<_>>(), [
            vec![vec![Upload], vec![Download], vec![ServiceStatus], vec![Groups]],
            vec![vec![Lan], vec![System]],
            vec![vec![Profile], vec![Top]],
        ]);
        assert_eq!(rows.iter().map(|r| r.height).collect::<Vec<_>>(), [184.0, 114.0, 276.0]);
        assert!((rows[0].widths(900.0).iter().sum::<f32>() + 3.0 * GAP - 900.0).abs() < 0.01);
    }

    #[test]
    fn every_split_row_shares_the_middle_gap() {
        for snapshot in [with_groups(), Snapshot::default()] {
            for width in [680.0, WIDE, 900.0, 1508.0] {
                let rows = rows(&snapshot, Some(&Traffic::default()), true, width);
                for row in rows.iter().filter(|row| row.columns.len() > 1) {
                    let mut edge = 0.0;
                    let ends: Vec<f32> = row.widths(width).iter().map(|w| { edge += w + GAP; edge - GAP }).collect();
                    assert!(ends.iter().any(|end| (end - (width - GAP) / 2.0).abs() < 0.01), "{width}: {ends:?}");
                }
            }
        }
    }

    #[test]
    fn a_narrow_dashboard_stacks_groups_over_the_ranking() {
        let rows = rows(&with_groups(), Some(&Traffic::default()), true, WIDE - 1.0);
        assert_eq!(rows.iter().map(columns).collect::<Vec<_>>(), [
            vec![vec![Upload], vec![Download]],
            vec![vec![ServiceStatus]],
            vec![vec![Lan], vec![System]],
            vec![vec![Profile], vec![Groups, Top]],
        ]);
        assert_eq!(rows.iter().map(|r| r.height).collect::<Vec<_>>(), [168.0, 112.0, 114.0, 288.0]);
    }

    #[test]
    fn the_service_grid_pairs_columns_only_when_its_card_is_wide_enough() {
        let traffic = Some(&Traffic::default());
        let grid = |snapshot: &Snapshot, width| {
            let grid = service_grid(snapshot, traffic, true, width);
            (grid.columns, grid.rows)
        };
        assert_eq!(grid(&with_groups(), WIDE - 1.0), (2, 1));
        assert_eq!(grid(&with_groups(), WIDE), (1, 2));
        assert_eq!(grid(&with_groups(), 988.0), (1, 2));
        assert_eq!(grid(&Snapshot::default(), WIDE), (2, 2));
        assert_eq!(grid(&with_groups(), 1508.0), (2, 2));
    }

    #[test]
    fn a_card_without_data_leaves_its_row_to_the_others() {
        let rows = rows(&Snapshot::default(), None, false, 900.0);
        assert_eq!(rows.iter().map(columns).collect::<Vec<_>>(), [vec![vec![ServiceStatus]], vec![vec![Lan], vec![System]], vec![vec![Top]]]);
        assert_eq!(rows[2].widths(900.0), [900.0]);
        let rates = super::rows(&Snapshot::default(), Some(&Traffic::default()), true, 900.0);
        assert_eq!(columns(&rates[0]), [vec![Upload], vec![Download], vec![ServiceStatus]]);
        assert_eq!(rates[2].height, 276.0);
    }

    #[test]
    fn the_profile_card_is_layered_with_providers() {
        use crate::core::Provider;
        let mut snapshot = Snapshot::default();
        assert!(!layered(&snapshot));
        snapshot.providers.push(Provider { tag: "a".into(), updated_at: None, updating: false, error: None, subscription: None, items: Vec::new() });
        assert!(layered(&snapshot));
    }

    #[test]
    fn the_lan_address_shown_is_the_picked_one_else_the_first() {
        let address = |name: &str, ip: &str| InterfaceAddress { name: name.into(), ip: ip.parse().unwrap() };
        let addresses = [address("Wi-Fi", "192.168.1.23"), address("Wi-Fi", "192.168.1.24"), address("vnic0", "10.211.55.2")];
        assert_eq!(shown_lan_address(&addresses, None), Some(&addresses[0]));
        assert_eq!(shown_lan_address(&addresses, Some("192.168.1.24")), Some(&addresses[1]));
        assert_eq!(shown_lan_address(&addresses, Some("10.211.55.2")), Some(&addresses[2]));
        assert_eq!(shown_lan_address(&addresses, Some("192.168.1.99")), Some(&addresses[0]));
        assert_eq!(shown_lan_address(&[], Some("10.211.55.2")), None);
    }

    #[test]
    fn fit_fills_the_space_exactly() {
        assert_eq!(fit(164.0, 28.0, 6.0), (5, 28.0));
        assert_eq!(fit(194.0, 28.0, 6.0), (5, 34.0));
        assert_eq!(fit(198.0, 28.0, 6.0), (6, 28.0));
        assert_eq!(fit(10.0, 28.0, 6.0), (1, 10.0));
    }

    #[test]
    fn protocol_summary_names_one_kind_or_counts_distinct_kinds() {
        assert_eq!(protocol_summary(&[] as &[Item]), "");
        assert_eq!(protocol_summary(&[node("a", "socks"), node("b", "socks")]), "SOCKS");
        assert_eq!(protocol_summary(&[node("a", "vless"), node("b", "hysteria2"), node("c", "vless")]), "2 种协议");
    }

    #[test]
    fn protocol_counts_rank_kinds_by_count_and_fold_the_tail() {
        assert_eq!(protocol_counts(&[] as &[Item]), []);
        let few = [node("a", "vless"), node("b", "shadowsocks"), node("c", "vless")];
        assert_eq!(protocol_counts(&few), [("VLESS".to_owned(), 2), ("Shadowsocks".to_owned(), 1)]);

        let kinds = ["vless", "vless", "vless", "trojan", "trojan", "hysteria2", "socks", "http"];
        let many: Vec<Item> = kinds.iter().enumerate().map(|(i, kind)| node(&i.to_string(), kind)).collect();
        let counts = protocol_counts(&many);
        assert_eq!(counts.len(), 4);
        assert_eq!(counts[..2], [("VLESS".to_owned(), 3), ("Trojan".to_owned(), 2)]);
        assert_eq!(counts[3], (OTHER_PROTOCOLS.to_owned(), 2));
        assert_eq!(counts.iter().map(|(_, n)| n).sum::<usize>(), many.len());

        let four = [node("a", "vless"), node("b", "trojan"), node("c", "socks"), node("d", "http")];
        assert_eq!(protocol_counts(&four).len(), 4);
        assert!(protocol_counts(&four).iter().all(|(name, _)| name != OTHER_PROTOCOLS));
    }

    #[test]
    fn dozens_of_protocols_keep_the_full_summary_and_every_node() {
        let mut nodes = Vec::new();
        for i in 0..40 {
            for j in 0..=i {
                nodes.push(node(&format!("{i}-{j}"), &format!("kind-{i}")));
            }
        }
        assert_eq!(protocol_summary(&nodes), "40 种协议");
        assert_eq!(protocol_counts(&nodes), [
            ("Kind-39".into(), 40), ("Kind-38".into(), 39), ("Kind-37".into(), 38), (OTHER_PROTOCOLS.into(), 703),
        ]);
    }

    #[test]
    fn delay_spread_grades_measured_nodes_and_counts_the_rest_as_missing() {
        assert_eq!(delay_spread(&[] as &[Item]), DelaySpread::default());
        let nodes = [
            timed("a", "vless", Some(120)),
            timed("b", "vless", Some(799)),
            timed("c", "vless", Some(800)),
            timed("d", "vless", Some(1500)),
            timed("e", "vless", None),
        ];
        let spread = delay_spread(&nodes);
        assert_eq!((spread.good, spread.fair, spread.bad, spread.missing), (2, 1, 1, 1));
        assert_eq!(spread.measured(), 4);
        assert_eq!(spread.median, Some(799));
        assert_eq!(delay_spread(&nodes[..3]).median, Some(799));
        assert_eq!(delay_spread(&nodes[4..]).median, None);
    }

    #[test]
    fn filter_nodes_matches_every_term_and_sorts_untested_last() {
        let nodes = [
            timed("HK 01", "vless", Some(300)),
            timed("JP 02", "hysteria2", None),
            timed("HK 03", "trojan", Some(90)),
            timed("US 04", "shadowsocks", Some(900)),
        ];
        let all: Vec<&Item> = nodes.iter().collect();
        let tags = |items: Vec<&Item>| items.into_iter().map(|i| i.tag.clone()).collect::<Vec<_>>();
        assert_eq!(tags(filter_nodes(&all, "", GroupOrder::Default)), ["HK 01", "JP 02", "HK 03", "US 04"]);
        assert_eq!(tags(filter_nodes(&all, "", GroupOrder::Delay)), ["HK 03", "HK 01", "US 04", "JP 02"]);
        assert_eq!(tags(filter_nodes(&all, "hk TROJAN", GroupOrder::Default)), ["HK 03"]);
        assert_eq!(tags(filter_nodes(&all, "Hysteria", GroupOrder::Default)), ["JP 02"]);
        assert!(filter_nodes(&all, "SG", GroupOrder::Default).is_empty());
    }

    #[test]
    fn source_test_keys_do_not_collide_with_tags() {
        assert_ne!(source_test_key(Some("static")), source_test_key(None));
        assert_ne!(source_test_key(Some("HK")), "HK");
        assert_ne!(source_test_key(None), crate::core::groups::ALL_GROUPS_TEST);
    }
}

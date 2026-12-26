use std::collections::{BTreeMap, BTreeSet};

use crate::core::groups::GroupOrder;
use crate::core::{Grade, Group, Item};
use crate::format;
use crate::paths::InterfaceAddress;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card { Traffic, Activity, Groups, Top, Services, Profile, Lan, Memory }

pub const GAP: f32 = 12.0;
pub const WIDE: f32 = 960.0;
pub const CARD_PAD: f32 = 16.0;
pub const CARD_HEADER: f32 = 24.0;
pub const CARD_GAP: f32 = 8.0;
pub const WIDE_HEIGHT: f32 = LEAD + MIDDLE + FACTS + 2.0 * GAP;

pub const GROUP_SLOTS: usize = 3;

pub type GroupSlots = [Option<String>; GROUP_SLOTS];

const LEAD: f32 = 232.0;
const MIDDLE: f32 = 204.0;
const FACTS: f32 = 160.0;
const LAMP_ROW: f32 = 600.0;

type Line = (f32, &'static [(Card, usize)]);

const WIDE_LINES: &[Line] = &[
    (LEAD, &[(Card::Top, 1), (Card::Activity, 1)]),
    (MIDDLE, &[(Card::Groups, 1), (Card::Traffic, 1), (Card::Services, 1)]),
    (FACTS, &[(Card::Profile, 2), (Card::Lan, 1), (Card::Memory, 1)]),
];
const NARROW_LINES: &[Line] = &[
    (LEAD, &[(Card::Top, 1), (Card::Activity, 1)]),
    (MIDDLE, &[(Card::Groups, 1), (Card::Traffic, 1)]),
    (MIDDLE, &[(Card::Services, 1), (Card::Memory, 1)]),
    (FACTS, &[(Card::Profile, 1), (Card::Lan, 1)]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub traffic: bool,
    pub groups: bool,
    pub profile: bool,
    pub lan: bool,
}

impl Shown {
    fn has(self, card: Card) -> bool {
        match card {
            Card::Traffic => self.traffic,
            Card::Groups => self.groups,
            Card::Profile => self.profile,
            Card::Lan => self.lan,
            Card::Activity | Card::Top | Card::Services | Card::Memory => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub height: f32,
    pub cards: Vec<(Card, usize)>,
}

impl Row {
    pub fn widths(&self, width: f32) -> Vec<f32> {
        let spans: usize = self.cards.iter().map(|(_, span)| span).sum();
        let track = (width - GAP * spans.saturating_sub(1) as f32).max(0.0) / spans.max(1) as f32;
        self.cards.iter().map(|&(_, span)| track * span as f32 + GAP * (span - 1) as f32).collect()
    }
}

pub fn rows(shown: Shown, width: f32, height: f32) -> Vec<Row> {
    let lines = if width >= WIDE { WIDE_LINES } else { NARROW_LINES };
    let mut rows: Vec<Row> = lines
        .iter()
        .map(|&(height, cards)| Row { height, cards: cards.iter().copied().filter(|&(card, _)| shown.has(card)).collect() })
        .filter(|row| !row.cards.is_empty())
        .collect();
    let least = rows.iter().map(|row| row.height).sum::<f32>() + GAP * (rows.len() - 1) as f32;
    let spare = (height - least).max(0.0);
    let growing = rows.iter().map(|row| row.height).filter(|&height| height > FACTS).sum::<f32>();
    for row in rows.iter_mut().filter(|row| row.height > FACTS) {
        row.height += (spare * row.height / growing).floor();
    }
    rows
}

pub fn lamp_columns(count: usize, width: f32) -> usize {
    if width >= LAMP_ROW {
        return count.clamp(1, 6);
    }
    match count {
        0 | 1 => 1,
        2 | 4 => 2,
        3 | 5 | 6 | 9 => 3,
        _ => 4,
    }
}

pub fn slot_groups<'a>(groups: &'a [Group], chosen: &GroupSlots) -> [Option<&'a Group>; GROUP_SLOTS] {
    let mut shown = chosen.each_ref().map(|tag| groups.iter().find(|group| Some(&group.tag) == tag.as_ref()));
    for slot in 0..GROUP_SLOTS {
        if shown[slot].is_none() {
            let free = |group: &&Group| !shown.iter().flatten().any(|other| other.tag == group.tag);
            shown[slot] = groups.get(slot).filter(free).or_else(|| groups.iter().find(free));
        }
    }
    shown
}

pub fn assign_slot(chosen: &mut GroupSlots, slot: usize, tag: &str, groups: &[Group]) {
    let shown = slot_groups(groups, chosen).map(|group| group.map(|group| group.tag.clone()));
    if let Some(other) = shown.iter().position(|shown| shown.as_deref() == Some(tag)) {
        chosen[other] = shown[slot].clone();
    }
    chosen[slot] = Some(tag.to_owned());
}

pub fn fit(space: f32, row: f32) -> (usize, f32) {
    let count = (space / row).floor().max(1.0) as usize;
    (count, space.max(0.0) / count as f32)
}

pub fn shown_lan_address<'a>(addresses: &'a [InterfaceAddress], picked: Option<&str>) -> Option<&'a InterfaceAddress> {
    picked.and_then(|ip| addresses.iter().find(|address| address.ip.to_string() == ip)).or(addresses.first())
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
    counts
}

pub fn fold_protocols(mut counts: Vec<(String, usize)>, limit: usize) -> Vec<(String, usize)> {
    if counts.len() > limit {
        let rest = counts.split_off(limit.saturating_sub(1)).into_iter().map(|(_, n)| n).sum();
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

    fn node(tag: &str, kind: &str) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay: None }
    }

    fn timed(tag: &str, kind: &str, delay: Option<u32>) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay }
    }

    const ALL: super::Shown = super::Shown { traffic: true, groups: true, profile: true, lan: true };

    fn cards(row: &Row) -> Vec<Card> {
        row.cards.iter().map(|&(card, _)| card).collect()
    }

    fn total(rows: &[Row]) -> f32 {
        rows.iter().map(|row| row.height).sum::<f32>() + GAP * (rows.len() - 1) as f32
    }

    #[test]
    fn a_wide_dashboard_takes_three_rows() {
        let rows = rows(ALL, 1068.0, WIDE_HEIGHT);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [vec![Top, Activity], vec![Groups, Traffic, Services], vec![Profile, Lan, Memory]]);
        assert_eq!(total(&rows), WIDE_HEIGHT);
        assert_eq!(rows[2].widths(1068.0), [528.0, 258.0, 258.0]);
    }

    #[test]
    fn a_narrow_dashboard_pairs_every_card() {
        let rows = rows(ALL, WIDE - 1.0, 0.0);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [vec![Top, Activity], vec![Groups, Traffic], vec![Services, Memory], vec![Profile, Lan]]);
    }

    #[test]
    fn every_row_fills_the_width() {
        for shown in [ALL, super::Shown { traffic: false, groups: false, profile: false, lan: false }] {
            for width in [668.0, WIDE - 1.0, WIDE, 1068.0, 1508.0] {
                for row in rows(shown, width, 0.0) {
                    let widths = row.widths(width);
                    assert!((widths.iter().sum::<f32>() + GAP * (widths.len() - 1) as f32 - width).abs() < 0.01, "{width}: {widths:?}");
                }
            }
        }
    }

    #[test]
    fn a_taller_window_leaves_the_fact_rows_as_they_are() {
        for (width, facts) in [(668.0, 3), (1068.0, 2)] {
            let least = rows(ALL, width, 0.0);
            let tall = rows(ALL, width, total(&least) + 300.0);
            assert!((total(&tall) - total(&least) - 300.0).abs() <= 2.0, "{width}");
            assert!(tall[0].height > least[0].height && tall[1].height > least[1].height, "{width}");
            assert_eq!(tall[facts..], least[facts..], "{width}");
        }
    }

    #[test]
    fn a_card_without_data_leaves_its_row_to_the_others() {
        let rows = rows(super::Shown { traffic: false, groups: false, profile: false, lan: true }, 1068.0, 0.0);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [vec![Top, Activity], vec![Services], vec![Lan, Memory]]);
        assert_eq!(rows[1].widths(1068.0), [1068.0]);
    }

    #[test]
    fn a_row_without_cards_takes_no_space() {
        let shown = super::Shown { traffic: false, groups: false, profile: true, lan: true };
        let rows = rows(shown, WIDE - 1.0, 1000.0);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [vec![Top, Activity], vec![Services, Memory], vec![Profile, Lan]]);
        assert!((total(&rows) - 1000.0).abs() <= 1.0);
    }

    #[test]
    fn a_lamp_panel_fills_at_most_three_lines_of_a_card() {
        for count in 1..=11_usize {
            let columns = lamp_columns(count, 350.0);
            assert!(count.next_multiple_of(columns) - count <= 2, "{count}");
            assert!(count.div_ceil(columns) <= 3, "{count}");
        }
        assert_eq!(lamp_columns(11, 1068.0), 6);
        assert_eq!(lamp_columns(3, 1068.0), 3);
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

    fn groups(tags: &str) -> Vec<Group> {
        tags.chars().map(|tag| Group { tag: tag.into(), kind: "selector".into(), selectable: true, selected: String::new(), items: Vec::new() }).collect()
    }

    fn slots(tags: &str, chosen: &GroupSlots) -> String {
        slot_groups(&groups(tags), chosen).map(|group| group.map_or("-", |group| &group.tag).to_owned()).concat()
    }

    #[test]
    fn slots_without_a_choice_show_the_first_groups() {
        assert_eq!(slots("", &GroupSlots::default()), "---");
        assert_eq!(slots("ab", &GroupSlots::default()), "ab-");
        assert_eq!(slots("abcde", &GroupSlots::default()), "abc");
        assert_eq!(slots("abcde", &[None, Some("gone".into()), Some("a".into())]), "bca");
    }

    #[test]
    fn a_slot_changes_alone_and_trades_places_with_a_group_already_shown() {
        let mut chosen = GroupSlots::default();
        let mut assign = |slot, tag: &str| {
            assign_slot(&mut chosen, slot, tag, &groups("abcde"));
            slots("abcde", &chosen)
        };
        assert_eq!(assign(1, "e"), "aec");
        assert_eq!(assign(0, "c"), "cea");
        assert_eq!(assign(0, "c"), "cea");
        assert_eq!(assign(2, "e"), "cae");
        assert_eq!(assign(2, "b"), "cab");
        assert_eq!(slots("bx", &chosen), "x-b");
    }

    #[test]
    fn fit_fills_the_space_exactly() {
        assert_eq!(fit(140.0, 34.0), (4, 35.0));
        assert_eq!(fit(170.0, 34.0), (5, 34.0));
        assert_eq!(fit(10.0, 34.0), (1, 10.0));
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
        assert_eq!(fold_protocols(protocol_counts(&few), 4), [("VLESS".to_owned(), 2), ("Shadowsocks".to_owned(), 1)]);

        let kinds = ["vless", "vless", "vless", "trojan", "trojan", "hysteria2", "socks", "http"];
        let many: Vec<Item> = kinds.iter().enumerate().map(|(i, kind)| node(&i.to_string(), kind)).collect();
        let counts = fold_protocols(protocol_counts(&many), 4);
        assert_eq!(counts.len(), 4);
        assert_eq!(counts[..2], [("VLESS".to_owned(), 3), ("Trojan".to_owned(), 2)]);
        assert_eq!(counts[3], (OTHER_PROTOCOLS.to_owned(), 2));
        assert_eq!(counts.iter().map(|(_, n)| n).sum::<usize>(), many.len());

        assert_eq!(fold_protocols(protocol_counts(&many), 2), [("VLESS".to_owned(), 3), (OTHER_PROTOCOLS.to_owned(), 5)]);

        let four = [node("a", "vless"), node("b", "trojan"), node("c", "socks"), node("d", "http")];
        assert_eq!(fold_protocols(protocol_counts(&four), 4).len(), 4);
        assert!(fold_protocols(protocol_counts(&four), 4).iter().all(|(name, _)| name != OTHER_PROTOCOLS));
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
        assert_eq!(fold_protocols(protocol_counts(&nodes), 4), [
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

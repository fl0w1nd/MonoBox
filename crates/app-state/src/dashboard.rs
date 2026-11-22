//! Dashboard cards and the rows they are preset in.

use std::collections::BTreeSet;

use crate::core::{Item, Snapshot};
use crate::subscription::{Standing, SubscriptionInfo};
use crate::format;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Card { Upload, Download, Groups, Lan, System, Mode, Profile, Top }

/// Between cards, across and down.
pub const GAP: f32 = 16.0;

/// A row of the overview: its height, and its cards in order, each with its share of the width.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub height: f32,
    pub cards: Vec<(Card, f32)>,
}

impl Row {
    /// Each card's width across `width`, [`GAP`] apart.
    pub fn widths(&self, width: f32) -> Vec<f32> {
        let shares: f32 = self.cards.iter().map(|(_, share)| share).sum();
        let space = (width - GAP * self.cards.len().saturating_sub(1) as f32).max(0.0);
        self.cards.iter().map(|(_, share)| space * share / shares).collect()
    }
}

/// The overview's rows: the traffic and the groups; LAN access, the system and the mode; the
/// profile with its node sources, and the ranking. Each row has a fixed height and its cards fixed
/// shares; a card without anything to show leaves its row, and the others share its width.
pub fn rows(snapshot: &Snapshot, profile: bool) -> Vec<Row> {
    let row = |height: f32, cards: &[(Card, f32)]| Row {
        height,
        cards: cards.iter().copied().filter(|(card, _)| available(*card, snapshot, profile)).collect(),
    };
    [
        row(192.0, &[(Card::Upload, 1.0), (Card::Download, 1.0), (Card::Groups, 1.0)]),
        row(132.0, &[(Card::Lan, 1.0), (Card::System, 1.0), (Card::Mode, 1.0)]),
        row(312.0, &[(Card::Profile, 1.0), (Card::Top, 1.0)]),
    ]
    .into_iter()
    .filter(|row| !row.cards.is_empty())
    .collect()
}

/// Whether `card` has anything to show: the mode card needs routing modes, the groups card proxy
/// groups, the profile card a selected profile (`profile`).
fn available(card: Card, snapshot: &Snapshot, profile: bool) -> bool {
    match card {
        Card::Mode => snapshot.modes.is_some(),
        Card::Groups => !snapshot.groups.is_empty(),
        Card::Profile => profile,
        Card::Upload | Card::Download | Card::Lan | Card::System | Card::Top => true,
    }
}

/// Whether the profile card has a level of node sources under the profile: when the core runs
/// providers. Without, the profile's own nodes sit directly under it.
pub fn layered(snapshot: &Snapshot) -> bool {
    !snapshot.providers.is_empty()
}

/// Where other devices reach the local proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanAddress {
    /// The core that will listen is not up yet.
    Pending,
    /// It listens on the LAN, at this address.
    Lan(String),
    /// It listens on the LAN, and this computer has no LAN address.
    NoAddress,
    /// It listens on this computer only, at this address.
    LocalOnly(String),
}

/// The local proxy's address as the LAN sees it, from whether it listens there (`lan`, None while
/// that is not known), this computer's LAN address and the port.
pub fn lan_address(lan: Option<bool>, ip: Option<std::net::IpAddr>, port: u16) -> LanAddress {
    match (lan, ip) {
        (None, _) => LanAddress::Pending,
        (Some(false), _) => LanAddress::LocalOnly(format!("127.0.0.1:{port}")),
        (Some(true), Some(ip)) => LanAddress::Lan(std::net::SocketAddr::new(ip, port).to_string()),
        (Some(true), None) => LanAddress::NoAddress,
    }
}

/// Whether the running core's proxy inbound listens on the LAN, from the core state and the
/// overrides it was started with: known while it is up, also while a replacement is checked; not
/// while a core starts or the running one is replaced.
pub fn proxy_listens_on_lan(state: Option<helper_api::proto::CoreState>, running: Option<&helper_api::proto::Overrides>) -> Option<bool> {
    use helper_api::proto::CoreState;
    running.filter(|_| matches!(state, Some(CoreState::Running | CoreState::CheckingConfig))).map(|overrides| overrides.allow_lan)
}

/// How many rows at least `row` high fit `space` `gap` apart, and the height that makes them fill
/// it exactly.
pub fn fit(space: f32, row: f32, gap: f32) -> (usize, f32) {
    let count = ((space + gap) / (row + gap)).floor().max(1.0) as usize;
    let height = ((space - gap * (count - 1) as f32) / count as f32).max(0.0);
    (count, height)
}

/// Counts of nodes with good (`< 800 ms`), fair (`800..1500 ms`), poor (`>= 1500 ms`) and
/// missing (`None`) delays.
pub fn delay_counts<'a>(nodes: impl IntoIterator<Item = &'a Item>) -> [usize; 4] {
    let mut delay_bucket_counts = [0usize; 4];
    for node in nodes {
        delay_bucket_counts[match node.delay {
            Some(0..800) => 0,
            Some(800..1500) => 1,
            Some(_) => 2,
            None => 3,
        }] += 1;
    }
    delay_bucket_counts
}

/// Orders `nodes` by ascending delay when any node has one, keeping untested nodes last and
/// breaking ties by original order.
pub fn ordered_nodes<'a>(nodes: impl IntoIterator<Item = &'a Item>) -> Vec<&'a Item> {
    let mut indexed: Vec<(usize, &'a Item)> = nodes.into_iter().enumerate().collect();
    if indexed.iter().any(|(_, n)| n.delay.is_some()) {
        indexed.sort_by_key(|&(ix, n)| (n.delay.is_none(), n.delay.unwrap_or(u32::MAX), ix));
    }
    indexed.into_iter().map(|(_, n)| n).collect()
}

fn is_prefix_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '/' | '-' | '_' | ':' | '|' | '·')
}

/// Byte length of the leading `source` prefix plus trailing separators in `tag`, when `tag` begins
/// with `source`, a separator immediately follows, and a non-empty suffix remains.
pub fn split_prefix(source: &str, tag: &str) -> Option<usize> {
    if source.is_empty() {
        return None;
    }
    let rest = tag.strip_prefix(source)?;
    let first = rest.chars().next()?;
    if !is_prefix_separator(first) {
        return None;
    }
    let trimmed = rest.trim_start_matches(is_prefix_separator);
    if trimmed.is_empty() {
        return None;
    }
    Some(tag.len() - trimmed.len())
}

/// Display summary of the distinct outbound protocols among `nodes`.
pub fn protocol_summary<'a>(nodes: impl IntoIterator<Item = &'a Item>) -> String {
    let kinds: BTreeSet<&str> = nodes.into_iter().map(|n| n.kind.as_str()).collect();
    match kinds.len() {
        0 => String::new(),
        1 => format::outbound_kind(kinds.iter().next().copied().unwrap_or_default()),
        n => format!("{n} 种协议"),
    }
}

/// One of the two summary tiles of a node source on the profile card.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceFact {
    /// Traffic against a known total, with a fill bar (`0.0..=1.0`) and standing.
    Quota {
        used_percent: u32,
        value: String,
        fraction: f32,
        standing: Standing,
    },
    /// Cumulative traffic when the subscription reports usage without a total (`total == 0`).
    UsedTraffic {
        value: String,
    },
    /// Expiry date (`YYYY-MM-DD`) and remaining days (`剩余 N 天` or `已到期`).
    Expiry {
        date: String,
        value: String,
        standing: Standing,
    },
    /// Total node count, paired with a protocol note or the lowest delay.
    Scale {
        protocol_note: String,
        lowest_note: Option<u32>,
        count: usize,
    },
    /// Lowest delay across multiple nodes (`最低延迟`), or the single node's delay (`当前延迟`).
    Delay {
        label: &'static str,
        reachable: Option<(usize, usize)>,
        untested_note: bool,
        lowest: Option<u32>,
    },
}

/// Summary of a provider or the profile's own nodes for the profile card.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceSummary {
    pub facts: [SourceFact; 2],
    /// Shown on the left of the spectrum bar when both top tiles hold subscription facts.
    pub spectrum_count: Option<usize>,
    /// Shown on the right of the spectrum bar when `spectrum_count` is present and tested.
    pub spectrum_lowest: Option<u32>,
    pub delay_bucket_counts: [usize; 4],
}

/// Builds the two top tiles and spectrum bar summary for a source. Missing traffic or expiry
/// slots are filled by node scale and delay so the card keeps a constant two-tile header band.
pub fn summarize_source(subscription: Option<&SubscriptionInfo>, nodes: &[&Item], now_ms: i64) -> SourceSummary {
    let total_nodes = nodes.len();
    let delay_bucket_counts = delay_counts(nodes.iter().copied());
    let lowest = nodes.iter().filter_map(|n| n.delay).min();
    let reachable = total_nodes - delay_bucket_counts[3];
    let protocols = protocol_summary(nodes.iter().copied());

    let traffic = subscription.and_then(|sub| {
        if let Some(fraction) = sub.fraction() {
            Some(SourceFact::Quota {
                used_percent: (fraction * 100.0).round() as u32,
                value: format::quota(sub.used(), sub.quota_bytes),
                fraction,
                standing: sub.traffic_standing(),
            })
        } else if sub.used() > 0 {
            Some(SourceFact::UsedTraffic { value: format::bytes(sub.used()) })
        } else {
            None
        }
    });

    let expiry = subscription.and_then(|sub| {
        let at = sub.expire_time_ms?;
        let value = match format::days_left(now_ms, at) {
            0 => "已到期".into(),
            days => format!("剩余 {days} 天"),
        };
        Some(SourceFact::Expiry {
            date: format::date(at),
            value,
            standing: sub.expiry_standing(now_ms),
        })
    });

    let scale_with_delay = || SourceFact::Scale {
        protocol_note: if lowest.is_none() && total_nodes > 1 { protocols.clone() } else { String::new() },
        lowest_note: lowest,
        count: total_nodes,
    };

    match (traffic, expiry) {
        (Some(t), Some(e)) => SourceSummary {
            facts: [t, e],
            spectrum_count: Some(total_nodes),
            spectrum_lowest: lowest,
            delay_bucket_counts,
        },
        (Some(t), None) => SourceSummary {
            facts: [t, scale_with_delay()],
            spectrum_count: None,
            spectrum_lowest: None,
            delay_bucket_counts,
        },
        (None, Some(e)) => SourceSummary {
            facts: [scale_with_delay(), e],
            spectrum_count: None,
            spectrum_lowest: None,
            delay_bucket_counts,
        },
        (None, None) => {
            let scale = SourceFact::Scale {
                protocol_note: if total_nodes > 1 { protocols } else { String::new() },
                lowest_note: None,
                count: total_nodes,
            };
            let delay = if total_nodes == 1 {
                SourceFact::Delay {
                    label: "当前延迟",
                    reachable: None,
                    untested_note: lowest.is_none(),
                    lowest,
                }
            } else {
                SourceFact::Delay {
                    label: "最低延迟",
                    reachable: lowest.is_some().then_some((reachable, total_nodes)),
                    untested_note: lowest.is_none() && total_nodes > 0,
                    lowest,
                }
            };
            SourceSummary {
                facts: [scale, delay],
                spectrum_count: None,
                spectrum_lowest: None,
                delay_bucket_counts,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Card::*, *};

    fn cards(row: &Row) -> Vec<Card> {
        row.cards.iter().map(|(card, _)| *card).collect()
    }

    fn node(tag: &str, kind: &str, delay: Option<u32>) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay }
    }

    #[test]
    fn every_card_in_its_preset_row() {
        use crate::core::{Group, Modes};
        let snapshot = Snapshot {
            modes: Some(Modes { list: vec!["rule".into()], current: "rule".into() }),
            groups: vec![Group { tag: "proxy".into(), kind: "selector".into(), selectable: true, selected: "node".into(), items: Vec::new() }],
            outbounds: vec![Item { tag: "node".into(), kind: "vless".into(), delay: None }],
            ..Default::default()
        };
        let rows = rows(&snapshot, true);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [
            vec![Upload, Download, Groups],
            vec![Lan, System, Mode],
            vec![Profile, Top],
        ]);
        assert_eq!(rows.iter().map(|r| r.height).collect::<Vec<_>>(), [192.0, 132.0, 312.0]);
        // Both three-card rows share equal thirds so their vertical gutters line up.
        let thirds = rows[1].widths(824.0);
        assert_eq!(rows[0].widths(824.0), thirds);
        assert!(thirds.iter().all(|w| (w - thirds[0]).abs() < 0.01));
        assert!((thirds.iter().sum::<f32>() + 2.0 * GAP - 824.0).abs() < 0.01);
    }

    #[test]
    fn a_card_without_data_leaves_its_row_to_the_others() {
        let rows = rows(&Snapshot::default(), false);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [vec![Upload, Download], vec![Lan, System], vec![Top]]);
        // Without the mode, LAN access and the system halve their row.
        assert_eq!(rows[1].widths(824.0), [404.0, 404.0]);
        assert_eq!(rows[2].widths(824.0), [824.0]);
    }

    #[test]
    fn the_profile_card_is_layered_with_providers() {
        use crate::core::Provider;
        let mut snapshot = Snapshot::default();
        assert!(!layered(&snapshot));
        snapshot.providers.push(Provider { tag: "a".into(), kind: "remote".into(), updated_at: None, updating: false, error: None, subscription: None, items: Vec::new() });
        assert!(layered(&snapshot));
    }

    #[test]
    fn lan_address_follows_the_listen_and_the_address() {
        let ip = Some(std::net::Ipv4Addr::new(192, 168, 1, 23).into());
        assert_eq!(lan_address(Some(true), ip, 7890), LanAddress::Lan("192.168.1.23:7890".into()));
        assert_eq!(lan_address(Some(true), None, 7890), LanAddress::NoAddress);
        assert_eq!(lan_address(Some(false), ip, 7890), LanAddress::LocalOnly("127.0.0.1:7890".into()));
        assert_eq!(lan_address(None, ip, 7890), LanAddress::Pending);
        let v6 = Some(std::net::Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1).into());
        assert_eq!(lan_address(Some(true), v6, 7890), LanAddress::Lan("[fd00::1]:7890".into()));
    }

    #[test]
    fn the_listen_is_known_only_while_a_core_is_up() {
        use helper_api::proto::{CoreState, Overrides};
        let lan = Overrides { allow_lan: true, ..Default::default() };
        assert_eq!(proxy_listens_on_lan(Some(CoreState::Running), Some(&lan)), Some(true));
        assert_eq!(proxy_listens_on_lan(Some(CoreState::CheckingConfig), Some(&lan)), Some(true));
        assert_eq!(proxy_listens_on_lan(Some(CoreState::CheckingConfig), None), None);
        for state in [CoreState::Starting, CoreState::Replacing, CoreState::Stopped] {
            assert_eq!(proxy_listens_on_lan(Some(state), Some(&lan)), None, "{state:?}");
        }
        assert_eq!(proxy_listens_on_lan(None, Some(&lan)), None);
    }

    #[test]
    fn fit_fills_the_space_exactly() {
        assert_eq!(fit(164.0, 28.0, 6.0), (5, 28.0));
        assert_eq!(fit(194.0, 28.0, 6.0), (5, 34.0));
        assert_eq!(fit(198.0, 28.0, 6.0), (6, 28.0));
        assert_eq!(fit(10.0, 28.0, 6.0), (1, 10.0));
    }

    #[test]
    fn delay_counts_and_ordering_keep_ties_and_untested_last() {
        let items = [
            node("a", "socks", None),
            node("b", "socks", Some(850)),
            node("c", "socks", Some(42)),
            node("d", "socks", Some(42)),
            node("e", "socks", Some(1600)),
        ];
        assert_eq!(delay_counts(&items), [2, 1, 1, 1]);
        let tags: Vec<&str> = ordered_nodes(&items).into_iter().map(|n| n.tag.as_str()).collect();
        assert_eq!(tags, ["c", "d", "b", "e", "a"]);

        let untested = [node("first", "socks", None), node("second", "socks", None)];
        let tags: Vec<&str> = ordered_nodes(&untested).into_iter().map(|n| n.tag.as_str()).collect();
        assert_eq!(tags, ["first", "second"]);
    }

    #[test]
    fn split_prefix_matches_source_name_only_before_a_delimiter_and_suffix() {
        let tag = "substore-test/香港 01";
        let end = split_prefix("substore-test", tag).unwrap();
        assert_eq!((&tag[..end], &tag[end..]), ("substore-test/", "香港 01"));

        let spaced = "TAG · 日本 02";
        let end = split_prefix("TAG", spaced).unwrap();
        assert_eq!((&spaced[..end], &spaced[end..]), ("TAG · ", "日本 02"));

        assert_eq!(split_prefix("", tag), None);
        assert_eq!(split_prefix("substore-test", "substore-test"), None);
        assert_eq!(split_prefix("substore-test", "substore-test/"), None);
        assert_eq!(split_prefix("substore", "substore2/香港 01"), None);
        assert_eq!(split_prefix("other", tag), None);
    }

    #[test]
    fn protocol_summary_names_one_kind_or_counts_distinct_kinds() {
        assert_eq!(protocol_summary(&[] as &[Item]), "");
        assert_eq!(protocol_summary(&[node("a", "socks", None), node("b", "socks", Some(20))]), "SOCKS");
        assert_eq!(protocol_summary(&[node("a", "vless", None), node("b", "hysteria2", None), node("c", "vless", None)]), "2 种协议");
    }

    #[test]
    fn summarize_source_fills_both_tiles_across_all_subscription_shapes() {
        const DAY: i64 = 86_400_000;
        let items = [node("hk", "socks", Some(34)), node("sg", "socks", None)];
        let refs: Vec<&Item> = items.iter().collect();

        // No subscription: scale + lowest delay, no duplicated count on the spectrum bar.
        let none = summarize_source(None, &refs, 0);
        assert_eq!(none.spectrum_count, None);
        assert_eq!(none.spectrum_lowest, None);
        assert_eq!(none.delay_bucket_counts, [1, 0, 0, 1]);
        assert_eq!(none.facts, [
            SourceFact::Scale { protocol_note: "SOCKS".into(), lowest_note: None, count: 2 },
            SourceFact::Delay { label: "最低延迟", reachable: Some((1, 2)), untested_note: false, lowest: Some(34) },
        ]);

        // Single node without subscription uses 当前延迟 and omits redundant protocol note on Scale.
        let single_summary = summarize_source(None, &[&items[0]], 0);
        assert_eq!(single_summary.facts, [
            SourceFact::Scale { protocol_note: String::new(), lowest_note: None, count: 1 },
            SourceFact::Delay { label: "当前延迟", reachable: None, untested_note: false, lowest: Some(34) },
        ]);

        // Traffic without expiry: Quota on the left, Scale (with lowest delay) on the right.
        let traffic_only = SubscriptionInfo { upload: 90, download: 100, quota_bytes: 200, expire_time_ms: None };
        let partial = summarize_source(Some(&traffic_only), &refs, 0);
        assert_eq!(partial.spectrum_count, None);
        assert_eq!(partial.facts[0], SourceFact::Quota {
            used_percent: 95,
            value: "190 / 200 B".into(),
            fraction: 0.95,
            standing: Standing::Low,
        });
        assert_eq!(partial.facts[1], SourceFact::Scale {
            protocol_note: String::new(),
            lowest_note: Some(34),
            count: 2,
        });

        // Usage without a total cap (`total == 0`) still renders as UsedTraffic rather than being dropped.
        let uncapped = SubscriptionInfo { upload: 512, download: 512, quota_bytes: 0, expire_time_ms: None };
        let used = summarize_source(Some(&uncapped), &refs, 0);
        assert_eq!(used.facts[0], SourceFact::UsedTraffic { value: "1.00 KB".into() });

        // Full subscription: Quota + Expiry on the tiles, count + lowest delay on the spectrum bar.
        let full_sub = SubscriptionInfo { upload: 20, download: 30, quota_bytes: 100, expire_time_ms: Some(10 * DAY) };
        let full = summarize_source(Some(&full_sub), &refs, 0);
        assert_eq!(full.spectrum_count, Some(2));
        assert_eq!(full.spectrum_lowest, Some(34));
        assert!(matches!(full.facts[0], SourceFact::Quota { used_percent: 50, standing: Standing::Fine, .. }));
        assert!(matches!(full.facts[1], SourceFact::Expiry { ref value, standing: Standing::Fine, .. } if value == "剩余 10 天"));
    }
}

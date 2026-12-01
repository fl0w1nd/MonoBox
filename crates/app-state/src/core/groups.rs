//! Filtering, sorting, delay resolution and batch test planning for outbound groups.

use std::collections::BTreeSet;

use crate::format;
use super::{Group, Item, Snapshot};

/// The `Snapshot::testing` key while all groups are tested together.
pub const ALL_GROUPS_TEST: &str = "\u{0}groups";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupOrder {
    #[default]
    Default,
    Delay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayReadout {
    Millis(u32),
    Untested,
    Dash,
}

/// Outbound types the core provides rather than a profile's servers: built-ins and groups.
pub(super) fn builtin_kind(kind: &str) -> bool {
    matches!(kind, "direct" | "block" | "dns" | "selector" | "urltest")
}

/// Outbound types that carry no traffic to measure.
fn unmeasured_kind(kind: &str) -> bool {
    matches!(kind, "block" | "dns")
}

/// Built-in outbounds and outbound groups sit in the policy section rather than the server list.
pub fn is_builtin_policy(item: &Item, groups: &[Group]) -> bool {
    builtin_kind(&item.kind) || groups.iter().any(|g| g.tag == item.tag)
}

/// Follows a group's `selected` chain to a leaf outbound's delay, stopping on cycles or built-ins
/// without a measurement.
pub fn resolved_delay(snapshot: &Snapshot, tag: &str) -> Option<u32> {
    let mut current = tag;
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(current) {
            return None;
        }
        if let Some(group) = snapshot.groups.iter().find(|g| g.tag == current) {
            if group.selected.is_empty() {
                return None;
            }
            if let Some(member) = group.items.iter().find(|i| i.tag == group.selected) {
                if unmeasured_kind(&member.kind) {
                    return None;
                }
                if snapshot.groups.iter().any(|g| g.tag == member.tag) {
                    if let Some(ms) = member.delay {
                        return Some(ms);
                    }
                    current = &member.tag;
                    continue;
                }
                return member
                    .delay
                    .or_else(|| snapshot.outbounds.iter().find(|o| o.tag == member.tag).and_then(|o| o.delay));
            }
            current = &group.selected;
            continue;
        }
        let item = snapshot.outbounds.iter().find(|o| o.tag == current)?;
        if unmeasured_kind(&item.kind) {
            return None;
        }
        return item.delay;
    }
}

/// The active delay of `group`'s current selection.
pub fn group_delay(snapshot: &Snapshot, group: &Group) -> Option<u32> {
    resolved_delay(snapshot, &group.tag)
}

fn effective_item_delay(snapshot: &Snapshot, item: &Item) -> Option<u32> {
    if unmeasured_kind(&item.kind) {
        return None;
    }
    item.delay.or_else(|| {
        snapshot
            .groups
            .iter()
            .any(|g| g.tag == item.tag)
            .then(|| resolved_delay(snapshot, &item.tag))
            .flatten()
    })
}

/// What the trailing delay slot of a member card shows.
pub fn item_readout(snapshot: &Snapshot, item: &Item) -> DelayReadout {
    match effective_item_delay(snapshot, item) {
        Some(ms) => DelayReadout::Millis(ms),
        None if is_builtin_policy(item, &snapshot.groups) => DelayReadout::Dash,
        None => DelayReadout::Untested,
    }
}

/// A member card's second-line label: `Kind · Selected` for a referenced group, else `Kind`.
pub fn item_subtitle(snapshot: &Snapshot, item: &Item) -> String {
    let kind = format::outbound_kind(&item.kind);
    match snapshot.groups.iter().find(|g| g.tag == item.tag) {
        Some(g) if !g.selected.is_empty() => format!("{kind} · {}", g.selected),
        _ => kind,
    }
}

fn matches_terms(snapshot: &Snapshot, item: &Item, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let tag = item.tag.to_lowercase();
    let raw_kind = item.kind.to_lowercase();
    let display_kind = format::outbound_kind(&item.kind).to_lowercase();
    let picked = snapshot
        .groups
        .iter()
        .find(|g| g.tag == item.tag)
        .map(|g| g.selected.to_lowercase());
    terms.iter().all(|term| {
        tag.contains(term)
            || raw_kind.contains(term)
            || display_kind.contains(term)
            || picked.as_ref().is_some_and(|s| s.contains(term))
    })
}

/// Filters `group`'s members by whitespace-separated `query` terms and orders them by `order`,
/// keeping the profile's order on ties and untested members.
pub fn filter_items<'a>(snapshot: &'a Snapshot, group: &'a Group, query: &str, order: GroupOrder) -> Vec<&'a Item> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut indexed: Vec<(usize, &'a Item)> = group
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches_terms(snapshot, item, &terms))
        .collect();
    if order == GroupOrder::Delay {
        indexed.sort_by_key(|&(ix, item)| {
            let delay = effective_item_delay(snapshot, item);
            (delay.is_none(), delay.unwrap_or(u32::MAX), ix)
        });
    }
    indexed.into_iter().map(|(_, item)| item).collect()
}

/// Splits the filtered and ordered members of `group` into `(policies, nodes)`.
pub fn partition_items<'a>(
    snapshot: &'a Snapshot,
    group: &'a Group,
    query: &str,
    order: GroupOrder,
) -> (Vec<&'a Item>, Vec<&'a Item>) {
    filter_items(snapshot, group, query, order)
        .into_iter()
        .partition(|item| is_builtin_policy(item, &snapshot.groups))
}

/// Plans a full test across `groups` without testing shared nodes multiple times:
/// `(urltest_group_tags, remaining_leaf_node_tags, retested_tags)`.
pub fn plan_test_all(groups: &[Group]) -> (Vec<String>, Vec<String>, BTreeSet<String>) {
    let group_tags: BTreeSet<&str> = groups.iter().map(|g| g.tag.as_str()).collect();
    let mut urltests = Vec::new();
    let mut covered: BTreeSet<&str> = group_tags.clone();
    let mut retested = BTreeSet::new();

    for g in groups {
        retested.insert(g.tag.clone());
        if g.kind == "urltest" {
            urltests.push(g.tag.clone());
            for item in &g.items {
                covered.insert(item.tag.as_str());
                if !unmeasured_kind(&item.kind) {
                    retested.insert(item.tag.clone());
                }
            }
        }
    }

    let mut seen = BTreeSet::new();
    let mut leaves = Vec::new();
    for item in groups.iter().flat_map(|g| g.items.iter()) {
        if !unmeasured_kind(&item.kind) {
            retested.insert(item.tag.clone());
        }
        if !covered.contains(item.tag.as_str())
            && !builtin_kind(&item.kind)
            && seen.insert(item.tag.as_str())
        {
            leaves.push(item.tag.clone());
        }
    }

    (urltests, leaves, retested)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(tag: &str, kind: &str, delay: Option<u32>) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay }
    }

    fn sample_snapshot() -> Snapshot {
        Snapshot {
            groups: vec![
                Group {
                    tag: "节点选择".into(),
                    kind: "selector".into(),
                    selectable: true,
                    selected: "自动选择".into(),
                    items: vec![
                        member("自动选择", "urltest", None),
                        member("DIRECT", "direct", None),
                        member("TYO · 01", "vless", Some(28)),
                        member("HKG · 01", "hysteria2", Some(19)),
                        member("LAX · 02", "trojan", Some(920)),
                        member("NRT · 03", "tuic", None),
                    ],
                },
                Group {
                    tag: "自动选择".into(),
                    kind: "urltest".into(),
                    selectable: false,
                    selected: "HKG · 01".into(),
                    items: vec![
                        member("HKG · 01", "hysteria2", Some(19)),
                        member("TYO · 01", "vless", Some(28)),
                    ],
                },
                Group {
                    tag: "GitHub".into(),
                    kind: "selector".into(),
                    selectable: true,
                    selected: "节点选择".into(),
                    items: vec![
                        member("节点选择", "selector", None),
                        member("DIRECT", "direct", None),
                    ],
                },
                Group {
                    tag: "Apple".into(),
                    kind: "selector".into(),
                    selectable: true,
                    selected: "DIRECT".into(),
                    items: vec![
                        member("DIRECT", "direct", None),
                        member("节点选择", "selector", None),
                    ],
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn resolves_nested_group_delays_and_stops_on_cycles() {
        let s = sample_snapshot();
        assert_eq!(group_delay(&s, &s.groups[0]), Some(19));
        assert_eq!(group_delay(&s, &s.groups[1]), Some(19));
        assert_eq!(group_delay(&s, &s.groups[2]), Some(19));
        assert_eq!(group_delay(&s, &s.groups[3]), None);

        let cyclic = Snapshot {
            groups: vec![
                Group {
                    tag: "a".into(),
                    kind: "selector".into(),
                    selectable: true,
                    selected: "b".into(),
                    items: vec![member("b", "selector", None)],
                },
                Group {
                    tag: "b".into(),
                    kind: "selector".into(),
                    selectable: true,
                    selected: "a".into(),
                    items: vec![member("a", "selector", None)],
                },
            ],
            ..Default::default()
        };
        assert_eq!(resolved_delay(&cyclic, "a"), None);
    }

    #[test]
    fn distinguishes_builtin_dash_from_untested_server_nodes() {
        let s = sample_snapshot();
        let items = &s.groups[0].items;
        assert_eq!(item_readout(&s, &items[0]), DelayReadout::Millis(19));
        assert_eq!(item_readout(&s, &items[1]), DelayReadout::Dash);
        assert_eq!(item_readout(&s, &items[2]), DelayReadout::Millis(28));
        assert_eq!(item_readout(&s, &items[5]), DelayReadout::Untested);
        assert_eq!(item_subtitle(&s, &items[0]), "URLTest · HKG · 01");
        assert_eq!(item_subtitle(&s, &items[2]), "VLESS");
    }

    #[test]
    fn partitions_filters_and_sorts_by_delay_stably() {
        let s = sample_snapshot();
        let group = &s.groups[0];

        let (policies, nodes) = partition_items(&s, group, "", GroupOrder::Default);
        assert_eq!(policies.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(), ["自动选择", "DIRECT"]);
        assert_eq!(
            nodes.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(),
            ["TYO · 01", "HKG · 01", "LAX · 02", "NRT · 03"]
        );

        let sorted = filter_items(&s, group, "", GroupOrder::Delay);
        assert_eq!(
            sorted.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(),
            ["自动选择", "HKG · 01", "TYO · 01", "LAX · 02", "DIRECT", "NRT · 03"]
        );

        // Matches protocol display name, case-insensitively, as well as nested selection.
        let by_proto = filter_items(&s, group, "hysteria", GroupOrder::Default);
        assert_eq!(by_proto.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(), ["HKG · 01"]);

        let by_nested = filter_items(&s, group, "urltest hkg", GroupOrder::Default);
        assert_eq!(by_nested.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(), ["自动选择"]);
    }

    #[test]
    fn plans_batch_test_without_duplicate_nodes() {
        let s = sample_snapshot();
        let (urltests, leaves, retested) = plan_test_all(&s.groups);
        assert_eq!(urltests, ["自动选择"]);
        // HKG · 01 and TYO · 01 are already covered by 自动选择; DIRECT and groups are skipped.
        assert_eq!(leaves, ["LAX · 02", "NRT · 03"]);
        assert!(retested.contains("HKG · 01"));
        assert!(retested.contains("LAX · 02"));
        assert!(retested.contains("节点选择"));
    }
}

use std::collections::HashMap;

use app_state::core::{Group, Modes, Snapshot};

#[derive(Default)]
pub struct Picks {
    nodes: HashMap<String, String>,
    mode: Option<String>,
}

impl Picks {
    pub fn node<'a>(&'a self, group: &'a Group) -> &'a str {
        self.nodes.get(&group.tag).unwrap_or(&group.selected)
    }

    pub fn mode<'a>(&'a self, modes: &'a Modes) -> &'a str {
        self.mode.as_ref().unwrap_or(&modes.current)
    }

    pub(super) fn pick_node(&mut self, group: &str, item: &str) {
        self.nodes.insert(group.to_owned(), item.to_owned());
    }

    pub(super) fn pick_mode(&mut self, mode: &str) {
        self.mode = Some(mode.to_owned());
    }

    pub(super) fn drop_node(&mut self, group: &str, item: &str) {
        if self.nodes.get(group).is_some_and(|picked| picked == item) {
            self.nodes.remove(group);
        }
    }

    pub(super) fn drop_mode(&mut self, mode: &str) {
        self.mode.take_if(|picked| picked == mode);
    }

    pub(super) fn follow(&mut self, before: &Snapshot, after: &Snapshot) {
        if before.session != after.session {
            *self = Self::default();
            return;
        }
        let selected = |snapshot: &Snapshot, tag: &str| snapshot.groups.iter().find(|group| group.tag == tag).map(|group| group.selected.clone());
        self.nodes.retain(|tag, _| {
            let shown = selected(after, tag);
            shown.is_some() && shown == selected(before, tag)
        });
        let mode = |snapshot: &Snapshot| snapshot.modes.as_ref().map(|modes| modes.current.clone());
        if mode(before) != mode(after) {
            self.mode = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(selected: &str, mode: &str) -> Snapshot {
        let group = |tag: &str, selected: &str| Group { tag: tag.into(), kind: "selector".into(), selectable: true, selected: selected.into(), items: Vec::new() };
        Snapshot {
            groups: vec![group("proxy", selected), group("other", "a")],
            modes: Some(Modes { list: vec!["Rule".into(), "Global".into()], current: mode.into() }),
            ..Default::default()
        }
    }

    #[test]
    fn a_pick_is_shown_until_the_core_reports_a_change() {
        let (before, tested, after) = (snapshot("a", "Rule"), snapshot("a", "Rule"), snapshot("b", "Global"));
        let mut picks = Picks::default();
        picks.pick_node("proxy", "b");
        picks.pick_mode("Global");
        picks.follow(&before, &tested);
        assert_eq!((picks.node(&tested.groups[0]), picks.node(&tested.groups[1])), ("b", "a"));
        assert_eq!(picks.mode(tested.modes.as_ref().unwrap()), "Global");
        picks.follow(&tested, &after);
        assert!(picks.nodes.is_empty() && picks.mode.is_none());
    }

    #[test]
    fn a_choice_made_elsewhere_replaces_the_pick() {
        let (before, after) = (snapshot("a", "Rule"), snapshot("c", "Rule"));
        let mut picks = Picks::default();
        picks.pick_node("proxy", "b");
        picks.follow(&before, &after);
        assert_eq!(picks.node(&after.groups[0]), "c");
    }

    #[test]
    fn a_refused_pick_does_not_drop_a_later_one() {
        let now = snapshot("a", "Rule");
        let mut picks = Picks::default();
        picks.pick_node("proxy", "b");
        picks.pick_node("proxy", "c");
        picks.drop_node("proxy", "b");
        assert_eq!(picks.node(&now.groups[0]), "c");
        picks.drop_node("proxy", "c");
        assert_eq!(picks.node(&now.groups[0]), "a");
    }

    #[test]
    fn a_removed_group_or_a_new_session_ends_the_pick() {
        let before = snapshot("a", "Rule");
        let mut picks = Picks::default();
        picks.pick_node("proxy", "b");
        picks.follow(&before, &Snapshot::default());
        assert!(picks.nodes.is_empty());
    }
}

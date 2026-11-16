//! Dashboard cards and the rows they are preset in.

use crate::core::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Card { Upload, Download, Groups, Profile, Providers, Mode, System, Top }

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

/// The overview's rows: the traffic and the groups; the profile, the system and the mode; the
/// sources and the ranking. Each row has a fixed height and its cards fixed shares; a card
/// without anything to show leaves its row, and the others share its width.
pub fn rows(snapshot: &Snapshot, profile: bool) -> Vec<Row> {
    let row = |height: f32, cards: &[(Card, f32)]| Row {
        height,
        cards: cards.iter().copied().filter(|(card, _)| available(*card, snapshot, profile)).collect(),
    };
    [
        row(196.0, &[(Card::Upload, 1.0), (Card::Download, 1.0), (Card::Groups, 1.14)]),
        row(125.0, &[(Card::Profile, 1.0), (Card::System, 1.0), (Card::Mode, 1.0)]),
        row(288.0, &[(Card::Providers, 1.0), (Card::Top, 1.0)]),
    ]
    .into_iter()
    .filter(|row| !row.cards.is_empty())
    .collect()
}

/// Whether `card` has anything to show: the mode card needs routing modes, the groups card proxy
/// groups, the providers card outbound providers or nodes the profile defines itself, the profile
/// card a selected profile (`profile`).
fn available(card: Card, snapshot: &Snapshot, profile: bool) -> bool {
    match card {
        Card::Mode => snapshot.modes.is_some(),
        Card::Groups => !snapshot.groups.is_empty(),
        Card::Providers => !snapshot.providers.is_empty() || !snapshot.static_nodes().is_empty(),
        Card::Profile => profile,
        Card::Upload | Card::Download | Card::System | Card::Top => true,
    }
}

/// How many rows at least `row` high fit `space` `gap` apart, and the height that makes them fill
/// it exactly.
pub fn fit(space: f32, row: f32, gap: f32) -> (usize, f32) {
    let count = ((space + gap) / (row + gap)).floor().max(1.0) as usize;
    let height = ((space - gap * (count - 1) as f32) / count as f32).max(0.0);
    (count, height)
}

/// Cells in `rows` rows of `columns`, filled row by row from the left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub rows: usize,
    pub columns: usize,
    pub width: f32,
    pub height: f32,
    pub gap: f32,
    /// From the box's top to the first row.
    pub top: f32,
}

/// How the nodes of a source fill their box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Nodes {
    /// Few enough for each to be a tile with its name over its delay: tiles of a fixed height
    /// across the box's width, centered in its height.
    Tiles(Grid),
    /// One small cell each, about 9 × 16 in shape, at most a fifth of the width.
    Cells(Grid),
    /// Too many for a cell each: how many nodes fall in each range of delay, as columns.
    Histogram,
}

const TILE_WIDTH: f32 = 120.0;
/// A tile with room around its two lines.
pub const TILE_HEIGHT: f32 = 58.0;
/// A tile of the same two lines set close, when the box is too low for the full ones.
pub const COMPACT_HEIGHT: f32 = 38.0;
const TILE_GAP: f32 = 8.0;
const CELL_WIDTH: f32 = 3.0;
const CELL_HEIGHT: f32 = 6.0;

/// Lays `count` nodes over `width` × `height`.
pub fn nodes(count: usize, width: f32, height: f32) -> Option<Nodes> {
    if count == 0 || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let fit = |size: f32, cell: f32, gap: f32| ((size + gap) / (cell + gap)).floor().max(0.0) as usize;
    for tile in [TILE_HEIGHT, COMPACT_HEIGHT] {
        let (across, down) = (fit(width, TILE_WIDTH, TILE_GAP), fit(height, tile, TILE_GAP));
        if across > 0 && down > 0 && count <= across * down {
            let rows = count.div_ceil(across);
            let columns = count.div_ceil(rows);
            let width = (width - TILE_GAP * (columns - 1) as f32) / columns as f32;
            let used = tile * rows as f32 + TILE_GAP * (rows - 1) as f32;
            return Some(Nodes::Tiles(Grid { rows, columns, width, height: tile, gap: TILE_GAP, top: (height - used) / 2.0 }));
        }
    }
    let layout = |rows: usize| {
        let columns = count.div_ceil(rows);
        let cell = |gap: f32| ((width - gap * (columns - 1) as f32) / columns as f32).min((width - 4.0 * gap) / 5.0);
        let gap = if cell(2.0) >= 6.0 { 2.0 } else { 1.0 };
        Grid { rows, columns, width: cell(gap), height: (height - gap * (rows - 1) as f32) / rows as f32, gap, top: 0.0 }
    };
    let score = |g: &Grid| g.width.min(g.height * 9.0 / 16.0);
    (1..=count)
        .map(layout)
        .take_while(|g| g.height >= CELL_HEIGHT)
        .filter(|g| g.width >= CELL_WIDTH)
        .max_by(|a, b| score(a).total_cmp(&score(b)))
        .map(Nodes::Cells)
        .or(Some(Nodes::Histogram))
}

/// The width of a range of delay in a [histogram](Nodes::Histogram), in milliseconds.
pub const DELAY_STEP: u32 = 100;
/// Ranges of [`DELAY_STEP`] from zero up to this, then one for every longer delay.
pub const DELAY_TOP: u32 = 1500;
/// The columns of a histogram: one for each range of delay, and the untested last.
pub const DELAY_COLUMNS: usize = (DELAY_TOP / DELAY_STEP) as usize + 2;

/// How many of `delays` fall in each column of a histogram; `None` is untested.
pub fn histogram(delays: impl IntoIterator<Item = Option<u32>>) -> [usize; DELAY_COLUMNS] {
    let mut counts = [0; DELAY_COLUMNS];
    for delay in delays {
        let column = match delay {
            Some(ms) => ((ms / DELAY_STEP) as usize).min(DELAY_COLUMNS - 2),
            None => DELAY_COLUMNS - 1,
        };
        counts[column] += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::{Card::*, *};

    fn cards(row: &Row) -> Vec<Card> {
        row.cards.iter().map(|(card, _)| *card).collect()
    }

    #[test]
    fn every_card_in_its_preset_row() {
        use crate::core::{Group, Item, Modes};
        let snapshot = Snapshot {
            modes: Some(Modes { list: vec!["rule".into()], current: "rule".into() }),
            groups: vec![Group { tag: "proxy".into(), kind: "selector".into(), selectable: true, selected: "node".into(), expanded: false, items: Vec::new() }],
            outbounds: vec![Item { tag: "node".into(), kind: "vless".into(), delay: None }],
            ..Default::default()
        };
        let rows = rows(&snapshot, true);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [
            vec![Upload, Download, Groups],
            vec![Profile, System, Mode],
            vec![Providers, Top],
        ]);
        assert_eq!(rows.iter().map(|r| r.height).collect::<Vec<_>>(), [196.0, 125.0, 288.0]);
        // The profile, the system and the mode in equal thirds.
        let thirds = rows[1].widths(824.0);
        assert!(thirds.iter().all(|w| (w - thirds[0]).abs() < 0.01));
        assert!((thirds.iter().sum::<f32>() + 2.0 * GAP - 824.0).abs() < 0.01);
    }

    #[test]
    fn a_card_without_data_leaves_its_row_to_the_others() {
        let rows = rows(&Snapshot::default(), true);
        assert_eq!(rows.iter().map(cards).collect::<Vec<_>>(), [vec![Upload, Download], vec![Profile, System], vec![Top]]);
        // Without the mode, the profile and the system halve their row.
        assert_eq!(rows[1].widths(824.0), [404.0, 404.0]);
        assert_eq!(rows[2].widths(824.0), [824.0]);
    }

    #[test]
    fn fit_fills_the_space_exactly() {
        assert_eq!(fit(164.0, 28.0, 6.0), (5, 28.0));
        assert_eq!(fit(194.0, 28.0, 6.0), (5, 34.0));
        assert_eq!(fit(198.0, 28.0, 6.0), (6, 28.0));
        assert_eq!(fit(10.0, 28.0, 6.0), (1, 10.0));
    }

    #[test]
    fn nodes_fit_their_box_by_count() {
        // One node in a tall box: one tile of the fixed height, centered, never stretched.
        let Some(Nodes::Tiles(one)) = nodes(1, 404.0, 300.0) else { panic!() };
        assert_eq!((one.rows, one.columns, one.width, one.height, one.top), (1, 1, 404.0, TILE_HEIGHT, 121.0));
        let Some(Nodes::Tiles(five)) = nodes(5, 404.0, 150.0) else { panic!() };
        assert_eq!((five.rows, five.columns, five.height, five.top), (2, 3, TILE_HEIGHT, 13.0));
        // Too low for full tiles: compact ones.
        let Some(Nodes::Tiles(low)) = nodes(1, 340.0, 44.0) else { panic!() };
        assert_eq!((low.rows, low.height, low.top), (1, COMPACT_HEIGHT, 3.0));
        // The providers card's node box under the subscription's tiles, at the window's first size.
        let Some(Nodes::Tiles(four)) = nodes(4, 340.0, 86.0) else { panic!() };
        assert_eq!((four.rows, four.columns, four.width, four.height, four.top), (2, 2, 166.0, COMPACT_HEIGHT, 1.0));
        // Too low for a tile: small cells, at most a fifth of the width.
        let Some(Nodes::Cells(single)) = nodes(1, 404.0, 16.0) else { panic!() };
        assert_eq!((single.rows, single.width, single.height), (1, 79.2, 16.0));
        let Some(Nodes::Cells(many)) = nodes(36, 404.0, 16.0) else { panic!() };
        assert_eq!((many.rows, many.columns, many.gap), (1, 36, 2.0));
        // Too many for distinct cells: the histogram.
        assert_eq!(nodes(500, 404.0, 16.0), Some(Nodes::Histogram));
        assert_eq!(nodes(0, 404.0, 16.0), None);
    }

    #[test]
    fn a_histogram_counts_each_range_of_delay() {
        let counts = histogram([Some(0), Some(99), Some(100), Some(1499), Some(1500), Some(60_000), None]);
        assert_eq!((counts[0], counts[1], counts[14], counts[15], counts[16]), (2, 1, 1, 2, 1));
        assert_eq!(counts.iter().sum::<usize>(), 7);
    }
}

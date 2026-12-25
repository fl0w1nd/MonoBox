use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Table {
    Ranking,
    Activity,
    Connections,
    Dns,
}

struct Track {
    basis: f32,
    grow: f32,
    least: f32,
}

const fn share(grow: f32, least: f32) -> Track {
    Track { basis: 0.0, grow, least }
}

const fn fixed(basis: f32, least: f32) -> Track {
    Track { basis, grow: 0.0, least }
}

impl Table {
    fn tracks(self) -> &'static [Track] {
        match self {
            Self::Ranking => const { &[share(52.0, 72.0), share(10.0, 36.0), share(38.0, 72.0)] },
            Self::Activity => const { &[share(51.0, 72.0), share(32.0, 48.0), share(17.0, 68.0)] },
            Self::Connections => const { &[share(1.0, 160.0), fixed(184.0, 120.0), fixed(68.0, 68.0), fixed(64.0, 64.0), fixed(64.0, 64.0), fixed(60.0, 60.0)] },
            Self::Dns => const { &[share(3.0, 120.0), fixed(56.0, 56.0), share(2.0, 72.0), fixed(128.0, 72.0), fixed(60.0, 60.0), fixed(112.0, 112.0)] },
        }
    }

    pub fn least_width(self) -> f32 {
        self.tracks().iter().map(|track| track.least).sum()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Columns(BTreeMap<Table, Vec<u16>>);

impl Columns {
    pub fn widths(&self, table: Table, shown: &[usize], space: f32) -> Vec<f32> {
        let tracks: Vec<&Track> = shown.iter().map(|&column| &table.tracks()[column]).collect();
        let wanted: Vec<f32> = match self.0.get(&table) {
            Some(shares) => {
                let shares: Vec<f32> = shown.iter().map(|&column| saved(shares, column)).collect();
                let sum = shares.iter().sum::<f32>().max(1.0);
                shares.into_iter().map(|share| share / sum * space).collect()
            }
            None => {
                let spare = (space - tracks.iter().map(|track| track.basis).sum::<f32>()).max(0.0);
                let grow = tracks.iter().map(|track| track.grow).sum::<f32>().max(1.0);
                tracks.iter().map(|track| track.basis + spare * track.grow / grow).collect()
            }
        };
        let total: f32 = wanted.iter().zip(&tracks).map(|(width, track)| width.max(track.least)).sum();
        let extra: f32 = wanted.iter().zip(&tracks).map(|(width, track)| (width - track.least).max(0.0)).sum();
        let cut = if extra > 0.0 { ((total - space) / extra).clamp(0.0, 1.0) } else { 0.0 };
        wanted.iter().zip(&tracks).map(|(width, track)| width.max(track.least) - (width - track.least).max(0.0) * cut).collect()
    }

    pub fn resize(&mut self, table: Table, shown: &[usize], space: f32, at: usize, width: f32) {
        let tracks = table.tracks();
        let mut widths = self.widths(table, shown, space);
        let both = widths[at] + widths[at + 1];
        widths[at] = width.min(both - tracks[shown[at + 1]].least).max(tracks[shown[at]].least);
        widths[at + 1] = both - widths[at];
        let before = self.0.get(&table).map(|shares| (shares, shown.iter().map(|&column| saved(shares, column)).sum::<f32>().max(1.0)));
        let shares = (0..tracks.len()).map(|column| {
            let part = match (shown.iter().position(|&c| c == column), before) {
                (Some(i), _) => widths[i] / space,
                (None, Some((shares, sum))) => saved(shares, column) / sum,
                (None, None) => tracks[column].basis / space,
            };
            (part * 1000.0).round() as u16
        });
        let shares = shares.collect();
        self.0.insert(table, shares);
    }

    pub fn reset(&mut self, table: Table) {
        self.0.remove(&table);
    }
}

fn saved(shares: &[u16], column: usize) -> f32 {
    shares.get(column).copied().map_or(0.0, f32::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLES: [(Table, &[usize], f32); 6] = [
        (Table::Ranking, &[0, 1, 2], 256.0),
        (Table::Activity, &[0, 1, 2], 256.0),
        (Table::Connections, &[0, 1, 3, 4, 5], 538.0),
        (Table::Connections, &[0, 1, 2, 3, 4, 5], 540.0),
        (Table::Dns, &[0, 1, 2, 4, 5], 590.0),
        (Table::Dns, &[0, 1, 2, 3, 4, 5], 730.0),
    ];

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.5)
    }

    #[test]
    fn untouched_columns_keep_fixed_ones_and_share_the_rest() {
        let columns = Columns::default();
        assert_eq!(columns.widths(Table::Connections, &[0, 1, 2, 3, 4, 5], 1000.0), [560.0, 184.0, 68.0, 64.0, 64.0, 60.0]);
        assert_eq!(columns.widths(Table::Connections, &[0, 1, 3, 4, 5], 508.0), [160.0, 160.0, 64.0, 64.0, 60.0]);
        assert_eq!(columns.widths(Table::Dns, &[0, 1, 2, 3, 4, 5], 856.0), [300.0, 56.0, 200.0, 128.0, 60.0, 112.0]);
        assert_eq!(columns.widths(Table::Dns, &[0, 1, 2, 4, 5], 728.0), [300.0, 56.0, 200.0, 60.0, 112.0]);
    }

    #[test]
    fn columns_fill_the_space_and_keep_their_least_width() {
        for (table, shown, narrowest) in TABLES {
            let count = table.tracks().len();
            let lopsided = |at: usize| (0..count).map(|i| if i == at { 1000 } else { 0 }).collect::<Vec<u16>>();
            for shares in [None, Some(lopsided(0)), Some(lopsided(count - 1)), Some(vec![u16::MAX; count])] {
                let columns = Columns(shares.into_iter().map(|shares| (table, shares)).collect());
                for space in [narrowest, narrowest * 2.0, 1600.0] {
                    let widths = columns.widths(table, shown, space);
                    assert!(widths.iter().zip(shown).all(|(width, &column)| *width >= table.tracks()[column].least - 0.01), "{columns:?} {space}: {widths:?}");
                    assert!((widths.iter().sum::<f32>() - space).abs() < 0.1, "{columns:?} {space}: {widths:?}");
                }
            }
        }
    }

    #[test]
    fn a_divider_moves_width_between_its_two_columns() {
        for (table, shown, narrowest) in TABLES {
            for space in [narrowest, narrowest * 2.0] {
                for at in 0..shown.len() - 1 {
                    for width in [-500.0, 90.0, 5000.0] {
                        let mut columns = Columns::default();
                        let mut expected = columns.widths(table, shown, space);
                        columns.resize(table, shown, space, at, width);
                        let both = expected[at] + expected[at + 1];
                        let least = |at: usize| table.tracks()[shown[at]].least;
                        expected[at] = width.min(both - least(at + 1)).max(least(at));
                        expected[at + 1] = both - expected[at];
                        let widths = columns.widths(table, shown, space);
                        assert!(close(&widths, &expected), "{table:?} {space} {at} {width}: {widths:?} {expected:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_hidden_column_returns_with_its_width() {
        let (all, fewer) = ([0, 1, 2, 3, 4, 5], [0, 1, 3, 4, 5]);
        let mut columns = Columns::default();
        columns.resize(Table::Connections, &all, 1000.0, 2, 100.0);
        let before = columns.widths(Table::Connections, &all, 1000.0);
        columns.resize(Table::Connections, &fewer, 900.0, 0, 400.0);
        let after = columns.widths(Table::Connections, &all, 1000.0);
        assert!((after[2] - before[2]).abs() < 1.5, "{before:?} {after:?}");

        let mut untouched = Columns::default();
        untouched.resize(Table::Connections, &fewer, 932.0, 0, 560.0);
        let shown = untouched.widths(Table::Connections, &all, 1000.0);
        assert!(close(&shown, &[560.0, 184.0, 68.0, 64.0, 64.0, 60.0]), "{shown:?}");
    }

    #[test]
    fn resetting_one_table_keeps_the_others() {
        let mut columns = Columns::default();
        columns.resize(Table::Dns, &[0, 1, 2, 4, 5], 700.0, 0, 200.0);
        let kept = columns.clone();
        columns.resize(Table::Ranking, &[0, 1, 2], 456.0, 0, 100.0);
        assert_ne!(columns, kept);
        columns.reset(Table::Ranking);
        assert_eq!(columns, kept);
    }
}

//! The pure functions of the measured width tables (REQ-015; CR-028 §4, 第 6 稿 1–5). Nothing here knows a measured
//! number: the measurer of M4-T07 S4 produces the per-path tables, this module checks them, expands and compresses
//! their single code point ranges losslessly, takes the intersection of every committed platform's every path, and
//! lays a line out in cells with it.
//!
//! - A cluster is drawn as itself only when every table of every platform and path has it, all measured the same
//!   number of cells and that number is at least one, and every layer was safe ([`Measure::Cells`]). Anything else
//!   (missing anywhere, different anywhere, unsafe on some layer, zero cells) is drawn as the one fallback.
//! - The fallback is the reversible ASCII string `<U+XXXX U+YYYY ...>` of the cluster's code points, upper-case hex,
//!   at least four digits ([`fallback`]). Its ASCII must itself be one cell everywhere, else the paths are not
//!   compatible ([`Intersection::check_fallback`]). A fallback may wrap at any of its characters; the cursor still
//!   stops only at the cluster's boundaries, and the text itself is never changed.
//! - A span may be wider than two: a cluster drawn as itself takes a head cell and `span - 1` continuation cells, all
//!   in one row; one wider than a whole row is drawn as its fallback rather than cut ([`Intersection::layout`]).
//! - There is no runtime path detection: the renderer always uses the intersection of the complete set of tables.

use std::collections::BTreeMap;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub mod classify;
pub mod embedded;
pub mod observed;

pub use classify::{CaseResult, CaseResults};

/// The terminal paths every platform is measured on (CR-028 §4 four-path table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalPath {
    Direct,
    Ssh,
    Tmux,
    SshTmux,
}

pub const PATHS: [TerminalPath; 4] = [
    TerminalPath::Direct,
    TerminalPath::Ssh,
    TerminalPath::Tmux,
    TerminalPath::SshTmux,
];

/// What one path measured for a cluster: the cells every layer of the path took, or that some layer could not
/// present it safely (a standalone zero-width cluster, cells that depend on their neighbours, layers that disagree).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Measure {
    Cells(u16),
    /// Unsafe overall, with validated per-case results derived from the four case snapshots (CR-048 decision 2).
    UnsafeCases(Arc<CaseResults>),
    /// Plain Unsafe with no validated per-case result (missing snapshot, union mismatch, or synthetic Unsafe).
    Unsafe,
}

/// A run of consecutive single code points `first..=last` that measured alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub first: u32,
    pub last: u32,
    pub measure: Measure,
}

/// One path of one platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathTable {
    pub platform: String,
    pub path: TerminalPath,
    /// Single code points, in ascending order.
    pub ranges: Vec<Range>,
    /// Sequences of two code points or more.
    pub sequences: BTreeMap<String, Measure>,
}

impl PathTable {
    /// Per-case results for `cluster` on this path, if validated snapshots were present.
    pub fn case_results(&self, cluster: &str) -> Option<CaseResults> {
        let mut chars = cluster.chars();
        let measure = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                let at = u32::from(c);
                let i = self.ranges.partition_point(|r| r.last < at);
                self.ranges
                    .get(i)
                    .filter(|r| r.first <= at)
                    .map(|r| &r.measure)
            }
            (Some(_), Some(_)) => self.sequences.get(cluster),
            (None, _) => None,
        }?;
        match measure {
            Measure::Cells(n) if *n > 0 => Some(CaseResults::all_safe(*n)),
            Measure::UnsafeCases(cases) => Some((**cases).clone()),
            Measure::Cells(_) | Measure::Unsafe => None,
        }
    }
}

/// Why tables were refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableError {
    /// A malformed canonical observation table, including inconsistent safety or an invalid dictionary reference.
    InvalidMeasurements(String),
    /// A range whose last code point is before its first.
    Reversed {
        first: u32,
        last: u32,
    },
    /// A range that does not start after the one before it, or code points not in ascending order.
    Unordered {
        at: u32,
    },
    /// A code point that is not a Unicode scalar value (a surrogate, or past U+10FFFF).
    NotAScalar {
        at: u32,
    },
    /// A sequence entry of fewer than two code points.
    NotASequence(String),
    /// No platform at all: an intersection of nothing would allow everything.
    NoPlatforms,
    MissingTable {
        platform: String,
        path: TerminalPath,
    },
    DuplicateTable {
        platform: String,
        path: TerminalPath,
    },
    UnlistedPlatform(String),
}

/// One entry per code point of `ranges`, in order, once they are checked.
pub fn expand(ranges: &[Range]) -> Result<Vec<(char, Measure)>, TableError> {
    check(ranges)?;
    let mut out = Vec::new();
    for r in ranges {
        for at in r.first..=r.last {
            let c = char::from_u32(at).ok_or(TableError::NotAScalar { at })?;
            out.push((c, r.measure.clone()));
        }
    }
    Ok(out)
}

/// The fewest ranges that expand to `points` (ascending, each code point once): consecutive code points that
/// measured alike share a range.
pub fn compress(points: &[(char, Measure)]) -> Result<Vec<Range>, TableError> {
    let mut out: Vec<Range> = Vec::new();
    for (c, measure) in points {
        let at = u32::from(*c);
        match out.last_mut() {
            Some(r) if at <= r.last => return Err(TableError::Unordered { at }),
            Some(r) if at == r.last + 1 && &r.measure == measure => r.last = at,
            _ => out.push(Range {
                first: at,
                last: at,
                measure: measure.clone(),
            }),
        }
    }
    Ok(out)
}

fn check(ranges: &[Range]) -> Result<(), TableError> {
    let mut after: Option<u32> = None;
    for r in ranges {
        if r.last < r.first {
            return Err(TableError::Reversed {
                first: r.first,
                last: r.last,
            });
        }
        if after.is_some_and(|a| r.first <= a) {
            return Err(TableError::Unordered { at: r.first });
        }
        for at in [r.first, r.last] {
            if char::from_u32(at).is_none() {
                return Err(TableError::NotAScalar { at });
            }
        }
        // A range over the surrogates has scalar ends but not scalar insides.
        if r.first < 0xd800 && r.last > 0xdfff {
            return Err(TableError::NotAScalar { at: 0xd800 });
        }
        after = Some(r.last);
    }
    Ok(())
}

/// The fallback of a cluster: `<U+XXXX U+YYYY ...>`.
pub fn fallback(cluster: &str) -> String {
    let points: Vec<String> = cluster
        .chars()
        .map(|c| format!("U+{:04X}", u32::from(c)))
        .collect();
    format!("<{}>", points.join(" "))
}

/// The ASCII a fallback is written in.
pub const FALLBACK_ASCII: &str = "<>U+ 0123456789ABCDEF";

/// Whether the renderer adopts the CR-048 decision-2 last-column exception.
///
/// Set to `false` in S4b-1 (option A behaviour: CR-028 §4 rule 3 unchanged) until S4b-2 delivers
/// the draw-path guard and the four-path last-column PTY proofs (CR-048 decision 3). This is a
/// compile-time property of the source, never a runtime path detection, environment variable, or
/// switch.
pub const ADOPTS_LAST_COLUMN_EXCEPTION: bool = false;

type SpanRanges = Vec<(u32, u32, u16)>;

/// The intersection of every platform's every path table: what the renderer draws with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intersection {
    /// `(first, last, cells)`, ascending: single code points drawn as themselves under rule 3
    /// (plus CR-048 decision 2 when `ADOPTS_LAST_COLUMN_EXCEPTION` is true).
    ranges: SpanRanges,
    sequences: BTreeMap<String, u16>,
    /// Single code points and sequences eligible for the CR-048 decision-2 last-column exception
    /// (computed regardless of `ADOPTS_LAST_COLUMN_EXCEPTION`).
    last_column_eligible_ranges: SpanRanges,
    last_column_eligible_sequences: BTreeMap<String, u16>,
}

/// What a cluster is drawn as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drawn<'a> {
    Itself { cluster: &'a str, span: u16 },
    Fallback(String),
}

/// A cell of a laid-out row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell<'a> {
    /// The first cell of a cluster drawn as itself, which takes `span` cells: `span - 1` continuations follow it.
    Head { cluster: &'a str, span: u16 },
    /// A cell the wider cluster before it covers.
    Continuation,
    /// One ASCII character of a cluster's fallback.
    Fallback(char),
}

/// A cell and the byte offset in the line of the cluster it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed<'a> {
    pub at: usize,
    pub cell: Cell<'a>,
}

impl Intersection {
    /// The intersection of `tables`, which must be exactly one for each of the four paths of each of `platforms`.
    pub fn of(platforms: &[&str], tables: &[PathTable]) -> Result<Self, TableError> {
        Self::build::<ADOPTS_LAST_COLUMN_EXCEPTION>(platforms, tables)
    }

    /// The intersection of every committed platform's every path table embedded in this binary,
    /// using the compile-time [`ADOPTS_LAST_COLUMN_EXCEPTION`] constant (CR-028 §4 rule 3,
    /// CR-048 decision 3). Computed once and cached.
    pub fn embedded() -> Result<&'static Self, &'static TableError> {
        embedded::intersection()
    }

    /// Both compile-time last-column settings, for the integration-test oracle.
    ///
    /// [`embedded`] is what the renderer calls, and it always passes
    /// [`ADOPTS_LAST_COLUMN_EXCEPTION`]. This function does not read the environment or pick a
    /// setting at run time: the caller names the const generic. It is public so that oracle can
    /// live outside this crate, where `crate::width::classify` does not resolve (I5).
    pub fn embedded_with<const ADOPT_LAST_COLUMN: bool>() -> Result<Self, TableError> {
        embedded::build_intersection::<ADOPT_LAST_COLUMN>()
    }

    fn build<const ADOPT_LAST_COLUMN: bool>(
        platforms: &[&str],
        tables: &[PathTable],
    ) -> Result<Self, TableError> {
        if platforms.is_empty() {
            return Err(TableError::NoPlatforms);
        }
        let mut seen: BTreeMap<(&str, TerminalPath), &PathTable> = BTreeMap::new();
        for t in tables {
            if !platforms.contains(&t.platform.as_str()) {
                return Err(TableError::UnlistedPlatform(t.platform.clone()));
            }
            if seen.insert((t.platform.as_str(), t.path), t).is_some() {
                return Err(TableError::DuplicateTable {
                    platform: t.platform.clone(),
                    path: t.path,
                });
            }
            check(&t.ranges)?;
            for range in &t.ranges {
                if let Measure::UnsafeCases(cases) = &range.measure
                    && (!cases.is_well_formed() || !cases.has_any_unsafe())
                {
                    return Err(TableError::InvalidMeasurements(
                        "malformed per-case results in range".to_owned(),
                    ));
                }
            }
            if let Some(s) = t.sequences.keys().find(|s| s.chars().count() < 2) {
                return Err(TableError::NotASequence(s.clone()));
            }
            for measure in t.sequences.values() {
                if let Measure::UnsafeCases(cases) = measure
                    && (!cases.is_well_formed() || !cases.has_any_unsafe())
                {
                    return Err(TableError::InvalidMeasurements(
                        "malformed per-case results in sequence".to_owned(),
                    ));
                }
            }
        }
        for &platform in platforms {
            for path in PATHS {
                if !seen.contains_key(&(platform, path)) {
                    return Err(TableError::MissingTable {
                        platform: platform.to_owned(),
                        path,
                    });
                }
            }
        }
        let tables: Vec<&PathTable> = seen.into_values().collect();
        let (ranges, last_column_eligible_ranges) = intersect_ranges::<ADOPT_LAST_COLUMN>(&tables);
        let (sequences, last_column_eligible_sequences) =
            intersect_sequences::<ADOPT_LAST_COLUMN>(&tables);
        Ok(Self {
            ranges,
            sequences,
            last_column_eligible_ranges,
            last_column_eligible_sequences,
        })
    }

    /// The span of `cluster` if it qualifies for the CR-048 decision-2 last-column exception
    /// (computed regardless of `ADOPTS_LAST_COLUMN_EXCEPTION`), or `None` if it is already
    /// rule-3 safe or ineligible.
    pub fn last_column_eligible_cells(&self, cluster: &str) -> Option<u16> {
        let mut chars = cluster.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => {
                let at = u32::from(c);
                let i = self
                    .last_column_eligible_ranges
                    .partition_point(|r| r.1 < at);
                self.last_column_eligible_ranges
                    .get(i)
                    .filter(|r| r.0 <= at)
                    .map(|r| r.2)
            }
            (Some(_), Some(_)) => self.last_column_eligible_sequences.get(cluster).copied(),
            (None, _) => None,
        }
    }

    /// Total number of items (single code points plus sequences) eligible under CR-048 decision 2.
    pub fn last_column_eligible_count(&self) -> usize {
        let singles: usize = self
            .last_column_eligible_ranges
            .iter()
            .map(|(first, last, _)| (last - first) as usize + 1)
            .sum();
        singles + self.last_column_eligible_sequences.len()
    }

    /// The cells `cluster` takes drawn as itself, or `None` when it is drawn as its fallback.
    pub fn cells(&self, cluster: &str) -> Option<u16> {
        let mut chars = cluster.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => {
                let at = u32::from(c);
                let i = self.ranges.partition_point(|r| r.1 < at);
                self.ranges.get(i).filter(|r| r.0 <= at).map(|r| r.2)
            }
            (Some(_), Some(_)) => self.sequences.get(cluster).copied(),
            (None, _) => None,
        }
    }

    pub fn draw<'a>(&self, cluster: &'a str) -> Drawn<'a> {
        match self.cells(cluster) {
            Some(span) => Drawn::Itself { cluster, span },
            None => Drawn::Fallback(fallback(cluster)),
        }
    }

    /// The cells `cluster` takes as drawn: its own, or its fallback's (one per ASCII character).
    pub fn columns(&self, cluster: &str) -> usize {
        self.cells(cluster)
            .map_or_else(|| fallback(cluster).len(), usize::from)
    }

    /// The fallback's characters that are not one cell everywhere; empty when the fallback is safe.
    pub fn check_fallback(&self) -> Vec<char> {
        let mut buf = [0u8; 4];
        FALLBACK_ASCII
            .chars()
            .filter(|c| self.cells(c.encode_utf8(&mut buf)) != Some(1))
            .collect()
    }

    /// `line` (no LF) in rows of `width` cells. A cluster drawn as itself is never split: its head and continuation
    /// cells stay in one row, which ends early when they do not fit; one wider than `width` is drawn as its fallback.
    /// A fallback wraps at any of its characters.
    pub fn layout<'a>(&self, line: &'a str, width: usize) -> Vec<Vec<Placed<'a>>> {
        let mut rows = Vec::new();
        let mut row: Vec<Placed<'a>> = Vec::new();
        if width == 0 {
            return vec![row];
        }
        for (at, cluster) in line.grapheme_indices(true) {
            let drawn = match self.draw(cluster) {
                Drawn::Itself { span, .. } if usize::from(span) > width => {
                    Drawn::Fallback(fallback(cluster))
                }
                d => d,
            };
            match drawn {
                Drawn::Itself { cluster, span } => {
                    if row.len() + usize::from(span) > width {
                        rows.push(std::mem::take(&mut row));
                    }
                    row.push(Placed {
                        at,
                        cell: Cell::Head { cluster, span },
                    });
                    row.extend((1..span).map(|_| Placed {
                        at,
                        cell: Cell::Continuation,
                    }));
                }
                Drawn::Fallback(text) => {
                    for c in text.chars() {
                        if row.len() == width {
                            rows.push(std::mem::take(&mut row));
                        }
                        row.push(Placed {
                            at,
                            cell: Cell::Fallback(c),
                        });
                    }
                }
            }
        }
        rows.push(row);
        rows
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemVerdict {
    /// CR-028 §4 rule 3 plain safe: every table has `Measure::Cells(n)` with equal `n >= 1`.
    Safe(u16),
    /// CR-048 decision 2 eligible: present in every table, start/non-zero/concatenation carry no
    /// unsafe reason in any table, start-case span is equal in every table and >= 2, and unsafe
    /// reasons appear only in the last-column case.
    LastColumnEligible(u16),
    /// Anything else: rule 4 ASCII fallback.
    Fallback,
}

/// Evaluate rule 3 and CR-048 decision 2 for one item over every platform x every path table.
/// No Unicode category, no VS16 test, no hand-written list.
fn intersect_item<'a>(each: impl Iterator<Item = Option<&'a Measure>>) -> ItemVerdict {
    let mut common_span: Option<u16> = None;
    let mut any_last_column_unsafe = false;
    let mut seen_any = false;

    for entry in each {
        seen_any = true;
        let (span, last_col_unsafe) = match entry {
            Some(Measure::Cells(n)) if *n > 0 => (*n, false),
            Some(Measure::UnsafeCases(cases)) => match (
                &cases.start,
                &cases.non_zero,
                &cases.concatenation,
                &cases.last_column,
            ) {
                (
                    CaseResult::Safe(s),
                    CaseResult::Safe(nz),
                    CaseResult::Safe(cc),
                    CaseResult::Unsafe(reasons),
                ) if *s > 0 && nz == s && cc == s && !reasons.is_empty() => (*s, true),
                _ => return ItemVerdict::Fallback,
            },
            _ => return ItemVerdict::Fallback,
        };
        match common_span {
            None => common_span = Some(span),
            Some(prev) if prev != span => return ItemVerdict::Fallback,
            Some(_) => {}
        }
        any_last_column_unsafe |= last_col_unsafe;
    }

    match (seen_any, common_span, any_last_column_unsafe) {
        (true, Some(span), false) => ItemVerdict::Safe(span),
        (true, Some(span), true) if span >= 2 => ItemVerdict::LastColumnEligible(span),
        _ => ItemVerdict::Fallback,
    }
}

fn push_merged_span(out: &mut Vec<(u32, u32, u16)>, from: u32, to: u32, cells: u16) {
    match out.last_mut() {
        Some(last) if last.1 + 1 == from && last.2 == cells => last.1 = to,
        _ => out.push((from, to, cells)),
    }
}

/// The single code point ranges every table measured alike as at least one cell (plus CR-048
/// decision 2 when `ADOPT_LAST_COLUMN` is true), merged where they meet.
fn intersect_ranges<const ADOPT_LAST_COLUMN: bool>(
    tables: &[&PathTable],
) -> (SpanRanges, SpanRanges) {
    // Every point where some table's measure may change.
    let mut cuts: Vec<u32> = tables
        .iter()
        .flat_map(|t| {
            t.ranges
                .iter()
                .flat_map(|r| [r.first, r.last.saturating_add(1)])
        })
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut effective: Vec<(u32, u32, u16)> = Vec::new();
    let mut eligible: Vec<(u32, u32, u16)> = Vec::new();
    for pair in cuts.windows(2) {
        let (from, to) = (pair[0], pair[1] - 1);
        let verdict = intersect_item(tables.iter().map(|t| {
            let i = t.ranges.partition_point(|r| r.last < from);
            t.ranges
                .get(i)
                .filter(|r| r.first <= from)
                .map(|r| &r.measure)
        }));
        match verdict {
            ItemVerdict::Safe(cells) => push_merged_span(&mut effective, from, to, cells),
            ItemVerdict::LastColumnEligible(cells) => {
                push_merged_span(&mut eligible, from, to, cells);
                if ADOPT_LAST_COLUMN {
                    push_merged_span(&mut effective, from, to, cells);
                }
            }
            ItemVerdict::Fallback => {}
        }
    }
    (effective, eligible)
}

/// The sequences every table measured alike as at least one cell (plus CR-048 decision 2 when
/// `ADOPT_LAST_COLUMN` is true).
fn intersect_sequences<const ADOPT_LAST_COLUMN: bool>(
    tables: &[&PathTable],
) -> (BTreeMap<String, u16>, BTreeMap<String, u16>) {
    let Some((first, _)) = tables.split_first() else {
        return (BTreeMap::new(), BTreeMap::new());
    };
    let mut effective = BTreeMap::new();
    let mut eligible = BTreeMap::new();
    for s in first.sequences.keys() {
        match intersect_item(tables.iter().map(|t| t.sequences.get(s))) {
            ItemVerdict::Safe(cells) => {
                effective.insert(s.clone(), cells);
            }
            ItemVerdict::LastColumnEligible(cells) => {
                eligible.insert(s.clone(), cells);
                if ADOPT_LAST_COLUMN {
                    effective.insert(s.clone(), cells);
                }
            }
            ItemVerdict::Fallback => {}
        }
    }
    (effective, eligible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

    const A: &str = "test-platform-a";
    const B: &str = "test-platform-b";
    const FAMILY: &str = "👨\u{200d}👩\u{200d}👧\u{200d}👦";

    fn r(first: u32, last: u32, measure: Measure) -> Range {
        Range {
            first,
            last,
            measure,
        }
    }

    use Measure::{Cells, Unsafe};

    /// A synthetic table: printable ASCII one cell, CJK 0x4E00..=0x9FFF two, an emoji range two, and `sequences`.
    fn table(
        platform: &str,
        path: TerminalPath,
        extra: &[Range],
        sequences: &[(&str, Measure)],
    ) -> PathTable {
        let mut ranges = vec![
            r(0x20, 0x7e, Cells(1)),
            r(0x4e00, 0x9fff, Cells(2)),
            r(0x1f600, 0x1f64f, Cells(2)),
        ];
        ranges.extend_from_slice(extra);
        ranges.sort_by_key(|r| r.first);
        PathTable {
            platform: platform.to_owned(),
            path,
            ranges,
            sequences: sequences
                .iter()
                .map(|(s, m)| ((*s).to_owned(), m.clone()))
                .collect(),
        }
    }

    fn all(platforms: &[&str], sequences: &[(&str, Measure)]) -> Vec<PathTable> {
        platforms
            .iter()
            .flat_map(|p| {
                PATHS
                    .iter()
                    .map(move |path| table(p, *path, &[], sequences))
            })
            .collect()
    }

    #[test]
    fn ranges_expand_to_every_code_point_and_compress_back_to_the_fewest() {
        let ranges = [
            r(0x41, 0x43, Cells(1)),
            r(0x44, 0x44, Cells(2)),
            r(0x4e2d, 0x4e2e, Cells(2)),
        ];
        let points = expand(&ranges).unwrap();
        assert_eq!(
            points,
            [
                ('A', Cells(1)),
                ('B', Cells(1)),
                ('C', Cells(1)),
                ('D', Cells(2)),
                ('中', Cells(2)),
                ('丮', Cells(2))
            ]
        );
        assert_eq!(compress(&points).unwrap(), ranges);
        // Alike and consecutive merge; a gap or a different measure does not.
        let merged = compress(&[
            ('a', Cells(1)),
            ('b', Cells(1)),
            ('d', Cells(1)),
            ('e', Unsafe),
        ])
        .unwrap();
        assert_eq!(
            merged,
            [
                r(0x61, 0x62, Cells(1)),
                r(0x64, 0x64, Cells(1)),
                r(0x65, 0x65, Unsafe)
            ]
        );
    }

    #[test]
    fn malformed_ranges_and_points_are_refused() {
        assert_eq!(
            expand(&[r(5, 4, Cells(1))]),
            Err(TableError::Reversed { first: 5, last: 4 })
        );
        assert_eq!(
            expand(&[r(0x41, 0x45, Cells(1)), r(0x45, 0x46, Cells(1))]),
            Err(TableError::Unordered { at: 0x45 })
        );
        assert_eq!(
            expand(&[r(0x50, 0x51, Cells(1)), r(0x41, 0x42, Cells(1))]),
            Err(TableError::Unordered { at: 0x41 })
        );
        assert_eq!(
            expand(&[r(0xd800, 0xd800, Cells(1))]),
            Err(TableError::NotAScalar { at: 0xd800 })
        );
        assert_eq!(
            expand(&[r(0xd000, 0xe000, Cells(1))]),
            Err(TableError::NotAScalar { at: 0xd800 })
        );
        assert_eq!(
            expand(&[r(0x10fffe, 0x110000, Cells(1))]),
            Err(TableError::NotAScalar { at: 0x110000 })
        );
        assert_eq!(
            compress(&[('b', Cells(1)), ('a', Cells(1))]),
            Err(TableError::Unordered { at: 0x61 })
        );
        assert_eq!(
            compress(&[('a', Cells(1)), ('a', Cells(1))]),
            Err(TableError::Unordered { at: 0x61 })
        );
    }

    #[test]
    fn the_intersection_needs_one_table_for_every_path_of_every_platform() {
        assert_eq!(Intersection::of(&[], &[]), Err(TableError::NoPlatforms));
        let mut tables = all(&[A, B], &[]);
        assert!(Intersection::of(&[A, B], &tables).is_ok());
        let tmux_b = tables
            .iter()
            .position(|t| t.platform == B && t.path == TerminalPath::Tmux)
            .unwrap();
        let dropped = tables.remove(tmux_b);
        assert_eq!(
            Intersection::of(&[A, B], &tables),
            Err(TableError::MissingTable {
                platform: B.to_owned(),
                path: TerminalPath::Tmux
            })
        );
        tables.push(dropped.clone());
        tables.push(dropped);
        assert_eq!(
            Intersection::of(&[A, B], &tables),
            Err(TableError::DuplicateTable {
                platform: B.to_owned(),
                path: TerminalPath::Tmux
            })
        );
        // A table of a platform the manifest does not list is not silently left out.
        assert_eq!(
            Intersection::of(&[A], &all(&[A, B], &[])),
            Err(TableError::UnlistedPlatform(B.to_owned()))
        );
        let mut bad = all(&[A], &[("x", Cells(1))]);
        assert!(Intersection::of(&[A], &bad).is_err());
        bad[0].sequences.clear();
        bad[0].ranges.push(r(0x41, 0x41, Cells(1)));
        assert_eq!(
            Intersection::of(&[A], &bad),
            Err(TableError::Unordered { at: 0x41 })
        );
    }

    #[test]
    fn a_cluster_is_drawn_as_itself_only_where_every_table_agrees_safely() {
        let seqs = [
            (FAMILY, Cells(8)),
            ("✈\u{fe0f}", Cells(2)),
            ("👍🏽", Cells(4)),
        ];
        let mut tables = all(&[A, B], &seqs);
        // Platform B's tmux measured U+4E2D one cell (a disagreement), its SSH path a sequence unsafe, its direct
        // path never measured U+1F600 (a missing entry), and every path of A measured U+0301 as zero cells.
        for t in &mut tables {
            match (t.platform.as_str(), t.path) {
                (B, TerminalPath::Tmux) => {
                    t.ranges = vec![
                        r(0x20, 0x7e, Cells(1)),
                        r(0x4e00, 0x4e2c, Cells(2)),
                        r(0x4e2d, 0x4e2d, Cells(1)),
                        r(0x4e2e, 0x9fff, Cells(2)),
                        r(0x1f600, 0x1f64f, Cells(2)),
                    ];
                }
                (B, TerminalPath::Ssh) => {
                    t.sequences.insert("👍🏽".to_owned(), Unsafe);
                }
                (B, TerminalPath::Direct) => {
                    t.ranges.retain(|r| r.first != 0x1f600);
                    t.ranges.push(r(0x1f601, 0x1f64f, Cells(2)));
                }
                (A, _) => t.ranges.push(r(0x301, 0x301, Cells(0))),
                _ => {}
            }
            t.ranges.sort_by_key(|r| r.first);
        }
        let x = Intersection::of(&[A, B], &tables).unwrap();
        assert_eq!(x.cells("a"), Some(1));
        assert_eq!(x.cells("文"), Some(2));
        assert_eq!(x.cells("中"), None, "one path disagrees");
        assert_eq!(
            x.cells("丮"),
            Some(2),
            "the range resumes after the disagreement"
        );
        assert_eq!(x.cells("😀"), None, "one path lacks it");
        assert_eq!(x.cells("😁"), Some(2));
        assert_eq!(
            x.cells("\u{301}"),
            None,
            "zero cells, and not measured on B"
        );
        assert_eq!(x.cells(FAMILY), Some(8), "a span wider than two");
        assert_eq!(x.cells("✈\u{fe0f}"), Some(2));
        assert_eq!(x.cells("👍🏽"), None, "unsafe on one layer of one path");
        assert_eq!(x.cells("e\u{301}"), None, "a sequence no table has");
        assert_eq!(
            x.cells("\t"),
            None,
            "a control character is not in the corpus"
        );
        assert_eq!(x.draw("中"), Drawn::Fallback("<U+4E2D>".to_owned()));
        assert_eq!(
            x.draw("文"),
            Drawn::Itself {
                cluster: "文",
                span: 2
            }
        );
        assert_eq!(x.columns("中"), "<U+4E2D>".len());
        assert_eq!(x.columns(FAMILY), 8);
    }

    #[test]
    fn a_standalone_zero_width_cluster_is_its_fallback_even_where_every_table_agrees_on_it() {
        // CR-028 §4 rule 3: a standalone zero-width cluster is never presented safely, so it falls back even though
        // every path of every platform measured it alike: a single code point and a sequence of two marks.
        let marks = "\u{301}\u{302}";
        let mut tables = all(&[A, B], &[(marks, Cells(0)), ("e\u{301}", Cells(1))]);
        for t in &mut tables {
            t.ranges.push(r(0x300, 0x36f, Cells(0)));
            t.ranges.sort_by_key(|r| r.first);
        }
        let x = Intersection::of(&[A, B], &tables).unwrap();
        for c in ['\u{300}', '\u{301}', '\u{36f}'] {
            assert_eq!(x.cells(&c.to_string()), None, "U+{:04X}", u32::from(c));
        }
        assert_eq!(x.cells(marks), None, "a zero-width sequence");
        assert_eq!(x.cells("e\u{301}"), Some(1), "a mark on a base is one cell");
        assert_eq!(x.cells("~"), Some(1), "the ranges around it are kept");
        assert_eq!(x.draw("\u{301}"), Drawn::Fallback("<U+0301>".to_owned()));
        assert_eq!(x.draw(marks), Drawn::Fallback("<U+0301 U+0302>".to_owned()));
        assert_eq!(x.columns(marks), "<U+0301 U+0302>".len());
        // Laid out, it takes its fallback's cells: no head of no cells that would let the columns drift.
        for (line, want) in [
            (format!("{marks}b"), "<U+0301 U+0302>b"),
            ("\u{300}".to_owned(), "<U+0300>"),
        ] {
            let rows = x.layout(&line, 40);
            assert_eq!(rows.iter().map(|r| row_text(r)).collect::<Vec<_>>(), [want]);
            assert!(
                rows.iter()
                    .flatten()
                    .all(|p| !matches!(p.cell, Cell::Head { span: 0, .. }))
            );
        }
    }

    #[test]
    fn the_fallback_lists_every_code_point_in_upper_case_hex_of_four_digits_or_more() {
        assert_eq!(fallback("中"), "<U+4E2D>");
        assert_eq!(fallback("e\u{301}"), "<U+0065 U+0301>");
        assert_eq!(fallback("\u{1}"), "<U+0001>");
        assert_eq!(fallback("👍🏽"), "<U+1F44D U+1F3FD>");
        // Trailing VS16 stays in the reversible form (R-151). Dropping it yields `<U+2708>`.
        assert_eq!(fallback("✈\u{fe0f}"), "<U+2708 U+FE0F>");
        assert_eq!(fallback("\u{10ffff}"), "<U+10FFFF>");
        assert_eq!(
            fallback(FAMILY),
            "<U+1F468 U+200D U+1F469 U+200D U+1F467 U+200D U+1F466>"
        );
        assert!(fallback(FAMILY).chars().all(|c| FALLBACK_ASCII.contains(c)));
    }

    #[test]
    fn the_fallback_is_safe_only_when_its_ascii_is_one_cell_everywhere() {
        let mut tables = all(&[A, B], &[]);
        assert!(
            Intersection::of(&[A, B], &tables)
                .unwrap()
                .check_fallback()
                .is_empty()
        );
        let t = tables
            .iter_mut()
            .find(|t| t.platform == B && t.path == TerminalPath::SshTmux)
            .unwrap();
        t.ranges[0] = r(0x20, 0x2a, Cells(1));
        t.ranges.insert(1, r(0x2b, 0x2b, Cells(2)));
        t.ranges.insert(2, r(0x2c, 0x7e, Cells(1)));
        assert_eq!(
            Intersection::of(&[A, B], &tables).unwrap().check_fallback(),
            ['+']
        );
    }

    fn row_text(row: &[Placed<'_>]) -> String {
        row.iter()
            .map(|p| match &p.cell {
                Cell::Head { cluster, .. } => (*cluster).to_owned(),
                Cell::Continuation => String::new(),
                Cell::Fallback(c) => c.to_string(),
            })
            .collect()
    }

    #[test]
    fn layout_keeps_a_wide_cluster_and_its_continuations_in_one_row() {
        let x = Intersection::of(&[A], &all(&[A], &[(FAMILY, Cells(8))])).unwrap();
        let line = format!("ab{FAMILY}c");
        let rows = x.layout(&line, 9);
        assert_eq!(
            rows.iter().map(|r| row_text(r)).collect::<Vec<_>>(),
            ["ab", &format!("{FAMILY}c")]
        );
        assert_eq!(
            rows[1][0].cell,
            Cell::Head {
                cluster: FAMILY,
                span: 8
            }
        );
        assert!(
            rows[1][1..8]
                .iter()
                .all(|p| p.cell == Cell::Continuation && p.at == 2)
        );
        assert_eq!(
            rows[1][8],
            Placed {
                at: 2 + FAMILY.len(),
                cell: Cell::Head {
                    cluster: "c",
                    span: 1
                }
            }
        );
        // Wider than the row: its fallback, wrapped at its ASCII.
        let rows = x.layout(FAMILY, 6);
        let text: String = rows.iter().map(|r| row_text(r)).collect();
        assert_eq!(text, fallback(FAMILY));
        assert!(rows.iter().all(|r| r.len() <= 6));
        assert!(rows.iter().flatten().all(|p| p.at == 0));
    }

    #[test]
    fn layout_wraps_a_fallback_at_any_ascii_character_and_whole_wide_characters_between_rows() {
        let x = Intersection::of(&[A], &all(&[A], &[])).unwrap();
        // é (U+00E9) is not in the synthetic table: its fallback "<U+00E9>" is 8 cells.
        let rows = x.layout("中é文文", 5);
        let texts: Vec<String> = rows.iter().map(|r| row_text(r)).collect();
        assert_eq!(texts, ["中<U+", "00E9>", "文文"]);
        // Each fallback cell belongs to the cluster at byte 3; the next cluster starts after it.
        assert!(rows[0][2..].iter().chain(&rows[1]).all(|p| p.at == 3));
        assert_eq!(rows[2][0].at, 3 + "é".len());
        // A wide character that would straddle the end of a row starts the next one.
        let texts: Vec<String> = x.layout("abcd中", 5).iter().map(|r| row_text(r)).collect();
        assert_eq!(texts, ["abcd", "中"]);
        assert_eq!(x.layout("", 5), [Vec::<Placed<'_>>::new()]);
    }

    // Properties over synthetic tables of a small code point domain.

    const DOMAIN: std::ops::Range<u32> = 0x20..0x60;

    fn measure() -> impl Strategy<Value = Measure> {
        prop_oneof![4 => (0u16..5).prop_map(Cells), 1 => Just(Unsafe)]
    }

    /// Points of the domain, each kept or left out, with a measure.
    fn points() -> impl Strategy<Value = Vec<(char, Measure)>> {
        proptest::collection::vec(proptest::option::weighted(0.8, measure()), DOMAIN.len())
            .prop_map(|v| {
                DOMAIN
                    .zip(v)
                    .filter_map(|(at, m)| Some((char::from_u32(at)?, m?)))
                    .collect()
            })
    }

    fn runner(seed: &[u8; 32]) -> TestRunner {
        let config = Config {
            cases: 512,
            failure_persistence: None,
            ..Config::default()
        };
        TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, seed))
    }

    #[test]
    fn compressing_is_lossless_and_leaves_no_two_ranges_that_could_merge() {
        runner(b"hoh-m4t07-s0-width-compress-0001")
            .run(&points(), |points| {
                let ranges = compress(&points).unwrap();
                prop_assert_eq!(expand(&ranges).unwrap(), points);
                for pair in ranges.windows(2) {
                    prop_assert!(
                        pair[0].last + 1 < pair[1].first || pair[0].measure != pair[1].measure
                    );
                }
                Ok(())
            })
            .unwrap();
    }

    /// What a table has for a point or a sequence: a measure, or no entry.
    fn entry() -> impl Strategy<Value = Option<Measure>> {
        proptest::option::weighted(0.85, measure())
    }

    /// The base every table starts from: runs of one entry across the domain, as a measurer's ranges are.
    fn base_points() -> impl Strategy<Value = Vec<Option<Measure>>> {
        proptest::collection::vec((1usize..10, entry()), DOMAIN.len()).prop_map(|runs| {
            runs.into_iter()
                .flat_map(|(n, m)| std::iter::repeat_n(m, n))
                .take(DOMAIN.len())
                .collect()
        })
    }

    const SEQUENCES: &[&str] = &[
        "e\u{301}",
        "\u{301}\u{302}",
        "👍🏽",
        "✈\u{fe0f}",
        "🇺🇸",
        FAMILY,
    ];

    /// One table's own changes to the base: points and sequences it measured otherwise or not at all, and the
    /// points where it cuts a range although the measure goes on (a measurer need not write the fewest ranges).
    #[derive(Debug, Clone)]
    struct Perturbation {
        points: Vec<(usize, Option<Measure>)>,
        sequences: Vec<(usize, Option<Measure>)>,
        cuts: Vec<u32>,
    }

    fn perturbation() -> impl Strategy<Value = Perturbation> {
        (
            proptest::collection::vec((0..DOMAIN.len(), entry()), 0..4),
            proptest::collection::vec((0..SEQUENCES.len(), entry()), 0..2),
            proptest::collection::vec(DOMAIN, 0..4),
        )
            .prop_map(|(points, sequences, cuts)| Perturbation {
                points,
                sequences,
                cuts,
            })
    }

    /// `base` with each change applied.
    fn perturbed(
        base: &[Option<Measure>],
        changes: &[(usize, Option<Measure>)],
    ) -> Vec<Option<Measure>> {
        let mut out = base.to_vec();
        for (i, m) in changes {
            out[*i] = m.clone();
        }
        out
    }

    /// The ranges of the domain's `points`, cut at `cuts` inside a range.
    fn ranges_cut(points: &[Option<Measure>], cuts: &[u32]) -> Vec<Range> {
        let measured: Vec<(char, Measure)> = DOMAIN
            .zip(points)
            .filter_map(|(at, m)| Some((char::from_u32(at)?, m.clone()?)))
            .collect();
        let mut ranges = compress(&measured).unwrap();
        for &cut in cuts {
            if let Some(i) = ranges.iter().position(|r| r.first < cut && cut <= r.last) {
                let whole = ranges[i].clone();
                ranges[i].last = cut - 1;
                ranges.insert(
                    i + 1,
                    Range {
                        first: cut,
                        ..whole
                    },
                );
            }
        }
        assert_eq!(expand(&ranges).unwrap(), measured, "a cut changes no point");
        ranges
    }

    /// How often the generated cases have what the intersection must get right.
    #[derive(Debug, Default)]
    struct Seen {
        /// Some code point is drawn as itself.
        drawn: usize,
        /// A range of the intersection spans a cut of some table's ranges.
        merged: usize,
        /// A table's range of one cell or more is drawn as itself in part only.
        split: usize,
        /// Every table measured some code point as zero cells.
        zero_agreed: usize,
        /// Some sequence is drawn as itself.
        sequence_drawn: usize,
        /// Every table measured some sequence as zero cells.
        sequence_zero_agreed: usize,
    }

    /// The single-entry intersection: drawn as itself only where every table has the same measure of a cell or more.
    fn agreed(each: &[Option<Measure>]) -> Option<u16> {
        match &each[0] {
            Some(Cells(n)) if *n > 0 && each.iter().all(|m| m == &each[0]) => Some(*n),
            _ => None,
        }
    }

    #[test]
    fn the_range_intersection_is_the_intersection_of_every_code_point() {
        // Eight tables (two platforms, four paths) from one shared base, each with its own changes: most entries
        // agree, so the intersection has ranges to merge, split and refuse, not only nothing in common.
        let case = (
            base_points(),
            proptest::collection::vec(entry(), SEQUENCES.len()),
            proptest::collection::vec(perturbation(), 8),
        );
        let seen = std::cell::RefCell::new(Seen::default());
        runner(b"hoh-m4t07-s0-width-intersect-002")
            .run(&case, |(base, base_sequences, changes)| {
                let measured: Vec<Vec<Option<Measure>>> = changes
                    .iter()
                    .map(|c| perturbed(&base, &c.points))
                    .collect();
                let sequences: Vec<Vec<Option<Measure>>> = changes
                    .iter()
                    .map(|c| perturbed(&base_sequences, &c.sequences))
                    .collect();
                let tables: Vec<PathTable> = changes
                    .iter()
                    .enumerate()
                    .map(|(i, c)| PathTable {
                        platform: [A, B][i / 4].to_owned(),
                        path: PATHS[i % 4],
                        ranges: ranges_cut(&measured[i], &c.cuts),
                        sequences: SEQUENCES
                            .iter()
                            .zip(&sequences[i])
                            .filter_map(|(s, m)| Some(((*s).to_owned(), m.clone()?)))
                            .collect(),
                    })
                    .collect();
                let x = Intersection::of(&[A, B], &tables).unwrap();
                let mut seen = seen.borrow_mut();
                let mut zero_agreed = false;
                for (k, at) in DOMAIN.enumerate() {
                    let c = char::from_u32(at).unwrap();
                    let each: Vec<Option<Measure>> =
                        measured.iter().map(|m| m[k].clone()).collect();
                    let want = agreed(&each);
                    prop_assert_eq!(x.cells(&c.to_string()), want, "at U+{:04X}", at);
                    zero_agreed |= each.iter().all(|m| *m == Some(Cells(0)));
                }
                let (mut sequence_drawn, mut sequence_zero_agreed) = (false, false);
                for (k, s) in SEQUENCES.iter().enumerate() {
                    let each: Vec<Option<Measure>> =
                        sequences.iter().map(|m| m[k].clone()).collect();
                    let want = agreed(&each);
                    prop_assert_eq!(x.cells(s), want, "sequence {:?}", s);
                    sequence_drawn |= want.is_some();
                    sequence_zero_agreed |= each.iter().all(|m| *m == Some(Cells(0)));
                }
                // The intersection's ranges are ascending, of a cell or more, and merged wherever they meet alike.
                for pair in x.ranges.windows(2) {
                    prop_assert!(pair[0].1 < pair[1].0);
                    prop_assert!(pair[0].1 + 1 < pair[1].0 || pair[0].2 != pair[1].2);
                }
                prop_assert!(x.ranges.iter().all(|r| r.0 <= r.1 && r.2 > 0));
                let drawn = |at: u32| x.cells(&char::from_u32(at).unwrap().to_string()).is_some();
                seen.drawn += usize::from(!x.ranges.is_empty());
                seen.merged += usize::from(x.ranges.iter().any(|o| {
                    tables
                        .iter()
                        .flat_map(|t| &t.ranges)
                        .any(|r| o.0 < r.first && r.first <= o.1)
                }));
                seen.split += usize::from(tables.iter().flat_map(|t| &t.ranges).any(|r| {
                    let inside = (r.first..=r.last).filter(|at| drawn(*at)).count();
                    matches!(r.measure, Cells(n) if n > 0)
                        && inside > 0
                        && inside <= (r.last - r.first) as usize
                }));
                seen.zero_agreed += usize::from(zero_agreed);
                seen.sequence_drawn += usize::from(sequence_drawn);
                seen.sequence_zero_agreed += usize::from(sequence_zero_agreed);
                Ok(())
            })
            .unwrap();
        // Each happened in a good share of the 512 cases, not by luck in one.
        let seen = seen.into_inner();
        for (what, n) in [
            ("drawn", seen.drawn),
            ("merged", seen.merged),
            ("split", seen.split),
            ("zero agreed", seen.zero_agreed),
            ("sequence drawn", seen.sequence_drawn),
            ("sequence zero agreed", seen.sequence_zero_agreed),
        ] {
            assert!(n >= 64, "{what} in only {n} cases: {seen:?}");
        }
    }

    /// The code points a fallback names, read back.
    fn read_back(text: &str) -> Option<String> {
        text.strip_prefix('<')?
            .strip_suffix('>')?
            .split(' ')
            .map(|p| {
                let hex = p.strip_prefix("U+")?;
                (hex.len() >= 4
                    && hex
                        .chars()
                        .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()))
                .then(|| u32::from_str_radix(hex, 16).ok().and_then(char::from_u32))
                .flatten()
            })
            .collect()
    }

    #[test]
    fn a_fallback_reads_back_to_its_cluster_and_lays_out_within_the_width() {
        let clusters = proptest::collection::vec(any::<char>(), 1..6)
            .prop_map(|c| c.into_iter().collect::<String>());
        let x = Intersection::of(&[A], &all(&[A], &[])).unwrap();
        runner(b"hoh-m4t07-s0-width-fallback-0001")
            .run(&(clusters, 1usize..12), |(cluster, width)| {
                let f = fallback(&cluster);
                prop_assert_eq!(read_back(&f), Some(cluster.clone()));
                prop_assert!(f.is_ascii());
                // Laid out: rows of at most `width` cells that read back to each cluster as drawn, in order.
                let rows = x.layout(&cluster, width);
                prop_assert!(rows.iter().all(|r| r.len() <= width));
                let drawn: String = cluster
                    .graphemes(true)
                    .map(|g| match x.draw(g) {
                        Drawn::Itself { cluster, span } if usize::from(span) <= width => {
                            cluster.to_owned()
                        }
                        _ => fallback(g),
                    })
                    .collect();
                prop_assert_eq!(rows.iter().map(|r| row_text(r)).collect::<String>(), drawn);
                Ok(())
            })
            .unwrap();
    }

    fn last_col_unsafe(span: u16) -> Measure {
        Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(span),
            non_zero: CaseResult::Safe(span),
            concatenation: CaseResult::Safe(span),
            last_column: CaseResult::Unsafe(vec!["last-column-span-drift".to_owned()]),
        }))
    }

    fn concat_unsafe(span: u16) -> Measure {
        Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(span),
            non_zero: CaseResult::Safe(span),
            concatenation: CaseResult::Unsafe(vec!["neighbour-dependent-span".to_owned()]),
            last_column: CaseResult::Safe(span),
        }))
    }

    fn concat_and_last_col_unsafe(span: u16) -> Measure {
        Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(span),
            non_zero: CaseResult::Safe(span),
            concatenation: CaseResult::Unsafe(vec!["neighbour-dependent-span".to_owned()]),
            last_column: CaseResult::Unsafe(vec!["last-column-span-drift".to_owned()]),
        }))
    }

    fn start_unsafe() -> Measure {
        Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Unsafe(vec!["occupied-cells-exceed-span".to_owned()]),
            non_zero: CaseResult::Safe(2),
            concatenation: CaseResult::Safe(2),
            last_column: CaseResult::Safe(2),
        }))
    }

    fn non_zero_unsafe(span: u16) -> Measure {
        Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(span),
            non_zero: CaseResult::Unsafe(vec!["left-neighbour-changed".to_owned()]),
            concatenation: CaseResult::Safe(span),
            last_column: CaseResult::Safe(span),
        }))
    }

    fn unequal_span_last_col_unsafe(start: u16, non_zero: u16, concatenation: u16) -> Measure {
        Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(start),
            non_zero: CaseResult::Safe(non_zero),
            concatenation: CaseResult::Safe(concatenation),
            last_column: CaseResult::Unsafe(vec!["last-column-span-drift".to_owned()]),
        }))
    }

    #[test]
    fn decision_2_eligibility_and_both_constant_values_on_synthetic_tables() {
        // Synthetic clusters with no VS16/Unicode-category special-casing: eligibility depends
        // solely on the four per-case results across every platform x every path.
        let seq_ok2 = "ab"; // span 2, last-column-only unsafe on tmux/ssh-tmux -> eligible
        let seq_ok3 = "cd"; // span 3, last-column-only unsafe on platform B tmux -> eligible
        let seq_span1 = "ef"; // span 1, last-column-only unsafe -> NOT eligible (span < 2)
        let seq_concat = "gh"; // span 4, concatenation-only unsafe -> NOT eligible
        let seq_both = "ij"; // span 2, concatenation + last-column unsafe -> NOT eligible
        let seq_start = "kl"; // start unsafe -> NOT eligible
        let seq_nz = "mn"; // non-zero start unsafe -> NOT eligible
        let seq_disagree = "op"; // platform A span 2, platform B span 3 -> NOT eligible
        let seq_missing = "qr"; // missing on platform B direct -> NOT eligible
        let seq_plain_unsafe = "st"; // plain Unsafe (no per-case result) on B ssh -> NOT eligible
        let seq_plain_safe = "uv"; // safe everywhere -> rule-3 safe (not exception)
        let seq_unequal_nz = "wx"; // Safe(2)/Safe(3)/Safe(2)/last-col Unsafe -> NOT eligible (T07S4B1-200)
        let seq_unequal_cc = "yz"; // Safe(2)/Safe(2)/Safe(3)/last-col Unsafe -> NOT eligible (T07S4B1-200)

        let base_seqs = [
            (seq_ok2, Cells(2)),
            (seq_ok3, Cells(3)),
            (seq_span1, Cells(1)),
            (seq_concat, Cells(4)),
            (seq_both, Cells(2)),
            (seq_start, Cells(2)),
            (seq_nz, Cells(2)),
            (seq_disagree, Cells(2)),
            (seq_missing, Cells(2)),
            (seq_plain_unsafe, Cells(2)),
            (seq_plain_safe, Cells(2)),
            (seq_unequal_nz, Cells(2)),
            (seq_unequal_cc, Cells(2)),
        ];
        let mut tables = all(&[A, B], &base_seqs);
        for t in &mut tables {
            // Single code points: U+3400 eligible span 2, U+3401 span 1 last-col unsafe (ineligible),
            // U+3402 unequal non-zero span last-col unsafe (ineligible, T07S4B1-200).
            let cp_3400 = if matches!(t.path, TerminalPath::Tmux | TerminalPath::SshTmux) {
                last_col_unsafe(2)
            } else {
                Cells(2)
            };
            let cp_3401 = if t.path == TerminalPath::Tmux {
                last_col_unsafe(1)
            } else {
                Cells(1)
            };
            let cp_3402 = if t.path == TerminalPath::Tmux {
                unequal_span_last_col_unsafe(2, 3, 2)
            } else {
                Cells(2)
            };
            t.ranges.push(r(0x3400, 0x3400, cp_3400));
            t.ranges.push(r(0x3401, 0x3401, cp_3401));
            t.ranges.push(r(0x3402, 0x3402, cp_3402));
            t.ranges.sort_by_key(|x| x.first);

            if matches!(t.path, TerminalPath::Tmux | TerminalPath::SshTmux) {
                t.sequences.insert(seq_ok2.to_owned(), last_col_unsafe(2));
                t.sequences.insert(seq_span1.to_owned(), last_col_unsafe(1));
                t.sequences.insert(seq_concat.to_owned(), concat_unsafe(4));
                t.sequences
                    .insert(seq_both.to_owned(), concat_and_last_col_unsafe(2));
                t.sequences.insert(seq_start.to_owned(), start_unsafe());
                t.sequences.insert(seq_nz.to_owned(), non_zero_unsafe(2));
                t.sequences.insert(
                    seq_unequal_nz.to_owned(),
                    unequal_span_last_col_unsafe(2, 3, 2),
                );
                t.sequences.insert(
                    seq_unequal_cc.to_owned(),
                    unequal_span_last_col_unsafe(2, 2, 3),
                );
            }
            if t.platform == B {
                t.sequences
                    .insert(seq_disagree.to_owned(), last_col_unsafe(3));
                if t.path == TerminalPath::Tmux {
                    t.sequences.insert(seq_ok3.to_owned(), last_col_unsafe(3));
                }
                if t.path == TerminalPath::Direct {
                    t.sequences.remove(seq_missing);
                }
                if t.path == TerminalPath::Ssh {
                    t.sequences.insert(seq_plain_unsafe.to_owned(), Unsafe);
                }
            }
        }

        let opt_a = Intersection::build::<false>(&[A, B], &tables).unwrap();
        let opt_b = Intersection::build::<true>(&[A, B], &tables).unwrap();
        let prod = Intersection::of(&[A, B], &tables).unwrap();

        const {
            assert!(!ADOPTS_LAST_COLUMN_EXCEPTION);
        }
        assert_eq!(prod, opt_a);

        // Eligible items: eligibility is computed under BOTH values; cells() depends on ADOPT.
        for (cluster, span) in [(seq_ok2, 2), (seq_ok3, 3), ("\u{3400}", 2)] {
            assert_eq!(
                opt_a.last_column_eligible_cells(cluster),
                Some(span),
                "opt_a eligibility for {cluster:?}"
            );
            assert_eq!(
                opt_b.last_column_eligible_cells(cluster),
                Some(span),
                "opt_b eligibility for {cluster:?}"
            );
            assert_eq!(
                opt_a.cells(cluster),
                None,
                "opt_a must fall back {cluster:?}"
            );
            assert_eq!(
                opt_a.draw(cluster),
                Drawn::Fallback(fallback(cluster)),
                "opt_a draw for {cluster:?}"
            );
            assert_eq!(
                opt_b.cells(cluster),
                Some(span),
                "opt_b must draw as-is {cluster:?}"
            );
            assert_eq!(
                opt_b.draw(cluster),
                Drawn::Itself { cluster, span },
                "opt_b draw for {cluster:?}"
            );
        }

        // Plain rule-3 safe items: safe under BOTH, not marked as exception-eligible.
        for (cluster, span) in [(seq_plain_safe, 2), ("a", 1), ("中", 2)] {
            assert_eq!(opt_a.last_column_eligible_cells(cluster), None);
            assert_eq!(opt_b.last_column_eligible_cells(cluster), None);
            assert_eq!(opt_a.cells(cluster), Some(span));
            assert_eq!(opt_b.cells(cluster), Some(span));
        }

        // Every ineligible case falls back under BOTH false and true.
        for cluster in [
            seq_span1,
            "\u{3401}",
            "\u{3402}",
            seq_concat,
            seq_both,
            seq_start,
            seq_nz,
            seq_disagree,
            seq_missing,
            seq_plain_unsafe,
            seq_unequal_nz,
            seq_unequal_cc,
        ] {
            assert_eq!(
                opt_a.last_column_eligible_cells(cluster),
                None,
                "must not be eligible: {cluster:?}"
            );
            assert_eq!(
                opt_b.last_column_eligible_cells(cluster),
                None,
                "must not be eligible: {cluster:?}"
            );
            assert_eq!(opt_a.cells(cluster), None, "opt_a fallback: {cluster:?}");
            assert_eq!(opt_b.cells(cluster), None, "opt_b fallback: {cluster:?}");
        }
    }

    #[test]
    fn decision_2_on_committed_tables_exercises_both_constant_values() {
        let raw: [&[u8]; 4] = [
            include_bytes!(
                "../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"
            ),
            include_bytes!("../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh.json"),
            include_bytes!("../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json"),
            include_bytes!(
                "../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh-tmux.json"
            ),
        ];
        let tables: Vec<PathTable> = raw
            .into_iter()
            .map(|b| PathTable::from_measurements_json(b).unwrap())
            .collect();
        let platforms = ["ubuntu-26.04-x86_64"];
        let opt_a = Intersection::build::<false>(&platforms, &tables).unwrap();
        let opt_b = Intersection::build::<true>(&platforms, &tables).unwrap();

        // Last-column-only unsafe span-2 cluster: eligible under both, drawn as-is only when adopted.
        assert_eq!(opt_a.last_column_eligible_cells("✈\u{fe0f}"), Some(2));
        assert_eq!(opt_b.last_column_eligible_cells("✈\u{fe0f}"), Some(2));
        assert_eq!(opt_a.cells("✈\u{fe0f}"), None);
        assert_eq!(opt_b.cells("✈\u{fe0f}"), Some(2));

        // Concatenation-only, concatenation+last-column, and start-unsafe stay fallback under both.
        for cluster in ["👍🏻", "🇺🇸", "👩\u{200d}💻"] {
            assert_eq!(opt_a.last_column_eligible_cells(cluster), None);
            assert_eq!(opt_a.cells(cluster), None);
            assert_eq!(opt_b.cells(cluster), None);
        }
        // Plain safe clusters stay safe under both.
        assert_eq!(opt_a.cells("中"), Some(2));
        assert_eq!(opt_b.cells("中"), Some(2));
        assert_eq!(
            opt_a.last_column_eligible_count(),
            opt_b.last_column_eligible_count()
        );
        assert!(opt_a.last_column_eligible_count() > 0);
    }

    #[test]
    fn malformed_per_case_entries_are_refused_by_intersection() {
        let bad_all_safe = Measure::UnsafeCases(Arc::new(CaseResults::all_safe(2)));
        let bad_empty_reason = Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(2),
            non_zero: CaseResult::Safe(2),
            concatenation: CaseResult::Safe(2),
            last_column: CaseResult::Unsafe(vec![]),
        }));
        let bad_zero_span = Measure::UnsafeCases(Arc::new(CaseResults {
            start: CaseResult::Safe(0),
            non_zero: CaseResult::Safe(0),
            concatenation: CaseResult::Safe(0),
            last_column: CaseResult::Unsafe(vec!["drift".to_owned()]),
        }));
        for bad in [bad_all_safe, bad_empty_reason, bad_zero_span] {
            let mut tables = all(&[A], &[("ab", Cells(2))]);
            tables[0].sequences.insert("ab".to_owned(), bad.clone());
            assert!(matches!(
                Intersection::of(&[A], &tables),
                Err(TableError::InvalidMeasurements(_))
            ));
            let mut range_tables = all(&[A], &[]);
            range_tables[0].ranges.push(r(0x3400, 0x3400, bad));
            range_tables[0].ranges.sort_by_key(|x| x.first);
            assert!(matches!(
                Intersection::of(&[A], &range_tables),
                Err(TableError::InvalidMeasurements(_))
            ));
        }
    }

    #[test]
    fn smaller_non_zero_or_concat_span_disqualifies_decision_2_exception() {
        // T07S4B1-302: kills mutant R5 (`nz <= s && cc <= s` in `intersect_item`).
        // Start span is 3 while non_zero or concatenation has a strictly smaller Safe span (2).
        let seq_smaller_nz = "AB";
        let seq_smaller_cc = "CD";
        let base_seqs = [(seq_smaller_nz, Cells(3)), (seq_smaller_cc, Cells(3))];
        let mut tables = all(&[A, B], &base_seqs);
        for t in &mut tables {
            let cp_3403 = if t.path == TerminalPath::Tmux {
                unequal_span_last_col_unsafe(3, 2, 3)
            } else {
                Cells(3)
            };
            let cp_3404 = if t.path == TerminalPath::Tmux {
                unequal_span_last_col_unsafe(3, 3, 2)
            } else {
                Cells(3)
            };
            t.ranges.push(r(0x3403, 0x3403, cp_3403));
            t.ranges.push(r(0x3404, 0x3404, cp_3404));
            t.ranges.sort_by_key(|x| x.first);
            if matches!(t.path, TerminalPath::Tmux | TerminalPath::SshTmux) {
                t.sequences.insert(
                    seq_smaller_nz.to_owned(),
                    unequal_span_last_col_unsafe(3, 2, 3),
                );
                t.sequences.insert(
                    seq_smaller_cc.to_owned(),
                    unequal_span_last_col_unsafe(3, 3, 2),
                );
            }
        }

        let opt_a = Intersection::build::<false>(&[A, B], &tables).unwrap();
        let opt_b = Intersection::build::<true>(&[A, B], &tables).unwrap();

        for cluster in [seq_smaller_nz, seq_smaller_cc, "\u{3403}", "\u{3404}"] {
            assert_eq!(
                opt_a.last_column_eligible_cells(cluster),
                None,
                "smaller non-zero/concat span must not qualify under ADOPT=false: {cluster:?}"
            );
            assert_eq!(
                opt_b.last_column_eligible_cells(cluster),
                None,
                "smaller non-zero/concat span must not qualify under ADOPT=true: {cluster:?}"
            );
            assert_eq!(opt_a.cells(cluster), None);
            assert_eq!(opt_b.cells(cluster), None);
        }
    }
}

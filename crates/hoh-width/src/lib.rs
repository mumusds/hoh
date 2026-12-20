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

#![no_std]
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};
use unicode_segmentation::UnicodeSegmentation;

pub mod classify;
pub mod embedded;
pub mod observed;
mod width_serde;

// Always loaded so the lib, dev and release dep-info list the same src files (W3).
// Each file's tests are `#[cfg(test)]` and are not in the production binary.
mod client_tests;

pub use classify::{CaseResult, CaseResults};

/// The terminal paths every platform is measured on (CR-028 §4 four-path table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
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

pub(crate) type SpanRanges = Vec<(u32, u32, u16)>;

/// The intersection of every platform's every path table: what the renderer draws with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intersection {
    /// `(first, last, cells)`, ascending: single code points drawn as themselves under rule 3
    /// (plus CR-048 decision 2 when `ADOPTS_LAST_COLUMN_EXCEPTION` is true).
    pub(crate) ranges: SpanRanges,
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
    /// The production intersection of every embedded platform and path.
    ///
    /// Built on each call. A `OnceLock` cannot live in this `no_std` crate, and an inherent
    /// method cannot be added from `hoh-client` (the type is defined here). Callers that
    /// used the old `&'static` cache still receive the same intersection.
    pub fn embedded() -> Result<Self, TableError> {
        embedded::build_production_intersection()
    }

    /// The intersection of `tables`, which must be exactly one for each of the four paths of each of `platforms`.
    pub fn of(platforms: &[&str], tables: &[PathTable]) -> Result<Self, TableError> {
        Self::build::<ADOPTS_LAST_COLUMN_EXCEPTION>(platforms, tables)
    }

    // Private to this module. Client tests outside `width` call `build_for_client_tests`,
    // which is compiled only for `cfg(test)`.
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
        match self.cells(cluster) {
            Some(span) => usize::from(span),
            None => fallback(cluster).len(),
        }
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
                        rows.push(core::mem::take(&mut row));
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
                            rows.push(core::mem::take(&mut row));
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

/// Client tests outside `width` instantiate both const values through this name.
/// `cfg(test)` keeps it out of production builds, and W9 locks production edges.
/// Amendment 10 C1: the attribute stays on an item at brace depth 0.
#[cfg(test)]
impl Intersection {
    pub(crate) fn build_for_client_tests<const ADOPT_LAST_COLUMN: bool>(
        platforms: &[&str],
        tables: &[PathTable],
    ) -> Result<Self, TableError> {
        Self::build::<ADOPT_LAST_COLUMN>(platforms, tables)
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
fn intersect_item(each: &[Option<&Measure>]) -> ItemVerdict {
    let mut common_span: Option<u16> = None;
    let mut any_last_column_unsafe = false;
    let mut seen_any = false;

    for entry in each {
        let entry = *entry;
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
        let mut measures = Vec::with_capacity(tables.len());
        for t in tables {
            let i = t.ranges.partition_point(|r| r.last < from);
            measures.push(
                t.ranges
                    .get(i)
                    .filter(|r| r.first <= from)
                    .map(|r| &r.measure),
            );
        }
        let verdict = intersect_item(&measures);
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
        let mut measures = Vec::with_capacity(tables.len());
        for t in tables {
            measures.push(t.sequences.get(s));
        }
        match intersect_item(&measures) {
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

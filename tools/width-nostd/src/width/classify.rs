//! Single-source observation snapshot model and safety classifier shared by the terminal-width measurer
//! (`tools/terminal-width/examples/measure/terminal.rs`) and `hoh-client`'s table loader (`width/observed.rs`)
//! (CR-028 §4 rule 2, CR-048 decisions 1 and 2).
//!
//! No width library lives here: every span and safety verdict comes solely from the recorded outer terminal cells,
//! optional pane capture, and cursor/DSR coordinates.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

/// Fixed measurement grid and ASCII ruler (must match `hoh_terminal_width::{ROWS, COLUMNS, RULER}`).
pub const ROWS: u16 = 8;
pub const COLUMNS: u16 = 128;
pub const RULER: &str = "0123456789";

/// Canonical `(start, copies)` order for the four measurement cases:
/// start `(1, 0)` x1, non-zero start `(1, 5)` x1, concatenation `(1, 5)` x2, last column `(1, 127)` x1.
pub const CANONICAL_CASES: [([u16; 2], u16); 4] =
    [([1, 0], 1), ([1, 5], 1), ([1, 5], 2), ([1, COLUMNS - 1], 1)];

/// Why a snapshot could not be decoded or classified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifyError(String);

impl ClassifyError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ClassifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ClassifyError {}

/// Positive values are literal Unicode scalars; `-1`, `-2`, ... refer to the corresponding code point of the item.
/// This reversible substitution allows adjacent single-code-point measurements to share an observation template.
pub fn encode(text: &str, item: &[u32]) -> Vec<i64> {
    text.chars()
        .map(|c| {
            let cp = u32::from(c);
            item.iter()
                .position(|&i| i == cp)
                .map_or(i64::from(cp), |i| -(i as i64) - 1)
        })
        .collect()
}

pub fn decode(tokens: &[i64], item: &[u32]) -> Result<String, ClassifyError> {
    tokens
        .iter()
        .map(|&token| {
            let cp = if token < 0 {
                let idx = usize::try_from(-token - 1)
                    .map_err(|_| ClassifyError::new("invalid item reference"))?;
                *item
                    .get(idx)
                    .ok_or_else(|| ClassifyError::new("invalid item reference"))?
            } else {
                u32::try_from(token).map_err(|_| ClassifyError::new("invalid scalar token"))?
            };
            char::from_u32(cp).ok_or_else(|| ClassifyError::new("invalid scalar"))
        })
        .collect()
}

pub fn text(item: &[u32]) -> Result<String, ClassifyError> {
    item.iter()
        .map(|&cp| char::from_u32(cp).ok_or_else(|| ClassifyError::new("invalid corpus scalar")))
        .collect()
}

/// A real vt100 cell: row, column, its exact contents (reversibly encoded), wide and continuation flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell(pub u16, pub u16, pub Vec<i64>, pub bool, pub bool);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub cursor: [u16; 2],
    pub cells: Vec<Cell>,
}

/// tmux's own grid, from capture-pane, not re-parsed with vt100. A capture row preserves the stored cell text;
/// the independent DSR and display-message cursors supply its measured span. No width library decodes its rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pane {
    pub origin: [u16; 2],
    pub cursor: [u16; 2],
    pub rows: Vec<Vec<i64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub outer: Screen,
    pub pane: Option<Pane>,
    pub dsr: Option<[u16; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub start: [u16; 2],
    pub copies: u16,
    pub before_ruler: Stage,
    pub after_ruler: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    /// `None` is Unsafe. Numeric values only come from observed cursor differences and checked cells.
    pub cells: Option<u16>,
    pub unsafe_reasons: Vec<String>,
    pub cases: Vec<Case>,
}

/// Result of one measurement case (start, non-zero start, concatenation, or last column).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CaseResult {
    Safe(u16),
    Unsafe(Vec<String>),
}

/// Per-case results for the four measurement cases of one item, in canonical order
/// (CR-028 §4 rule 2, CR-048 decision 2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaseResults {
    pub start: CaseResult,
    pub non_zero: CaseResult,
    pub concatenation: CaseResult,
    pub last_column: CaseResult,
}

impl CaseResults {
    pub fn all_safe(span: u16) -> Self {
        Self {
            start: CaseResult::Safe(span),
            non_zero: CaseResult::Safe(span),
            concatenation: CaseResult::Safe(span),
            last_column: CaseResult::Safe(span),
        }
    }

    /// True when every case is `Safe(n)` with `n > 0` or `Unsafe(reasons)` with nonempty reasons.
    pub fn is_well_formed(&self) -> bool {
        [
            &self.start,
            &self.non_zero,
            &self.concatenation,
            &self.last_column,
        ]
        .into_iter()
        .all(|c| match c {
            CaseResult::Safe(n) => *n > 0,
            CaseResult::Unsafe(reasons) => {
                !reasons.is_empty() && reasons.iter().all(|r| !r.is_empty())
            }
        })
    }

    /// True when at least one of the four cases carries an unsafe reason.
    pub fn has_any_unsafe(&self) -> bool {
        matches!(self.start, CaseResult::Unsafe(_))
            || matches!(self.non_zero, CaseResult::Unsafe(_))
            || matches!(self.concatenation, CaseResult::Unsafe(_))
            || matches!(self.last_column, CaseResult::Unsafe(_))
    }

    /// All unsafe reasons across the four cases, sorted and deduplicated.
    pub fn union_reasons(&self) -> BTreeSet<String> {
        let mut union = BTreeSet::new();
        for case in [
            &self.start,
            &self.non_zero,
            &self.concatenation,
            &self.last_column,
        ] {
            if let CaseResult::Unsafe(reasons) = case {
                for r in reasons {
                    union.insert(r.clone());
                }
            }
        }
        union
    }
}

/// Full classification of an item's case snapshots: merged verdict plus each case's own result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    pub cells: Option<u16>,
    pub unsafe_reasons: Vec<String>,
    pub cases: Vec<CaseResult>,
}

fn position(cursor: [u16; 2]) -> i32 {
    i32::from(cursor[0]) * i32::from(COLUMNS) + i32::from(cursor[1])
}

/// Evaluate the measurer's safety predicates per case and return both the per-case results and their union.
/// This is the single source of truth shared by `classify()` (used by the measurer) and the table loader.
pub fn classify_cases(cases: &[Case], item: &[u32]) -> Result<Classified, ClassifyError> {
    let first = cases
        .first()
        .ok_or_else(|| ClassifyError::new("no measurement cases"))?;
    let span = position(local_stage(&first.before_ruler).outer.cursor) - position(first.start);
    let original = text(item)?;

    let mut merged = BTreeSet::new();
    let mut per_case = Vec::with_capacity(cases.len());

    for (index, case) in cases.iter().enumerate() {
        let mut reasons = BTreeSet::new();
        if index == 0 && span <= 0 {
            reasons.insert("zero-or-negative-span".to_owned());
        }
        let before = &case.before_ruler;
        let after = &case.after_ruler;
        for stage in [before, after] {
            if let Some(pane) = &stage.pane {
                let absolute = [
                    pane.cursor[0] + pane.origin[0],
                    pane.cursor[1] + pane.origin[1],
                ];
                let visible = |cursor: [u16; 2]| {
                    [
                        cursor[0],
                        cursor[1].min(pane.origin[1].saturating_add(COLUMNS - 1)),
                    ]
                };
                if visible(stage.outer.cursor) != visible(absolute)
                    || stage.dsr != Some(pane.cursor)
                {
                    reasons.insert("layer-cursors-disagree".to_owned());
                }
                // Compare the actual displayed row contents, including truncation or replacement by a wrapper.
                if pane.rows.len() != usize::from(ROWS) {
                    reasons.insert("layer-cells-disagree".to_owned());
                }
                for (row, captured) in pane.rows.iter().enumerate() {
                    let line = outer_line(&stage.outer, row as u16, pane.origin, item)?;
                    if line.trim_end_matches(' ') != decode(captured, item)?.trim_end_matches(' ') {
                        reasons.insert("layer-cells-disagree".to_owned());
                    }
                }
            } else if stage.dsr.is_some_and(|dsr| dsr != stage.outer.cursor) {
                reasons.insert("dsr-cursor-disagrees".to_owned());
            }
        }
        // Geometry below is pane-relative. Keep the original absolute snapshots in the returned observation.
        let before = local_stage(before);
        let after = local_stage(after);
        let delta = position(logical_cursor(&before)) - position(case.start);
        if index < 3 {
            if delta != span * i32::from(case.copies) {
                reasons.insert("neighbour-dependent-span".to_owned());
            }
        } else {
            // A wide head cannot fit in the last column: its observed gap adds exactly one cell.
            // A narrow head stays in that column. Neither geometry may change the measured span.
            let at_start = before
                .outer
                .cells
                .iter()
                .find(|cell| [cell.0, cell.1] == case.start);
            // A wrapped wide head is a two-cell glyph: its continuation cell sits beside it on the next row.
            // A narrow glyph merely marked wide, without that pair, is a capture fault and not a wrap
            // (M4T07S4A-401); vt100 always writes the continuation beside a wide head.
            let wrapped_wide = span >= 2
                && at_start.is_none()
                && before
                    .outer
                    .cells
                    .iter()
                    .any(|cell| [cell.0, cell.1] == [case.start[0] + 1, 0] && cell.3)
                && before
                    .outer
                    .cells
                    .iter()
                    .any(|cell| [cell.0, cell.1] == [case.start[0] + 1, 1] && cell.4);
            if !(at_start.is_some() || wrapped_wide) || delta != span + i32::from(wrapped_wide) {
                reasons.insert("last-column-span-drift".to_owned());
            }
        }
        let end = position(logical_cursor(&before));
        let after_end = position(logical_cursor(&after));
        if after_end - end != RULER.len() as i32 {
            reasons.insert("ruler-cursor-drift".to_owned());
        }
        // Cursor repositioning by a wrapper must not conceal cells beyond its claimed span.
        if before
            .outer
            .cells
            .iter()
            .any(|cell| position([cell.0, cell.1]) >= end)
        {
            reasons.insert("occupied-cells-exceed-span".to_owned());
        }
        for stage in [&before, &after] {
            if stage.outer.cells.iter().any(|cell| {
                let at = position([cell.0, cell.1]);
                let start = position(case.start);
                at < start
                    && !(case.start[1] > 0
                        && at == start - 1
                        && !cell.3
                        && !cell.4
                        && decode(&cell.2, item).is_ok_and(|value| value == "L"))
            }) {
                reasons.insert("occupied-cells-before-start".to_owned());
            }
        }
        let stored = segment(&before.outer, position(case.start), end, item)?;
        if stored != original.repeat(usize::from(case.copies)) {
            reasons.insert("input-not-preserved-in-cells".to_owned());
        }
        if segment(&after.outer, position(case.start), after_end, item)?
            != format!("{}{RULER}", original.repeat(usize::from(case.copies)))
        {
            reasons.insert("ruler-overwrites-or-splits-input".to_owned());
        }
        for (offset, expected) in RULER.chars().enumerate() {
            let at = end + offset as i32;
            let found = after
                .outer
                .cells
                .iter()
                .find(|cell| position([cell.0, cell.1]) == at);
            if !found.is_some_and(|cell| {
                !cell.3
                    && !cell.4
                    && decode(&cell.2, item).is_ok_and(|value| value == expected.to_string())
            }) {
                reasons.insert("ruler-cell-position-drift".to_owned());
            }
        }
        if case.start[1] > 0 {
            let left = before
                .outer
                .cells
                .iter()
                .find(|cell| cell.0 == case.start[0] && cell.1 + 1 == case.start[1]);
            if !left.is_some_and(|cell| decode(&cell.2, item).is_ok_and(|value| value == "L")) {
                reasons.insert("left-neighbour-changed".to_owned());
            }
        }
        // Every occupied head/continuation survives writing the ruler at the observed cursor.
        if before
            .outer
            .cells
            .iter()
            .any(|cell| !after.outer.cells.contains(cell))
        {
            reasons.insert("ruler-changes-input-cells".to_owned());
        }
        // A continuation with no wide head beside it is a capture fault. Column 0 has no left
        // neighbour. A wrapped wide head stays paired: the head is column 0 of the next row and
        // the continuation is column 1 (T07S4B2-R-153).
        for stage in [&before, &after] {
            if has_unpaired_continuation(&stage.outer.cells) {
                reasons.insert("unpaired-continuation".to_owned());
            }
        }

        for r in &reasons {
            merged.insert(r.clone());
        }
        let case_result = if reasons.is_empty() && span > 0 {
            let s =
                u16::try_from(span).map_err(|_| ClassifyError::new("measured span exceeds u16"))?;
            CaseResult::Safe(s)
        } else {
            CaseResult::Unsafe(reasons.into_iter().collect())
        };
        per_case.push(case_result);
    }

    let cells = if merged.is_empty() {
        Some(u16::try_from(span).map_err(|_| ClassifyError::new("measured span exceeds u16"))?)
    } else {
        None
    };

    Ok(Classified {
        cells,
        unsafe_reasons: merged.into_iter().collect(),
        cases: per_case,
    })
}

/// Produce the canonical `Observation` from `cases` and `item` (used by the terminal-width measurer).
pub fn classify(cases: Vec<Case>, item: &[u32]) -> Result<Observation, ClassifyError> {
    let classified = classify_cases(&cases, item)?;
    Ok(Observation {
        cells: classified.cells,
        unsafe_reasons: classified.unsafe_reasons,
        cases,
    })
}

fn local_stage(stage: &Stage) -> Cow<'_, Stage> {
    let Some(pane) = &stage.pane else {
        return Cow::Borrowed(stage);
    };
    if pane.origin == [0, 0] {
        return Cow::Borrowed(stage);
    }
    let mut local = stage.clone();
    local.outer.cursor = [
        stage.outer.cursor[0].saturating_sub(pane.origin[0]),
        stage.outer.cursor[1].saturating_sub(pane.origin[1]),
    ];
    local.outer.cells.retain_mut(|cell| {
        let Some(row) = cell.0.checked_sub(pane.origin[0]) else {
            return false;
        };
        let Some(col) = cell.1.checked_sub(pane.origin[1]) else {
            return false;
        };
        cell.0 = row;
        cell.1 = col;
        row < ROWS && col < COLUMNS
    });
    if let Some(pane) = &mut local.pane {
        pane.origin = [0, 0];
    }
    Cow::Owned(local)
}

fn logical_cursor(stage: &Stage) -> [u16; 2] {
    stage.pane.as_ref().map_or(stage.outer.cursor, |pane| {
        [
            pane.cursor[0] + pane.origin[0],
            pane.cursor[1] + pane.origin[1],
        ]
    })
}

fn has_unpaired_continuation(cells: &[Cell]) -> bool {
    cells.iter().any(|cell| {
        if !cell.4 {
            return false;
        }
        if cell.1 == 0 {
            return true;
        }
        !cells
            .iter()
            .any(|prev| prev.0 == cell.0 && prev.1 + 1 == cell.1 && prev.3 && !prev.4)
    })
}

fn segment(screen: &Screen, start: i32, end: i32, item: &[u32]) -> Result<String, ClassifyError> {
    let mut result = String::new();
    for at in start..end {
        match screen
            .cells
            .iter()
            .find(|cell| position([cell.0, cell.1]) == at)
        {
            Some(cell) if cell.4 => {}
            Some(cell) => result.push_str(&decode(&cell.2, item)?),
            None => {
                // A two-cell head at the next row cannot fit in the preceding last column. This gap is
                // observed from actual cell flags, not inferred from a Unicode width function.
                let wrapped_wide = at % i32::from(COLUMNS) == i32::from(COLUMNS) - 1
                    && screen
                        .cells
                        .iter()
                        .any(|cell| position([cell.0, cell.1]) == at + 1 && cell.3);
                if !wrapped_wide {
                    result.push(' ');
                }
            }
        }
    }
    Ok(result)
}

pub fn outer_line(
    screen: &Screen,
    row: u16,
    origin: [u16; 2],
    item: &[u32],
) -> Result<String, ClassifyError> {
    let mut out = String::new();
    for col in 0..COLUMNS {
        match screen.cells.iter().find(|c| {
            u32::from(c.0) == u32::from(row) + u32::from(origin[0])
                && u32::from(c.1) == u32::from(col) + u32::from(origin[1])
        }) {
            Some(cell) if cell.4 => {}
            Some(cell) => out.push_str(&decode(&cell.2, item)?),
            None => out.push(' '),
        }
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn stage(cursor: [u16; 2], cells: Vec<Cell>) -> Stage {
        Stage {
            outer: Screen { cursor, cells },
            pane: None,
            dsr: None,
        }
    }

    fn measurement(start: [u16; 2], copies: u16, before: [u16; 2], cells: Vec<Cell>) -> Case {
        let after = [before[0], before[1].saturating_add(RULER.len() as u16)];
        Case {
            start,
            copies,
            before_ruler: stage(before, cells.clone()),
            after_ruler: stage(after, cells),
        }
    }

    fn last_column_drift(classified: &Classified) -> bool {
        match &classified.cases[3] {
            CaseResult::Unsafe(reasons) => reasons.iter().any(|r| r == "last-column-span-drift"),
            CaseResult::Safe(_) => false,
        }
    }

    // LOW9-R-202: span >= 2, a wide head, and no continuation cell. The cursor gap is span+1, which a
    // wrap would explain, but without the continuation cell it is a capture fault. Drops the
    // continuation conjunct and this reason disappears.
    #[test]
    fn test_015_01_wide_span_without_a_continuation_is_not_a_wrap() {
        let classified = classify_cases(
            &[
                measurement([0, 0], 1, [0, 2], Vec::new()),
                measurement([1, 5], 1, [1, 7], Vec::new()),
                measurement([1, 5], 2, [1, 9], Vec::new()),
                measurement(
                    [1, COLUMNS - 1],
                    1,
                    [2, 2],
                    vec![Cell(2, 0, vec![i64::from(b'A')], true, false)],
                ),
            ],
            &[u32::from('A')],
        )
        .expect("synthetic cases classify");
        assert!(
            last_column_drift(&classified),
            "last-column-span-drift missing: {:?}",
            classified.cases[3]
        );
    }

    // LOW9-R-202: span 1 with both a wide head and a continuation cell, gap span+1. A real wrap needs
    // span >= 2, so this is still drift. Drops that conjunct and the reason disappears.
    #[test]
    fn test_015_01_span_one_with_a_continuation_is_not_a_wrap() {
        let classified = classify_cases(
            &[
                measurement([0, 0], 1, [0, 1], Vec::new()),
                measurement([1, 5], 1, [1, 6], Vec::new()),
                measurement([1, 5], 2, [1, 7], Vec::new()),
                measurement(
                    [1, COLUMNS - 1],
                    1,
                    [2, 1],
                    vec![
                        Cell(2, 0, vec![i64::from(b'A')], true, false),
                        Cell(2, 1, Vec::new(), false, true),
                    ],
                ),
            ],
            &[u32::from('A')],
        )
        .expect("synthetic cases classify");
        assert!(
            last_column_drift(&classified),
            "last-column-span-drift missing: {:?}",
            classified.cases[3]
        );
    }

    /// Span-2 geometry: one wide head plus its continuation, including a wrapped last-column pair.
    /// `unpair_start` clears only case 0's wide-head flag and keeps the continuation cell.
    fn span2_cases(unpair_start: bool) -> Vec<Case> {
        let left = i64::from(b'L');
        let item = -1_i64;
        let ruler: Vec<i64> = RULER.chars().map(|c| i64::from(u32::from(c))).collect();
        let head = |row: u16, col: u16, wide: bool| Cell(row, col, vec![item], wide, false);
        let cont = |row: u16, col: u16| Cell(row, col, Vec::new(), false, true);
        let neighbour = |row: u16, col: u16| Cell(row, col, vec![left], false, false);
        let ruler_cells = |row: u16, col: u16| -> Vec<Cell> {
            ruler
                .iter()
                .enumerate()
                .map(|(i, &tok)| {
                    Cell(
                        row,
                        col + u16::try_from(i).unwrap(),
                        vec![tok],
                        false,
                        false,
                    )
                })
                .collect()
        };
        let stage = |cursor: [u16; 2], cells: Vec<Cell>| Stage {
            outer: Screen { cursor, cells },
            pane: None,
            dsr: None,
        };
        let case = |start: [u16; 2],
                    copies: u16,
                    before_cur: [u16; 2],
                    after_cur: [u16; 2],
                    before_cells: Vec<Cell>,
                    ruler_at: [u16; 2]| {
            let mut after_cells = before_cells.clone();
            after_cells.extend(ruler_cells(ruler_at[0], ruler_at[1]));
            Case {
                start,
                copies,
                before_ruler: stage(before_cur, before_cells),
                after_ruler: stage(after_cur, after_cells),
            }
        };
        let start_wide = !unpair_start;
        vec![
            case(
                [1, 0],
                1,
                [1, 2],
                [1, 12],
                vec![head(1, 0, start_wide), cont(1, 1)],
                [1, 2],
            ),
            case(
                [1, 5],
                1,
                [1, 7],
                [1, 17],
                vec![neighbour(1, 4), head(1, 5, true), cont(1, 6)],
                [1, 7],
            ),
            case(
                [1, 5],
                2,
                [1, 9],
                [1, 19],
                vec![
                    neighbour(1, 4),
                    head(1, 5, true),
                    cont(1, 6),
                    head(1, 7, true),
                    cont(1, 8),
                ],
                [1, 9],
            ),
            case(
                [1, 127],
                1,
                [2, 2],
                [2, 12],
                vec![neighbour(1, 126), head(2, 0, true), cont(2, 1)],
                [2, 2],
            ),
        ]
    }

    #[test]
    fn test_t07s4b2_r153_paired_span2_stays_safe() {
        let classified = classify_cases(&span2_cases(false), &[u32::from('A')])
            .expect("paired span-2 fixture classifies");
        assert_eq!(
            classified.cells,
            Some(2),
            "paired wide head + continuation must measure Safe(2), got {:?}",
            classified.cases
        );
        assert!(
            classified
                .cases
                .iter()
                .all(|case| matches!(case, CaseResult::Safe(2))),
            "every paired case must be Safe(2), got {:?}",
            classified.cases
        );
    }

    #[test]
    fn test_t07s4b2_r153_unpaired_continuation_is_unsafe() {
        let classified = classify_cases(&span2_cases(true), &[u32::from('A')])
            .expect("unpaired span-2 fixture classifies");
        match &classified.cases[0] {
            CaseResult::Unsafe(reasons) if reasons.iter().any(|r| r == "unpaired-continuation") => {
            }
            other => panic!(
                "unpaired continuation must be Unsafe(unpaired-continuation), got {other:?}; cells={:?}",
                classified.cells
            ),
        }
        assert!(
            classified.cells.is_none(),
            "an unpaired continuation makes the observation Unsafe, got {:?}",
            classified.cells
        );
        assert!(
            classified.cases[1..]
                .iter()
                .all(|case| matches!(case, CaseResult::Safe(2))),
            "wrapped and paired cases stay Safe(2), got {:?}",
            classified.cases
        );
    }
}

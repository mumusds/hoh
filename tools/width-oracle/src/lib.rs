//! Independent width classifier (M4-T07 S4b-2 T10).
//!
//! Derived from CR-028 §4 rule 2 and CR-048 decisions 1-2. This crate does not depend on
//! `hoh-client` or the no_std guard crate. Comparison tests read the committed fixtures
//! and call the functions here.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]
#![allow(clippy::unwrap_used)]

use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

const ROWS: u16 = 8;
const COLUMNS: u16 = 128;
const RULER: &str = "0123456789";
const CANONICAL_CASES: [([u16; 2], u16); 4] =
    [([1, 0], 1), ([1, 5], 1), ([1, 5], 2), ([1, COLUMNS - 1], 1)];
const GRID_LEN: usize = (ROWS as usize) * (COLUMNS as usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Direct,
    Ssh,
    Tmux,
    SshTmux,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SnapCell(u16, u16, Vec<i64>, bool, bool);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapScreen {
    cursor: [u16; 2],
    cells: Vec<SnapCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapPane {
    origin: [u16; 2],
    cursor: [u16; 2],
    rows: Vec<Vec<i64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapStage {
    outer: SnapScreen,
    /// What the outer terminal showed before tmux was asked to draw it once more, where that was something else.
    #[serde(default, deserialize_with = "a_screen")]
    live: Option<SnapScreen>,
    pane: Option<SnapPane>,
    dsr: Option<[u16; 2]>,
}

fn a_screen<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<SnapScreen>, D::Error> {
    Ok(Some(SnapScreen::deserialize(input)?))
}

impl SnapScreen {
    /// Whether a position stands twice in the list of cells: the screen then does not say what is there.
    fn repeats(&self) -> bool {
        let mut seen = BTreeSet::new();
        !self.cells.iter().all(|cell| seen.insert((cell.0, cell.1)))
    }
}

impl SnapStage {
    /// Why this stage may not carry the `live` it has on `path` (Amendment 7, L2); `None` when it may, or has none.
    fn live_refused(&self, path: PathKind) -> Option<&'static str> {
        let live = self.live.as_ref()?;
        let pane = match path {
            PathKind::Tmux | PathKind::SshTmux => self.pane.as_ref(),
            PathKind::Direct | PathKind::Ssh => None,
        };
        let Some(pane) = pane else {
            return Some("live without a pane");
        };
        // The place a user sees the cursor in: where the pane says that it waits for the wrap behind the last column, a
        // cursor that waits there with it is seen on the last column, if that is where the redraw put it.
        let last = [
            pane.origin[0].saturating_add(pane.cursor[0]),
            pane.origin[1].saturating_add(COLUMNS).saturating_sub(1),
        ];
        let waits = pane.cursor[1] == COLUMNS
            && live.cursor == [last[0], last[1].saturating_add(1)]
            && self.outer.cursor == last;
        let seen = if waits { last } else { live.cursor };
        let place = |screen: &SnapScreen| {
            let cells = screen.cells.iter().cloned();
            cells
                .map(|SnapCell(row, col, text, wide, rest)| ((row, col), (text, wide, rest)))
                .collect::<BTreeMap<_, _>>()
        };
        let same = seen == self.outer.cursor && place(live) == place(&self.outer);
        same.then_some("live shows what outer shows")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapCase {
    start: [u16; 2],
    copies: u16,
    before_ruler: SnapStage,
    after_ruler: SnapStage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndepCaseResult {
    Safe(u16),
    Unsafe(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndepCaseResults {
    pub start: IndepCaseResult,
    pub non_zero: IndepCaseResult,
    pub concatenation: IndepCaseResult,
    pub last_column: IndepCaseResult,
}

impl IndepCaseResults {
    fn is_well_formed(&self) -> bool {
        [
            &self.start,
            &self.non_zero,
            &self.concatenation,
            &self.last_column,
        ]
        .into_iter()
        .all(|case| match case {
            IndepCaseResult::Safe(n) => *n > 0,
            IndepCaseResult::Unsafe(reasons) => {
                !reasons.is_empty() && reasons.iter().all(|r| !r.is_empty())
            }
        })
    }

    fn has_any_unsafe(&self) -> bool {
        matches!(self.start, IndepCaseResult::Unsafe(_))
            || matches!(self.non_zero, IndepCaseResult::Unsafe(_))
            || matches!(self.concatenation, IndepCaseResult::Unsafe(_))
            || matches!(self.last_column, IndepCaseResult::Unsafe(_))
    }

    pub fn union_reasons(&self) -> BTreeSet<String> {
        let mut union = BTreeSet::new();
        for case in [
            &self.start,
            &self.non_zero,
            &self.concatenation,
            &self.last_column,
        ] {
            if let IndepCaseResult::Unsafe(reasons) = case {
                for reason in reasons {
                    union.insert(reason.clone());
                }
            }
        }
        union
    }
}

/// Raw committed table read directly from JSON without calling `PathTable` or `classify.rs`.
#[derive(Debug)]
pub struct RawCommittedTable {
    pub path: PathKind,
    pub observations: Vec<RawObservation>,
    pub ranges: Vec<(u32, u32, usize)>,
    pub sequences: BTreeMap<Vec<u32>, usize>,
}

#[derive(Debug)]
pub struct RawObservation {
    pub cells: Option<u16>,
    pub unsafe_reasons: BTreeSet<String>,
    pub cases: Vec<SnapCase>,
}

impl RawCommittedTable {
    pub fn from_json_bytes(bytes: &[u8]) -> Self {
        let value: Value = serde_json::from_slice(bytes).unwrap();
        let path = match value["path"].as_str().unwrap() {
            "direct" => PathKind::Direct,
            "ssh" => PathKind::Ssh,
            "tmux" => PathKind::Tmux,
            "ssh-tmux" => PathKind::SshTmux,
            other => panic!("unknown path in committed table: {other}"),
        };
        let observations: Vec<RawObservation> = value["observations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| RawObservation {
                cells: o["cells"].as_u64().map(|n| u16::try_from(n).unwrap()),
                unsafe_reasons: o["unsafe_reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap().to_owned())
                    .collect(),
                cases: serde_json::from_value(o["cases"].clone()).unwrap(),
            })
            .collect();
        for case in observations.iter().flat_map(|o| &o.cases) {
            for stage in [&case.before_ruler, &case.after_ruler] {
                let twice = stage.outer.repeats() || stage.live.iter().any(SnapScreen::repeats);
                let why = twice.then_some("one position twice in a screen");
                if let Some(why) = why.or_else(|| stage.live_refused(path)) {
                    panic!(
                        "committed table: {why}, case {:?}x{}",
                        case.start, case.copies
                    );
                }
            }
        }
        let ranges = value["ranges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    u32::try_from(r["first"].as_u64().unwrap()).unwrap(),
                    u32::try_from(r["last"].as_u64().unwrap()).unwrap(),
                    usize::try_from(r["observation"].as_u64().unwrap()).unwrap(),
                )
            })
            .collect();
        let sequences = value["sequences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                let item = s["item"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cp| u32::try_from(cp.as_u64().unwrap()).unwrap())
                    .collect();
                let obs = usize::try_from(s["observation"].as_u64().unwrap()).unwrap();
                (item, obs)
            })
            .collect();
        Self {
            path,
            observations,
            ranges,
            sequences,
        }
    }

    fn observation_for(&self, item: &[u32]) -> Option<&RawObservation> {
        let idx = match item {
            [cp] => {
                let pos = self.ranges.partition_point(|r| r.1 < *cp);
                self.ranges.get(pos).filter(|r| r.0 <= *cp).map(|r| r.2)?
            }
            seq if seq.len() >= 2 => *self.sequences.get(seq)?,
            _ => return None,
        };
        self.observations.get(idx)
    }
}

fn decode_tokens(tokens: &[i64], item: &[u32]) -> Option<String> {
    let mut out = String::with_capacity(tokens.len());
    for &tok in tokens {
        let cp = if tok < 0 {
            let idx = usize::try_from(-tok - 1).ok()?;
            *item.get(idx)?
        } else {
            u32::try_from(tok).ok()?
        };
        out.push(char::from_u32(cp)?);
    }
    Some(out)
}

fn scalars_to_text(item: &[u32]) -> Option<String> {
    let mut out = String::with_capacity(item.len());
    for &cp in item {
        out.push(char::from_u32(cp)?);
    }
    Some(out)
}

fn snap_pos(cursor: [u16; 2]) -> i32 {
    i32::from(cursor[0]) * i32::from(COLUMNS) + i32::from(cursor[1])
}

fn snap_local(stage: &SnapStage) -> Cow<'_, SnapStage> {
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

fn snap_logical_cursor(stage: &SnapStage) -> [u16; 2] {
    stage.pane.as_ref().map_or(stage.outer.cursor, |pane| {
        [
            pane.cursor[0] + pane.origin[0],
            pane.cursor[1] + pane.origin[1],
        ]
    })
}

fn index_screen(screen: &SnapScreen, origin: [u16; 2]) -> [Option<&SnapCell>; GRID_LEN] {
    let mut grid = [None; GRID_LEN];
    for cell in &screen.cells {
        let Some(row) = cell.0.checked_sub(origin[0]) else {
            continue;
        };
        let Some(col) = cell.1.checked_sub(origin[1]) else {
            continue;
        };
        if row < ROWS && col < COLUMNS {
            let idx = usize::from(row) * usize::from(COLUMNS) + usize::from(col);
            if grid[idx].is_none() {
                grid[idx] = Some(cell);
            }
        }
    }
    grid
}

fn grid_row_line(grid: &[Option<&SnapCell>; GRID_LEN], row: usize, item: &[u32]) -> Option<String> {
    let mut out = String::new();
    let base = row * usize::from(COLUMNS);
    for col in 0..usize::from(COLUMNS) {
        match grid[base + col] {
            Some(cell) if cell.4 => {}
            Some(cell) => out.push_str(&decode_tokens(&cell.2, item)?),
            None => out.push(' '),
        }
    }
    Some(out)
}

fn grid_has_unpaired_continuation(grid: &[Option<&SnapCell>; GRID_LEN]) -> bool {
    grid.iter().enumerate().any(|(idx, slot)| {
        let Some(cell) = slot else {
            return false;
        };
        if !cell.4 {
            return false;
        }
        let col = idx % usize::from(COLUMNS);
        if col == 0 {
            return true;
        }
        !grid[idx - 1].is_some_and(|prev| prev.3 && !prev.4)
    })
}

fn grid_segment(
    grid: &[Option<&SnapCell>; GRID_LEN],
    start: i32,
    end: i32,
    item: &[u32],
) -> Option<String> {
    let mut out = String::new();
    for at in start..end {
        let cell = usize::try_from(at)
            .ok()
            .and_then(|idx| grid.get(idx).copied().flatten());
        match cell {
            Some(c) if c.4 => {}
            Some(c) => out.push_str(&decode_tokens(&c.2, item)?),
            None => {
                let wrapped_wide = at % i32::from(COLUMNS) == i32::from(COLUMNS) - 1
                    && usize::try_from(at + 1)
                        .ok()
                        .and_then(|idx| grid.get(idx).copied().flatten())
                        .is_some_and(|c| c.3);
                if !wrapped_wide {
                    out.push(' ');
                }
            }
        }
    }
    Some(out)
}

/// Coordinates and continuation pairing of the raw cells, before a grid is built (T13, R-254).
///
/// A cell that does not land in the 8x128 pane, a duplicate coordinate, or a continuation
/// with no wide head on its left is refused. The committed snapshots have none of these.
fn raw_cells_refused(cells: &[SnapCell], origin: [u16; 2]) -> bool {
    let mut seen = BTreeSet::new();
    let mut local = Vec::with_capacity(cells.len());
    for cell in cells {
        let Some(row) = cell.0.checked_sub(origin[0]) else {
            return true;
        };
        let Some(col) = cell.1.checked_sub(origin[1]) else {
            return true;
        };
        if row >= ROWS || col >= COLUMNS {
            return true;
        }
        if !seen.insert((row, col)) {
            return true;
        }
        local.push((row, col, cell.3, cell.4));
    }
    local.iter().any(|&(row, col, _, cont)| {
        if !cont {
            return false;
        }
        if col == 0 {
            return true;
        }
        !local.iter().any(|&(prev_row, prev_col, wide, prev_cont)| {
            prev_row == row && prev_col + 1 == col && wide && !prev_cont
        })
    })
}

/// Independent per-case evaluation of CR-028 §4 rule 2 predicates directly from raw case
/// snapshots, without importing anything from `classify.rs` (T07S4B1-104, T07S4B1-301).
pub fn classify_four_cases(
    path: PathKind,
    cases: &[SnapCase],
    item: &[u32],
) -> Option<(Option<u16>, IndepCaseResults)> {
    if cases.len() != CANONICAL_CASES.len()
        || cases
            .iter()
            .zip(CANONICAL_CASES)
            .any(|(c, (start, copies))| c.start != start || c.copies != copies)
    {
        return None;
    }
    let (need_pane, need_dsr) = match path {
        PathKind::Direct => (false, false),
        PathKind::Ssh => (false, true),
        PathKind::Tmux | PathKind::SshTmux => (true, true),
    };
    if !cases.iter().all(|c| {
        [&c.before_ruler, &c.after_ruler]
            .into_iter()
            .all(|s| (!need_pane || s.pane.is_some()) && (!need_dsr || s.dsr.is_some()))
    }) {
        return None;
    }

    let first_local = snap_local(&cases[0].before_ruler);
    let span = snap_pos(first_local.outer.cursor) - snap_pos(cases[0].start);
    let original = scalars_to_text(item)?;
    let mut results = Vec::with_capacity(4);

    for (index, case) in cases.iter().enumerate() {
        let mut reasons = BTreeSet::new();
        for stage in [&case.before_ruler, &case.after_ruler] {
            let origin = stage
                .pane
                .as_ref()
                .map(|pane| pane.origin)
                .unwrap_or([0, 0]);
            if raw_cells_refused(&stage.outer.cells, origin) {
                reasons.insert("unpaired-continuation".to_owned());
            }
            // CR-028 §4 rule 2 judges every screen the outer terminal showed, not only the last.
            if stage.live.is_some() {
                reasons.insert("live-outer-drift".to_owned());
            }
        }
        if index == 0 && span <= 0 {
            reasons.insert("zero-or-negative-span".to_owned());
        }
        for stage in [&case.before_ruler, &case.after_ruler] {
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
                if pane.rows.len() != usize::from(ROWS) {
                    reasons.insert("layer-cells-disagree".to_owned());
                }
                let grid = index_screen(&stage.outer, pane.origin);
                for (row, captured) in pane.rows.iter().enumerate() {
                    let line = grid_row_line(&grid, row, item)?;
                    let expected = decode_tokens(captured, item)?;
                    if line.trim_end_matches(' ') != expected.trim_end_matches(' ') {
                        reasons.insert("layer-cells-disagree".to_owned());
                    }
                }
            } else if stage.dsr.is_some_and(|dsr| dsr != stage.outer.cursor) {
                reasons.insert("dsr-cursor-disagrees".to_owned());
            }
        }
        let before = snap_local(&case.before_ruler);
        let after = snap_local(&case.after_ruler);
        let before_grid = index_screen(&before.outer, [0, 0]);
        let after_grid = index_screen(&after.outer, [0, 0]);
        let start_pos = snap_pos(case.start);
        let end = snap_pos(snap_logical_cursor(&before));
        let after_end = snap_pos(snap_logical_cursor(&after));
        let delta = end - start_pos;

        if index < 3 {
            if delta != span * i32::from(case.copies) {
                reasons.insert("neighbour-dependent-span".to_owned());
            }
        } else {
            let start_idx =
                usize::from(case.start[0]) * usize::from(COLUMNS) + usize::from(case.start[1]);
            let at_start = before_grid.get(start_idx).copied().flatten();
            let next_row_idx = usize::from(case.start[0] + 1) * usize::from(COLUMNS);
            let wrapped_wide = span >= 2
                && at_start.is_none()
                && before_grid
                    .get(next_row_idx)
                    .copied()
                    .flatten()
                    .is_some_and(|c| c.3)
                && before_grid
                    .get(next_row_idx + 1)
                    .copied()
                    .flatten()
                    .is_some_and(|c| c.4);
            if !(at_start.is_some() || wrapped_wide) || delta != span + i32::from(wrapped_wide) {
                reasons.insert("last-column-span-drift".to_owned());
            }
        }
        if after_end - end != RULER.len() as i32 {
            reasons.insert("ruler-cursor-drift".to_owned());
        }
        if before
            .outer
            .cells
            .iter()
            .any(|c| snap_pos([c.0, c.1]) >= end)
        {
            reasons.insert("occupied-cells-exceed-span".to_owned());
        }
        for stage in [&before, &after] {
            if stage.outer.cells.iter().any(|c| {
                let at = snap_pos([c.0, c.1]);
                at < start_pos
                    && !(case.start[1] > 0
                        && at == start_pos - 1
                        && !c.3
                        && !c.4
                        && decode_tokens(&c.2, item).is_some_and(|v| v == "L"))
            }) {
                reasons.insert("occupied-cells-before-start".to_owned());
            }
        }
        let repeated = original.repeat(usize::from(case.copies));
        if grid_segment(&before_grid, start_pos, end, item)? != repeated {
            reasons.insert("input-not-preserved-in-cells".to_owned());
        }
        if grid_segment(&after_grid, start_pos, after_end, item)? != format!("{repeated}{RULER}") {
            reasons.insert("ruler-overwrites-or-splits-input".to_owned());
        }
        for (offset, expected) in RULER.chars().enumerate() {
            let at = end + offset as i32;
            let found = usize::try_from(at)
                .ok()
                .and_then(|idx| after_grid.get(idx).copied().flatten());
            if !found.is_some_and(|c| {
                !c.3 && !c.4 && decode_tokens(&c.2, item).is_some_and(|v| v == expected.to_string())
            }) {
                reasons.insert("ruler-cell-position-drift".to_owned());
            }
        }
        if case.start[1] > 0 {
            let left_idx =
                usize::from(case.start[0]) * usize::from(COLUMNS) + usize::from(case.start[1] - 1);
            let left = before_grid.get(left_idx).copied().flatten();
            if !left.is_some_and(|c| decode_tokens(&c.2, item).is_some_and(|v| v == "L")) {
                reasons.insert("left-neighbour-changed".to_owned());
            }
        }
        if before
            .outer
            .cells
            .iter()
            .any(|c| !after.outer.cells.contains(c))
        {
            reasons.insert("ruler-changes-input-cells".to_owned());
        }
        // Same pairing rule as classify.rs, computed on this grid (T07S4B2-R-153).
        if grid_has_unpaired_continuation(&before_grid)
            || grid_has_unpaired_continuation(&after_grid)
        {
            reasons.insert("unpaired-continuation".to_owned());
        }

        let case_result = if reasons.is_empty() && span > 0 {
            IndepCaseResult::Safe(u16::try_from(span).ok()?)
        } else {
            IndepCaseResult::Unsafe(reasons.into_iter().collect())
        };
        results.push(case_result);
    }

    let mut iter = results.into_iter();
    let case_results = IndepCaseResults {
        start: iter.next()?,
        non_zero: iter.next()?,
        concatenation: iter.next()?,
        last_column: iter.next()?,
    };
    if !case_results.is_well_formed() {
        return None;
    }
    let cells = if !case_results.has_any_unsafe() {
        Some(u16::try_from(span).ok()?)
    } else {
        None
    };
    Some((cells, case_results))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndependentVerdict {
    Rule3Safe(u16),
    Decision2Eligible(u16),
    Fallback,
}

/// Independent statement of CR-028 §4 rule 3 + CR-048 decision 2 computed directly from raw
/// committed JSON snapshots without importing anything from `classify.rs` or `width.rs`.
pub fn verdict(item: &[u32], raw_tables: &[RawCommittedTable]) -> IndependentVerdict {
    if raw_tables.is_empty() {
        return IndependentVerdict::Fallback;
    }
    let mut start_spans = Vec::with_capacity(raw_tables.len());
    let mut any_last_col_unsafe = false;

    for table in raw_tables {
        let Some(obs) = table.observation_for(item) else {
            return IndependentVerdict::Fallback;
        };
        let Some((cells, case_results)) = classify_four_cases(table.path, &obs.cases, item) else {
            return IndependentVerdict::Fallback;
        };
        if case_results.union_reasons() != obs.unsafe_reasons || cells != obs.cells {
            return IndependentVerdict::Fallback;
        }
        let IndepCaseResult::Safe(s0) = case_results.start else {
            return IndependentVerdict::Fallback;
        };
        let IndepCaseResult::Safe(s1) = case_results.non_zero else {
            return IndependentVerdict::Fallback;
        };
        let IndepCaseResult::Safe(s2) = case_results.concatenation else {
            return IndependentVerdict::Fallback;
        };
        if s0 == 0 || s1 != s0 || s2 != s0 {
            return IndependentVerdict::Fallback;
        }
        match &case_results.last_column {
            IndepCaseResult::Safe(s3) if *s3 == s0 => {}
            IndepCaseResult::Unsafe(reasons) if !reasons.is_empty() => {
                any_last_col_unsafe = true;
            }
            _ => return IndependentVerdict::Fallback,
        }
        start_spans.push(s0);
    }

    let common = start_spans[0];
    if !start_spans.iter().all(|&s| s == common) {
        return IndependentVerdict::Fallback;
    }
    if !any_last_col_unsafe {
        IndependentVerdict::Rule3Safe(common)
    } else if common >= 2 {
        IndependentVerdict::Decision2Eligible(common)
    } else {
        IndependentVerdict::Fallback
    }
}

/// How many items are CR-048 decision-2 eligible, counted by this crate's `verdict`.
/// Single code points (one sample per atomic range segment) and sequences are expanded
/// independently. The caller does not pass a product count or a literal.
pub fn last_column_eligible_count(tables: &[RawCommittedTable]) -> usize {
    let mut sequences = BTreeSet::new();
    for table in tables {
        for key in table.sequences.keys() {
            sequences.insert(key.clone());
        }
    }
    let mut count = 0usize;
    for key in &sequences {
        if matches!(
            verdict(key, tables),
            IndependentVerdict::Decision2Eligible(_)
        ) {
            count += 1;
        }
    }
    let mut cuts = BTreeSet::new();
    for table in tables {
        for (first, last, _) in &table.ranges {
            cuts.insert(*first);
            cuts.insert(last.saturating_add(1));
        }
    }
    let points: Vec<u32> = cuts.into_iter().collect();
    for pair in points.windows(2) {
        let from = pair[0];
        let to_excl = pair[1];
        if from >= to_excl {
            continue;
        }
        if matches!(
            verdict(&[from], tables),
            IndependentVerdict::Decision2Eligible(_)
        ) {
            count += (to_excl - from) as usize;
        }
    }
    count
}

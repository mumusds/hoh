//! Pure renderer tests for the non-TUI then-clauses of AC-015-01 (CR-028 §4 rules 3 and 4,
//! CR-048 decisions 1-3 and test obligation CR048-001).
//!
//! Deliberately not named `test_015_*`: `test_015_01_*` is reserved for S4b-2 step 2 once the
//! full TUI draw-path wiring, guard, and four-path PTY proofs land.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

/// Completely independent per-case classifier and CR-048 decision-2 oracle derived solely from
/// CR-028 §4 rule 2 and CR-048 decisions 1-2 text (T07S4B1-104, T07S4B1-301).
///
/// Imports NOTHING from `classify.rs` or any other `width` module (`decode`, `text`,
/// `CaseResult`, `CaseResults`, `PathTable`, `Intersection`, and snapshot structs are all
/// defined and implemented locally from scratch).
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod independent {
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
        pane: Option<SnapPane>,
        dsr: Option<[u16; 2]>,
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
    pub struct RawCommittedTable {
        pub path: PathKind,
        pub observations: Vec<RawObservation>,
        pub ranges: Vec<(u32, u32, usize)>,
        pub sequences: BTreeMap<Vec<u32>, usize>,
    }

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
            let observations = value["observations"]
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

    fn grid_row_line(
        grid: &[Option<&SnapCell>; GRID_LEN],
        row: usize,
        item: &[u32],
    ) -> Option<String> {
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
                if !(at_start.is_some() || wrapped_wide) || delta != span + i32::from(wrapped_wide)
                {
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
            if grid_segment(&after_grid, start_pos, after_end, item)?
                != format!("{repeated}{RULER}")
            {
                reasons.insert("ruler-overwrites-or-splits-input".to_owned());
            }
            for (offset, expected) in RULER.chars().enumerate() {
                let at = end + offset as i32;
                let found = usize::try_from(at)
                    .ok()
                    .and_then(|idx| after_grid.get(idx).copied().flatten());
                if !found.is_some_and(|c| {
                    !c.3 && !c.4
                        && decode_tokens(&c.2, item).is_some_and(|v| v == expected.to_string())
                }) {
                    reasons.insert("ruler-cell-position-drift".to_owned());
                }
            }
            if case.start[1] > 0 {
                let left_idx = usize::from(case.start[0]) * usize::from(COLUMNS)
                    + usize::from(case.start[1] - 1);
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
            let Some((cells, case_results)) = classify_four_cases(table.path, &obs.cases, item)
            else {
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
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use hoh_client::width::{
        ADOPTS_LAST_COLUMN_EXCEPTION, CaseResult, CaseResults, Cell, Drawn, FALLBACK_ASCII,
        Intersection, Measure, PATHS, PathTable, Placed, Range, embedded,
    };

    /// CR-028 §4 rule 4, from the code points: `<U+XXXX U+YYYY>`, uppercase, at least four digits.
    fn reversible_ascii(cluster: &str) -> String {
        let parts: Vec<String> = cluster
            .chars()
            .map(|c| format!("U+{:04X}", u32::from(c)))
            .collect();
        format!("<{}>", parts.join(" "))
    }
    use super::independent::{
        self, IndepCaseResult, IndepCaseResults, IndependentVerdict, RawCommittedTable,
    };
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};
    use unicode_segmentation::UnicodeSegmentation;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .find(|p| {
                p.join("Cargo.lock").is_file() && p.join("tests/fixtures/terminal-width").is_dir()
            })
            .unwrap()
            .to_path_buf()
    }

    fn load_all_raw_committed_tables() -> Vec<RawCommittedTable> {
        let fixtures = repo_root().join("tests/fixtures/terminal-width");
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        let mut tables = Vec::new();
        for platform in manifest["measurements"].as_object().unwrap().keys() {
            for path in ["direct", "ssh", "tmux", "ssh-tmux"] {
                let bytes =
                    std::fs::read(fixtures.join(platform).join(format!("{path}.json"))).unwrap();
                tables.push(RawCommittedTable::from_json_bytes(&bytes));
            }
        }
        assert!(!tables.is_empty());
        tables
    }

    fn expected_cells(verdict: IndependentVerdict, adopt_exception: bool) -> Option<u16> {
        match verdict {
            IndependentVerdict::Rule3Safe(n) => Some(n),
            IndependentVerdict::Decision2Eligible(n) if adopt_exception => Some(n),
            IndependentVerdict::Decision2Eligible(_) | IndependentVerdict::Fallback => None,
        }
    }

    fn case_result_matches(got: &CaseResult, expected: &IndepCaseResult) -> bool {
        match (got, expected) {
            (CaseResult::Safe(a), IndepCaseResult::Safe(b)) => a == b,
            (CaseResult::Unsafe(a), IndepCaseResult::Unsafe(b)) => a == b,
            _ => false,
        }
    }

    fn case_results_match(got: &CaseResults, expected: &IndepCaseResults) -> bool {
        case_result_matches(&got.start, &expected.start)
            && case_result_matches(&got.non_zero, &expected.non_zero)
            && case_result_matches(&got.concatenation, &expected.concatenation)
            && case_result_matches(&got.last_column, &expected.last_column)
    }

    #[test]
    fn named_clusters_match_independent_table_derivation_under_both_exception_settings() {
        let root = repo_root();
        let corpus: Value = serde_json::from_slice(
            &std::fs::read(root.join("tests/fixtures/terminal-width/corpus.json")).unwrap(),
        )
        .unwrap();
        let raw_tables = load_all_raw_committed_tables();

        let mut clusters: BTreeMap<Vec<u32>, String> = BTreeMap::new();
        for group in corpus["named_clusters"].as_array().unwrap() {
            for entry in group["clusters"].as_array().unwrap() {
                let item: Vec<u32> = entry["code_points"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|hex| u32::from_str_radix(hex.as_str().unwrap(), 16).unwrap())
                    .collect();
                let text: String = item.iter().map(|&cp| char::from_u32(cp).unwrap()).collect();
                clusters.insert(item, text);
            }
        }
        assert_eq!(
            clusters.len(),
            65,
            "corpus.json must hold all 65 named clusters"
        );

        for tone in 0x1F3FBu32..=0x1F3FFu32 {
            clusters.insert(vec![tone], char::from_u32(tone).unwrap().to_string());
            let thumb_tone = vec![0x1F44D, tone];
            let s: String = thumb_tone
                .iter()
                .map(|&cp| char::from_u32(cp).unwrap())
                .collect();
            clusters.insert(thumb_tone, s);
        }
        for seq in raw_tables[0].sequences.keys() {
            if seq.iter().any(|&cp| (0x1F3FB..=0x1F3FF).contains(&cp)) {
                let s: String = seq.iter().map(|&cp| char::from_u32(cp).unwrap()).collect();
                clusters.insert(seq.clone(), s);
            }
        }

        for required in [
            "中",
            "文",
            "，",
            "。",
            "“",
            "─",
            "│",
            "↑",
            "↓",
            "┌",
            "┐",
            "└",
            "┘",
            "🙂",
            "✅",
            "✈\u{fe0f}",
            "❤\u{fe0f}",
            "⚠\u{fe0f}",
            "▶\u{fe0f}",
            "🇺🇸",
            "👍🏻",
            "👍🏽",
            "👩\u{200d}💻",
            "👨\u{200d}👩\u{200d}👧\u{200d}👦",
            "\u{1F3FB}",
        ] {
            let cps: Vec<u32> = required.chars().map(u32::from).collect();
            assert!(
                clusters.contains_key(&cps),
                "AC-015-01 named cluster missing from tested set: {required:?}"
            );
        }

        let prod = Intersection::embedded().unwrap();
        let opt_a = Intersection::embedded_with::<false>().unwrap();
        let opt_b = Intersection::embedded_with::<true>().unwrap();

        let mut failures = Vec::new();
        let mut saw_rule3_safe = 0usize;
        let mut saw_decision2_eligible = 0usize;
        let mut saw_fallback = 0usize;

        for (item, cluster) in &clusters {
            let verdict = independent::verdict(item, &raw_tables);
            match verdict {
                IndependentVerdict::Rule3Safe(_) => saw_rule3_safe += 1,
                IndependentVerdict::Decision2Eligible(_) => saw_decision2_eligible += 1,
                IndependentVerdict::Fallback => saw_fallback += 1,
            }

            let want_prod = expected_cells(verdict, ADOPTS_LAST_COLUMN_EXCEPTION);
            let want_a = expected_cells(verdict, false);
            let want_b = expected_cells(verdict, true);
            let want_eligible = match verdict {
                IndependentVerdict::Decision2Eligible(n) => Some(n),
                _ => None,
            };

            for (label, ix, want) in [
                ("embedded(prod)", prod, want_prod),
                ("embedded<false>", &opt_a, want_a),
                ("embedded<true>", &opt_b, want_b),
            ] {
                let got_cells = ix.cells(cluster);
                if got_cells != want {
                    failures.push(format!(
                    "{label} cells({cluster:?} {:04X?}): got {got_cells:?}, independent {want:?} (verdict {verdict:?})",
                    item
                ));
                }
                let want_drawn = match want {
                    Some(span) => Drawn::Itself {
                        cluster: cluster.as_str(),
                        span,
                    },
                    None => Drawn::Fallback(reversible_ascii(cluster)),
                };
                let got_drawn = ix.draw(cluster);
                if got_drawn != want_drawn {
                    failures.push(format!(
                        "{label} draw({cluster:?}): got {got_drawn:?}, expected {want_drawn:?}"
                    ));
                }
                let got_eligible = ix.last_column_eligible_cells(cluster);
                if got_eligible != want_eligible {
                    failures.push(format!(
                    "{label} eligible({cluster:?}): got {got_eligible:?}, independent {want_eligible:?}"
                ));
                }
            }
        }

        assert!(
            failures.is_empty(),
            "named cluster mismatches ({} of {} clusters):\n{}",
            failures.len(),
            clusters.len(),
            failures.join("\n")
        );
        assert!(saw_rule3_safe > 0);
        assert!(saw_decision2_eligible > 0);
        assert!(saw_fallback > 0);
    }

    #[test]
    fn every_ui_constant_and_border_glyph_is_in_safe_intersection_and_drawn_as_is() {
        let root = repo_root();
        let inv: Value = serde_json::from_slice(
            &std::fs::read(root.join("tests/fixtures/terminal-width/ui-glyphs.json")).unwrap(),
        )
        .unwrap();
        let glyphs = inv["glyphs"].as_array().unwrap();
        assert!(!glyphs.is_empty());

        let x = Intersection::embedded().unwrap();
        let mut seen_glyphs = BTreeSet::new();
        let mut saw_bom_exclusion = false;
        let mut failures = Vec::new();

        for entry in glyphs {
            let g = entry["glyph"].as_str().unwrap();
            let sources: Vec<&str> = entry["sources"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap())
                .collect();
            seen_glyphs.insert(g.to_owned());

            if g == "\u{feff}" {
                if sources != ["literal:hoh-core"] {
                    failures.push(format!(
                        "U+FEFF appeared outside literal:hoh-core: {sources:?}"
                    ));
                }
                saw_bom_exclusion = true;
                continue;
            }

            match x.cells(g) {
                Some(span) if span >= 1 => {
                    if x.draw(g) != (Drawn::Itself { cluster: g, span }) {
                        failures.push(format!("UI glyph {g:?} not drawn as-is"));
                    }
                }
                other => failures.push(format!(
                    "UI glyph {g:?} ({:?}, sources={sources:?}) not in safe intersection: {other:?}",
                    entry["code_points"]
                )),
            }
        }

        for required in ["↑", "↓", "┌", "┐", "└", "┘", "─", "│"] {
            if !seen_glyphs.contains(required) {
                failures.push(format!(
                    "required UI/border glyph missing from ui-glyphs.json: {required:?}"
                ));
            }
        }
        assert!(
            saw_bom_exclusion,
            "stale U+FEFF exclusion: remove it now that ui-glyphs.json no longer lists U+FEFF"
        );
        assert!(
            failures.is_empty(),
            "UI glyph inventory failures ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn docs_03_text_read_directly_produces_no_fallback_code_point_string() {
        let root = repo_root();
        let bytes = std::fs::read(root.join("docs/03-ux.md")).unwrap();
        let _doc_sha256: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let text = String::from_utf8(bytes).unwrap();

        let mut lines = text.lines();
        let found = lines.any(|line| line.trim() == "## 默认 Workspace");
        assert!(found, "docs/03-ux.md missing `## 默认 Workspace` heading");
        let first_paragraph = lines.find(|line| !line.trim().is_empty()).unwrap();
        assert!(
            first_paragraph
                .chars()
                .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "expected Chinese prose in first paragraph of `## 默认 Workspace`: {first_paragraph:?}"
        );

        let x = Intersection::embedded().unwrap();
        let mut failures = Vec::new();

        for width in [80usize, 120, 180] {
            let rows = x.layout(first_paragraph, width);
            for (row_idx, row) in rows.iter().enumerate() {
                if row.len() > width {
                    failures.push(format!(
                        "docs/03 first paragraph row {row_idx} exceeded width {width}: {}",
                        row.len()
                    ));
                }
                for placed in row {
                    if let Cell::Fallback(c) = placed.cell {
                        failures.push(format!(
                        "docs/03 first paragraph produced fallback char {c:?} at width {width} byte {}",
                        placed.at
                    ));
                    }
                }
            }
        }

        for (line_no, line) in text.lines().enumerate() {
            for g in line.graphemes(true) {
                if let Drawn::Fallback(fb) = x.draw(g) {
                    failures.push(format!(
                        "docs/03-ux.md line {} cluster {g:?} fell back to {fb}",
                        line_no + 1
                    ));
                }
            }
        }

        assert!(
            failures.is_empty(),
            "docs/03-ux.md produced fallback code-point strings ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn fallback_ascii_is_single_column_on_every_committed_path() {
        let x = Intersection::embedded().unwrap();
        assert_eq!(
            x.check_fallback(),
            Vec::<char>::new(),
            "fallback ASCII must be single-column in the complete intersection"
        );

        let tables = embedded::load_embedded_tables().unwrap();
        assert_eq!(
            tables.len(),
            embedded::EMBEDDED_PLATFORMS.len() * PATHS.len()
        );
        let mut failures = Vec::new();
        for table in &tables {
            for ch in FALLBACK_ASCII.chars() {
                let s = ch.to_string();
                let cases = table.case_results(&s);
                let safe_one = matches!(
                    &cases,
                    Some(got)
                        if got.start == CaseResult::Safe(1)
                            && got.non_zero == CaseResult::Safe(1)
                            && got.concatenation == CaseResult::Safe(1)
                            && got.last_column == CaseResult::Safe(1)
                );
                if !safe_one {
                    failures.push(format!(
                        "{}/{:?}: fallback char {ch:?} had per-case results {cases:?}",
                        table.platform, table.path
                    ));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "fallback ASCII not single-column on every path:\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn layout_places_wide_cluster_at_c_minus_s_and_wraps_whole_at_c_minus_s_plus_1() {
        let check_boundary = |ix: &Intersection, cluster: &str, span: u16, label: &str| {
            let s = usize::from(span);
            assert!(s >= 2, "{label}: CR048-001 requires s >= 2");
            assert_eq!(
                ix.cells(cluster),
                Some(span),
                "{label}: expected span {span}"
            );

            for width in [s, s + 1, s + 5, 80, 120, 180] {
                let prefix_len = width - s;
                let line_fit = format!("{}{cluster}Z", "a".repeat(prefix_len));
                let rows = ix.layout(&line_fit, width);
                assert_eq!(
                    rows.len(),
                    2,
                    "{label} C={width} at C-s: expected 2 rows, got {}",
                    rows.len()
                );
                assert_eq!(
                    rows[0].len(),
                    width,
                    "{label} C={width} at C-s: row 0 must end in exact last column"
                );
                assert_eq!(
                    rows[0][prefix_len],
                    Placed {
                        at: prefix_len,
                        cell: Cell::Head { cluster, span },
                    },
                    "{label} C={width} at C-s: head cell must sit at column C-s"
                );
                for (offset, cell) in rows[0][(prefix_len + 1)..width].iter().enumerate() {
                    let col = prefix_len + 1 + offset;
                    assert_eq!(
                        *cell,
                        Placed {
                            at: prefix_len,
                            cell: Cell::Continuation,
                        },
                        "{label} C={width} at C-s: continuation cell at col {col}"
                    );
                }
                assert_eq!(
                    rows[1],
                    vec![Placed {
                        at: prefix_len + cluster.len(),
                        cell: Cell::Head {
                            cluster: "Z",
                            span: 1
                        },
                    }],
                    "{label} C={width} at C-s: trailing marker must start row 1"
                );

                let prefix_over = width - s + 1;
                let line_wrap = format!("{}{cluster}Z", "a".repeat(prefix_over));
                let rows = ix.layout(&line_wrap, width);
                assert_eq!(
                    rows[0].len(),
                    prefix_over,
                    "{label} C={width} at C-s+1: row 0 must stop at C-s+1 with no part of cluster"
                );
                assert!(
                    rows[0].iter().all(|p| matches!(
                        p.cell,
                        Cell::Head {
                            cluster: "a",
                            span: 1
                        }
                    )),
                    "{label} C={width} at C-s+1: row 0 must contain only prefix"
                );
                assert_eq!(
                    rows[1][0],
                    Placed {
                        at: prefix_over,
                        cell: Cell::Head { cluster, span },
                    },
                    "{label} C={width} at C-s+1: whole cluster head must start row 1"
                );
                for (offset, cell) in rows[1][1..s].iter().enumerate() {
                    let col = 1 + offset;
                    assert_eq!(
                        *cell,
                        Placed {
                            at: prefix_over,
                            cell: Cell::Continuation,
                        },
                        "{label} C={width} at C-s+1: continuation at row 1 col {col}"
                    );
                }
                if width > s {
                    assert_eq!(
                        rows[1][s],
                        Placed {
                            at: prefix_over + cluster.len(),
                            cell: Cell::Head {
                                cluster: "Z",
                                span: 1
                            },
                        },
                        "{label} C={width} at C-s+1: trailing marker immediately follows span on row 1"
                    );
                } else {
                    assert_eq!(
                        rows[2][0],
                        Placed {
                            at: prefix_over + cluster.len(),
                            cell: Cell::Head {
                                cluster: "Z",
                                span: 1
                            },
                        },
                        "{label} C={width} at C-s+1: trailing marker starts row 2 when cluster fills row 1"
                    );
                }
            }

            let narrow = s - 1;
            let rows = ix.layout(cluster, narrow);
            assert!(rows.iter().all(|r| r.len() <= narrow));
            let rendered: String = rows
                .iter()
                .flatten()
                .map(|p| match p.cell {
                    Cell::Fallback(c) => c,
                    ref other => {
                        panic!("{label} C={narrow}: expected Fallback cell, got {other:?}")
                    }
                })
                .collect();
            assert_eq!(rendered, reversible_ascii(cluster));
        };

        let embedded_prod = Intersection::embedded().unwrap();
        check_boundary(embedded_prod, "中", 2, "embedded CJK s=2");
        check_boundary(embedded_prod, "🙂", 2, "embedded emoji s=2");
        check_boundary(embedded_prod, "✅", 2, "embedded check s=2");

        let span4_seq = embedded::load_embedded_tables()
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .sequences
            .into_keys()
            .find(|seq| embedded_prod.cells(seq) == Some(4))
            .unwrap();
        check_boundary(embedded_prod, &span4_seq, 4, "embedded span-4 sequence");

        let embedded_opt_b = Intersection::embedded_with::<true>().unwrap();
        check_boundary(&embedded_opt_b, "✈\u{fe0f}", 2, "embedded<true> VS16 s=2");

        let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
        let synth_tables: Vec<PathTable> = PATHS
            .iter()
            .map(|&path| PathTable {
                platform: "synthetic".to_owned(),
                path,
                ranges: vec![Range {
                    first: 0x20,
                    last: 0x7e,
                    measure: Measure::Cells(1),
                }],
                sequences: BTreeMap::from([(family.to_owned(), Measure::Cells(8))]),
            })
            .collect();
        let synth = Intersection::of(&["synthetic"], &synth_tables).unwrap();
        check_boundary(&synth, family, 8, "synthetic s=8");
    }

    #[test]
    fn loader_per_case_results_match_independent_classification_for_every_committed_item() {
        let fixtures = repo_root().join("tests/fixtures/terminal-width");
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        let mut total_items = 0usize;
        for platform in manifest["measurements"].as_object().unwrap().keys() {
            for path_name in ["direct", "ssh", "tmux", "ssh-tmux"] {
                let bytes =
                    std::fs::read(fixtures.join(platform).join(format!("{path_name}.json")))
                        .unwrap();
                let raw = RawCommittedTable::from_json_bytes(&bytes);
                let loaded = PathTable::from_measurements_json(&bytes).unwrap();
                let mut count = 0usize;

                for &(first, last, obs_idx) in &raw.ranges {
                    let obs = &raw.observations[obs_idx];
                    for cp in first..=last {
                        let ch = char::from_u32(cp).unwrap();
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        let (cells, expected) =
                            independent::classify_four_cases(raw.path, &obs.cases, &[cp]).unwrap();
                        assert_eq!(cells, obs.cells, "{platform}/{path_name} U+{cp:04X}: cells");
                        assert_eq!(
                            expected.union_reasons(),
                            obs.unsafe_reasons,
                            "{platform}/{path_name} U+{cp:04X}: union_reasons"
                        );
                        let got = loaded.case_results(s).unwrap();
                        assert!(
                            case_results_match(&got, &expected),
                            "{platform}/{path_name} U+{cp:04X}: loader per-case mismatch: got={got:?}, independent={expected:?}"
                        );
                        count += 1;
                    }
                }
                for (seq, &obs_idx) in &raw.sequences {
                    let obs = &raw.observations[obs_idx];
                    let text: String = seq.iter().map(|&cp| char::from_u32(cp).unwrap()).collect();
                    let (cells, expected) =
                        independent::classify_four_cases(raw.path, &obs.cases, seq).unwrap();
                    assert_eq!(cells, obs.cells, "{platform}/{path_name} {seq:04X?}: cells");
                    assert_eq!(
                        expected.union_reasons(),
                        obs.unsafe_reasons,
                        "{platform}/{path_name} {seq:04X?}: union_reasons"
                    );
                    let got = loaded.case_results(&text).unwrap();
                    assert!(
                        case_results_match(&got, &expected),
                        "{platform}/{path_name} {seq:04X?}: loader per-case mismatch: got={got:?}, independent={expected:?}"
                    );
                    count += 1;
                }
                assert!(count > 0, "{platform}/{path_name}: empty table");
                total_items += count;
            }
        }
        assert!(total_items >= 4 * 158_821);
    }

    #[test]
    fn acceptance_pure_independent_classifier_imports_nothing_from_classify() {
        let src =
            std::fs::read_to_string(repo_root().join("crates/hoh-client/tests/width_oracle.rs"))
                .unwrap();
        let mut forbidden = Vec::new();
        for (idx, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.starts_with("use ") && trimmed.contains("classify") {
                forbidden.push(format!("line {}: {trimmed}", idx + 1));
            }
        }
        assert!(
            forbidden.is_empty(),
            "width_oracle.rs must not import anything from classify.rs (T07S4B1-301): {forbidden:?}"
        );
        // Verify `mod independent` itself imports nothing from `super::` or `crate::width`.
        let start = src
            .find("mod independent {")
            .expect("width_oracle.rs must isolate its independent classifier in `mod independent`");
        let end = src[start..]
            .find("\n#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {")
            .map(|rel| start + rel)
            .expect("mod tests section after mod independent");
        let indep_src = &src[start..end];
        let mut indep_bad = Vec::new();
        for (idx, line) in indep_src.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.starts_with("use ")
                && (trimmed.contains("super::")
                    || trimmed.contains("crate::width")
                    || trimmed.contains("classify")
                    || trimmed.contains("CaseResult")
                    || trimmed.contains("CaseResults"))
            {
                indep_bad.push(format!("independent line {}: {trimmed}", idx + 1));
            }
        }
        assert!(
            indep_bad.is_empty(),
            "mod independent must import nothing from width/classify.rs: {indep_bad:?}"
        );
    }

    /// The same span-2 geometry as `classify.rs`'s pairing fixture, as raw JSON the independent
    /// classifier reads. `unpair_start` clears only case 0's wide-head flag.
    fn span2_snap_cases(unpair_start: bool) -> Vec<Value> {
        let left = i64::from(b'L');
        let item = -1_i64;
        let ruler: Vec<i64> = "0123456789"
            .chars()
            .map(|c| i64::from(u32::from(c)))
            .collect();
        let cell = |row: u16, col: u16, toks: Vec<i64>, wide: bool, cont: bool| {
            serde_json::json!([row, col, toks, wide, cont])
        };
        let ruler_cells = |row: u16, col: u16| -> Vec<Value> {
            ruler
                .iter()
                .enumerate()
                .map(|(i, &tok)| {
                    cell(
                        row,
                        col + u16::try_from(i).unwrap(),
                        vec![tok],
                        false,
                        false,
                    )
                })
                .collect()
        };
        let stage = |cursor: [u16; 2], cells: Vec<Value>| serde_json::json!({"outer": {"cursor": cursor, "cells": cells}, "pane": null, "dsr": null});
        let one = |start: [u16; 2],
                   copies: u16,
                   before_cur: [u16; 2],
                   after_cur: [u16; 2],
                   before_cells: Vec<Value>,
                   ruler_at: [u16; 2]| {
            let mut after_cells = before_cells.clone();
            after_cells.extend(ruler_cells(ruler_at[0], ruler_at[1]));
            serde_json::json!({
                "start": start,
                "copies": copies,
                "before_ruler": stage(before_cur, before_cells),
                "after_ruler": stage(after_cur, after_cells),
            })
        };
        let start_wide = !unpair_start;
        vec![
            one(
                [1, 0],
                1,
                [1, 2],
                [1, 12],
                vec![
                    cell(1, 0, vec![item], start_wide, false),
                    cell(1, 1, vec![], false, true),
                ],
                [1, 2],
            ),
            one(
                [1, 5],
                1,
                [1, 7],
                [1, 17],
                vec![
                    cell(1, 4, vec![left], false, false),
                    cell(1, 5, vec![item], true, false),
                    cell(1, 6, vec![], false, true),
                ],
                [1, 7],
            ),
            one(
                [1, 5],
                2,
                [1, 9],
                [1, 19],
                vec![
                    cell(1, 4, vec![left], false, false),
                    cell(1, 5, vec![item], true, false),
                    cell(1, 6, vec![], false, true),
                    cell(1, 7, vec![item], true, false),
                    cell(1, 8, vec![], false, true),
                ],
                [1, 9],
            ),
            one(
                [1, 127],
                1,
                [2, 2],
                [2, 12],
                vec![
                    cell(1, 126, vec![left], false, false),
                    cell(2, 0, vec![item], true, false),
                    cell(2, 1, vec![], false, true),
                ],
                [2, 2],
            ),
        ]
    }

    fn classify_span2(unpair_start: bool) -> Option<(Option<u16>, IndepCaseResults)> {
        let value = serde_json::Value::Array(span2_snap_cases(unpair_start));
        let cases: Vec<independent::SnapCase> = serde_json::from_value(value).unwrap();
        independent::classify_four_cases(independent::PathKind::Direct, &cases, &[u32::from('A')])
    }

    #[test]
    fn test_t07s4b2_r153_independent_paired_span2_stays_safe() {
        let (cells, results) = classify_span2(false).expect("paired span-2 fixture classifies");
        assert_eq!(
            cells,
            Some(2),
            "paired control must be Safe(2), got {results:?}"
        );
        assert!(
            matches!(
                (
                    &results.start,
                    &results.non_zero,
                    &results.concatenation,
                    &results.last_column
                ),
                (
                    IndepCaseResult::Safe(2),
                    IndepCaseResult::Safe(2),
                    IndepCaseResult::Safe(2),
                    IndepCaseResult::Safe(2)
                )
            ),
            "every paired case must be Safe(2), got {results:?}"
        );
    }

    #[test]
    fn test_t07s4b2_r153_independent_unpaired_continuation_is_unsafe() {
        let (cells, results) = classify_span2(true).expect("unpaired span-2 fixture classifies");
        match &results.start {
            IndepCaseResult::Unsafe(reasons)
                if reasons.iter().any(|r| r == "unpaired-continuation") => {}
            other => panic!(
                "unpaired continuation must be Unsafe(unpaired-continuation), got {other:?}; cells={cells:?}"
            ),
        }
        assert!(
            cells.is_none(),
            "unpaired continuation makes the observation Unsafe, got {cells:?}"
        );
    }

    #[test]
    fn test_t07s4b2_i5_independent_classifier_cannot_name_classify() {
        let root = repo_root();
        let oracle_path = root.join("crates/hoh-client/tests/width_oracle.rs");
        let oracle = std::fs::read_to_string(&oracle_path).unwrap();
        assert!(
            oracle_path.starts_with(root.join("crates/hoh-client/tests")),
            "the independent classifier must live under crates/hoh-client/tests"
        );
        assert!(
            oracle.contains("mod independent {"),
            "width_oracle.rs must isolate the classifier in mod independent"
        );
        // Pieces, so this file does not itself contain either forbidden path.
        let crate_path = ["crate::", "width::", "classify::", "decode"].concat();
        let public_path = ["hoh_client::", "width::", "classify::", "decode"].concat();
        assert!(
            !oracle.contains(&crate_path),
            "oracle source names the library-internal classify path"
        );
        assert!(
            !oracle.contains(&public_path),
            "oracle source names the public classify path"
        );
        assert!(
            !root
                .join("crates/hoh-client/src/width/acceptance_pure.rs")
                .exists(),
            "the classifier must not remain inside the library crate"
        );
        let width_rs =
            std::fs::read_to_string(root.join("crates/hoh-client/src/width.rs")).unwrap();
        assert!(!width_rs.contains("mod independent"));
        assert!(!width_rs.contains("acceptance_pure"));
        let src_width = root.join("crates/hoh-client/src/width");
        for entry in std::fs::read_dir(&src_width).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                !text.contains("mod independent {"),
                "library file {} still holds the independent classifier",
                path.display()
            );
        }
        let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("s4b2f1-i5-boundary");
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        reject_unresolved(&scratch, "crate_path.rs", &crate_path);
        reject_unresolved(&scratch, "public_path.rs", &public_path);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// `path` is a fully qualified decode call. In a crate that is not `hoh_client`, both the
    /// `crate::` spelling and the public spelling fail to resolve, and the error names that path.
    fn reject_unresolved(dir: &Path, file_name: &str, path: &str) {
        let src = dir.join(file_name);
        std::fs::write(
            &src,
            format!("pub fn probe() {{\n    let _ = {path}(&[] as &[i64], &[] as &[u32]);\n}}\n"),
        )
        .unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| panic!("RUSTC is unset"));
        let output = std::process::Command::new(rustc)
            .arg("--edition=2024")
            .arg("--crate-type=lib")
            .arg("--emit=metadata")
            .arg("-o")
            .arg(dir.join(format!("{file_name}.rmeta")))
            .arg(&src)
            .output()
            .unwrap_or_else(|_| panic!("rustc failed to start"));
        assert!(
            !output.status.success(),
            "injected call compiled, status {:?}",
            output.status.code()
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(path),
            "compiler error did not name the injected path"
        );
    }
}

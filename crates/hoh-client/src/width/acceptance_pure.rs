//! Pure renderer tests for the non-TUI then-clauses of AC-015-01 (CR-028 §4 rules 3 and 4,
//! CR-048 decisions 1-3 and test obligation CR048-001).
//!
//! Deliberately not named `test_015_*`: `test_015_01_*` is reserved for S4b-2 once the full
//! TUI draw-path wiring, guard, and four-path PTY proofs land.

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::classify::{
        CANONICAL_CASES, COLUMNS, Case, CaseResult, Cell as SnapCell, ROWS, RULER, Screen, Stage,
        decode, text as item_text,
    };
    use super::super::{
        ADOPTS_LAST_COLUMN_EXCEPTION, CaseResults, Cell, Drawn, FALLBACK_ASCII, Intersection,
        Measure, PATHS, PathTable, Placed, Range, TerminalPath, embedded, fallback,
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

    /// Raw committed table read directly from JSON, without using `PathTable::from_measurements_json`
    /// or `Intersection` (CR-048 decision 1).
    struct RawCommittedTable {
        path: TerminalPath,
        observations: Vec<RawObservation>,
        ranges: Vec<(u32, u32, usize)>,
        sequences: BTreeMap<Vec<u32>, usize>,
    }

    struct RawObservation {
        cells: Option<u16>,
        unsafe_reasons: BTreeSet<String>,
        cases: Vec<Case>,
    }

    impl RawCommittedTable {
        fn from_json_bytes(bytes: &[u8]) -> Self {
            let value: Value = serde_json::from_slice(bytes).unwrap();
            let path = match value["path"].as_str().unwrap() {
                "direct" => TerminalPath::Direct,
                "ssh" => TerminalPath::Ssh,
                "tmux" => TerminalPath::Tmux,
                "ssh-tmux" => TerminalPath::SshTmux,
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

    fn snap_pos(cursor: [u16; 2]) -> i32 {
        i32::from(cursor[0]) * i32::from(COLUMNS) + i32::from(cursor[1])
    }

    fn snap_local(stage: &Stage) -> std::borrow::Cow<'_, Stage> {
        let Some(pane) = &stage.pane else {
            return std::borrow::Cow::Borrowed(stage);
        };
        if pane.origin == [0, 0] {
            return std::borrow::Cow::Borrowed(stage);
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
        std::borrow::Cow::Owned(local)
    }

    fn snap_logical_cursor(stage: &Stage) -> [u16; 2] {
        stage.pane.as_ref().map_or(stage.outer.cursor, |pane| {
            [
                pane.cursor[0] + pane.origin[0],
                pane.cursor[1] + pane.origin[1],
            ]
        })
    }

    const GRID_LEN: usize = (ROWS as usize) * (COLUMNS as usize);

    fn index_screen(screen: &Screen, origin: [u16; 2]) -> [Option<&SnapCell>; GRID_LEN] {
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
                Some(cell) => out.push_str(&decode(&cell.2, item).ok()?),
                None => out.push(' '),
            }
        }
        Some(out)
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
                Some(c) => out.push_str(&decode(&c.2, item).ok()?),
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
    /// snapshots, without calling `classify_cases()` (T07S4B1-104: ensures per-case attribution
    /// bugs such as swapping concatenation and last-column results cannot hide behind shared code).
    fn independent_classify_cases(
        path: TerminalPath,
        cases: &[Case],
        item: &[u32],
    ) -> Option<(Option<u16>, CaseResults)> {
        if cases.len() != CANONICAL_CASES.len()
            || cases
                .iter()
                .zip(CANONICAL_CASES)
                .any(|(c, (start, copies))| c.start != start || c.copies != copies)
        {
            return None;
        }
        let (need_pane, need_dsr) = match path {
            TerminalPath::Direct => (false, false),
            TerminalPath::Ssh => (false, true),
            TerminalPath::Tmux | TerminalPath::SshTmux => (true, true),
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
        let original = item_text(item).ok()?;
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
                        let expected = decode(captured, item).ok()?;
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
                let wrapped_wide = at_start.is_none()
                    && before_grid
                        .get(next_row_idx)
                        .copied()
                        .flatten()
                        .is_some_and(|c| c.3);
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
                            && decode(&c.2, item).is_ok_and(|v| v == "L"))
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
                    !c.3 && !c.4 && decode(&c.2, item).is_ok_and(|v| v == expected.to_string())
                }) {
                    reasons.insert("ruler-cell-position-drift".to_owned());
                }
            }
            if case.start[1] > 0 {
                let left_idx = usize::from(case.start[0]) * usize::from(COLUMNS)
                    + usize::from(case.start[1] - 1);
                let left = before_grid.get(left_idx).copied().flatten();
                if !left.is_some_and(|c| decode(&c.2, item).is_ok_and(|v| v == "L")) {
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

            let case_result = if reasons.is_empty() && span > 0 {
                CaseResult::Safe(u16::try_from(span).ok()?)
            } else {
                CaseResult::Unsafe(reasons.into_iter().collect())
            };
            results.push(case_result);
        }

        let mut iter = results.into_iter();
        let case_results = CaseResults {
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

    /// Independent statement of CR-028 §4 rule 3 + CR-048 decision 2 computed directly from raw
    /// committed JSON snapshots without calling `Intersection`, `PathTable::from_measurements_json`,
    /// or `classify_cases` (CR-048 decision 1, T07S4B1-104).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum IndependentVerdict {
        Rule3Safe(u16),
        Decision2Eligible(u16),
        Fallback,
    }

    fn independent_verdict(item: &[u32], raw_tables: &[RawCommittedTable]) -> IndependentVerdict {
        if raw_tables.is_empty() {
            return IndependentVerdict::Fallback;
        }
        let mut start_spans = Vec::with_capacity(raw_tables.len());
        let mut any_last_col_unsafe = false;

        for table in raw_tables {
            let Some(obs) = table.observation_for(item) else {
                return IndependentVerdict::Fallback;
            };
            let Some((cells, case_results)) =
                independent_classify_cases(table.path, &obs.cases, item)
            else {
                return IndependentVerdict::Fallback;
            };
            if case_results.union_reasons() != obs.unsafe_reasons || cells != obs.cells {
                return IndependentVerdict::Fallback;
            }
            // Start, non-zero start, and concatenation must carry no unsafe reason in any table.
            let CaseResult::Safe(s0) = case_results.start else {
                return IndependentVerdict::Fallback;
            };
            let CaseResult::Safe(s1) = case_results.non_zero else {
                return IndependentVerdict::Fallback;
            };
            let CaseResult::Safe(s2) = case_results.concatenation else {
                return IndependentVerdict::Fallback;
            };
            if s0 == 0 || s1 != s0 || s2 != s0 {
                return IndependentVerdict::Fallback;
            }
            match &case_results.last_column {
                CaseResult::Safe(s3) if *s3 == s0 => {}
                CaseResult::Unsafe(reasons) if !reasons.is_empty() => {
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

    fn expected_cells(verdict: IndependentVerdict, adopt_exception: bool) -> Option<u16> {
        match verdict {
            IndependentVerdict::Rule3Safe(n) => Some(n),
            IndependentVerdict::Decision2Eligible(n) if adopt_exception => Some(n),
            IndependentVerdict::Decision2Eligible(_) | IndependentVerdict::Fallback => None,
        }
    }

    #[test]
    fn named_clusters_match_independent_table_derivation_under_both_exception_settings() {
        let root = repo_root();
        let corpus: Value = serde_json::from_slice(
            &std::fs::read(root.join("tests/fixtures/terminal-width/corpus.json")).unwrap(),
        )
        .unwrap();
        let raw_tables = load_all_raw_committed_tables();

        // Gather all 65 named clusters from corpus.json plus skin-tone modifiers and all committed
        // skin-tone modifier sequences (U+1F3FB..=U+1F3FF).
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

        // Add all 5 isolated skin-tone modifiers, thumb + each skin tone, and every skin-tone
        // modifier sequence present in the committed tables so consistent skin-tone clusters are
        // covered completely without a hand-written safe list.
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

        // Confirm every AC-015-01 named cluster is in the tested set (no hand-written expected class).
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
            let verdict = independent_verdict(item, &raw_tables);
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
                    None => Drawn::Fallback(fallback(cluster)),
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
        // Ensure all three verdict buckets were non-empty in the tested set so the exception branch
        // and fallback branch are genuinely exercised.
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

            // Documented non-drawn over-approximation exclusion (ui_glyph_inventory.rs:152-153):
            // U+FEFF (UTF-8 BOM, General Category Cf) appears solely in `hoh-core` BOM-stripping and
            // rejection predicates (`persistence/mod.rs:1120`, `unit.rs:46`, `skills.rs:414`), never
            // in UI text or borders.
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

        // Locate the `## 默认 Workspace` section anchor and read its first body paragraph directly.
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

        // Check first paragraph at 80, 120, and 180 columns via Intersection::layout.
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

        // Check every grapheme cluster across the entire docs/03-ux.md document.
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
                if cases != Some(CaseResults::all_safe(1)) {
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
                // 1. Start at column C - s: cluster ends in the exact last column (C - 1); 'Z' starts row 1.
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

                // 2. Start at column C - s + 1: whole cluster moves to row 1 col 0; row 0 has none of it.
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

            // 3. Width C = s - 1 (narrower than span): cluster falls back to ASCII wrapped within C.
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
            assert_eq!(rendered, fallback(cluster));
        };

        let embedded_prod = Intersection::embedded().unwrap();
        check_boundary(embedded_prod, "中", 2, "embedded CJK s=2");
        check_boundary(embedded_prod, "🙂", 2, "embedded emoji s=2");
        check_boundary(embedded_prod, "✅", 2, "embedded check s=2");

        // Pick a real span-4 safe sequence dynamically from the embedded tables (no hand-written list).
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

        // Also test a CR-048 decision-2 eligible cluster under adopt=true.
        let embedded_opt_b = Intersection::embedded_with::<true>().unwrap();
        check_boundary(&embedded_opt_b, "✈\u{fe0f}", 2, "embedded<true> VS16 s=2");

        // And a synthetic span-8 cluster (s > 4).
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
        // Exhaustively verify all 4 x 158,821 committed items: the loader's per-case results must
        // match direct independent per-case classification of every snapshot, and every kept
        // CaseResults' union_reasons() must equal the table's merged unsafe_reasons (T07S4B1-104).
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
                            independent_classify_cases(raw.path, &obs.cases, &[cp]).unwrap();
                        assert_eq!(cells, obs.cells, "{platform}/{path_name} U+{cp:04X}: cells");
                        assert_eq!(
                            expected.union_reasons(),
                            obs.unsafe_reasons,
                            "{platform}/{path_name} U+{cp:04X}: union_reasons"
                        );
                        let got = loaded.case_results(s);
                        assert_eq!(
                            got,
                            Some(expected),
                            "{platform}/{path_name} U+{cp:04X}: loader per-case mismatch"
                        );
                        count += 1;
                    }
                }
                for (seq, &obs_idx) in &raw.sequences {
                    let obs = &raw.observations[obs_idx];
                    let text: String = seq.iter().map(|&cp| char::from_u32(cp).unwrap()).collect();
                    let (cells, expected) =
                        independent_classify_cases(raw.path, &obs.cases, seq).unwrap();
                    assert_eq!(cells, obs.cells, "{platform}/{path_name} {seq:04X?}: cells");
                    assert_eq!(
                        expected.union_reasons(),
                        obs.unsafe_reasons,
                        "{platform}/{path_name} {seq:04X?}: union_reasons"
                    );
                    let got = loaded.case_results(&text);
                    assert_eq!(
                        got,
                        Some(expected),
                        "{platform}/{path_name} {seq:04X?}: loader per-case mismatch"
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
        let src = std::fs::read_to_string(
            repo_root().join("crates/hoh-client/src/width/acceptance_pure.rs"),
        )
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
            "acceptance_pure.rs must not import anything from classify.rs (T07S4B1-301): {forbidden:?}"
        );
        assert!(
            src.contains("mod independent {"),
            "acceptance_pure.rs must isolate its independent classifier in `mod independent` with zero width/classify imports (T07S4B1-301)"
        );
    }
}

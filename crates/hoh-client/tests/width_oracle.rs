//! Pure renderer tests for the non-TUI then-clauses of AC-015-01 (CR-028 §4 rules 3 and 4,
//! CR-048 decisions 1-3 and test obligation CR048-001).
//!
//! Deliberately not named `test_015_*`: `test_015_01_*` is reserved for S4b-2 step 2 once the
//! full TUI draw-path wiring, guard, and four-path PTY proofs land.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use hoh_client::width::{
        ADOPTS_LAST_COLUMN_EXCEPTION, CaseResult, CaseResults, Cell, Drawn, FALLBACK_ASCII,
        Intersection, Measure, PATHS, PathTable, Placed, Range, TableError, embedded,
    };

    /// CR-028 §4 rule 4, from the code points: `<U+XXXX U+YYYY>`, uppercase, at least four digits.
    fn reversible_ascii(cluster: &str) -> String {
        let parts: Vec<String> = cluster
            .chars()
            .map(|c| format!("U+{:04X}", u32::from(c)))
            .collect();
        format!("<{}>", parts.join(" "))
    }
    use hoh_width_oracle::{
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

    /// Reason lists are sets: order does not matter, and equal length is not equality (T14).
    fn case_result_matches(got: &CaseResult, expected: &IndepCaseResult) -> bool {
        match (got, expected) {
            (CaseResult::Safe(a), IndepCaseResult::Safe(b)) => a == b,
            (CaseResult::Unsafe(a), IndepCaseResult::Unsafe(b)) => {
                let left: BTreeSet<&str> = a.iter().map(String::as_str).collect();
                let right: BTreeSet<&str> = b.iter().map(String::as_str).collect();
                left == right
            }
            _ => false,
        }
    }

    #[test]
    fn test_015_t14_equal_size_different_reason_sets_do_not_match() {
        let got = CaseResult::Unsafe(vec!["last-column-span-drift".to_owned()]);
        let expected = IndepCaseResult::Unsafe(vec!["neighbour-dependent-span".to_owned()]);
        assert!(
            !case_result_matches(&got, &expected),
            "equal-size different-content reason sets are not the same set"
        );
        let got = CaseResult::Unsafe(vec!["b".to_owned(), "a".to_owned()]);
        let expected = IndepCaseResult::Unsafe(vec!["a".to_owned(), "b".to_owned()]);
        assert!(
            case_result_matches(&got, &expected),
            "the same reasons in a different order are one set"
        );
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
        // `ADOPTS_LAST_COLUMN_EXCEPTION` is true (M4-T07 S4b-2 2b-1), so production `embedded()` is the
        // `<true>` intersection. The `<false>` builder is `embedded::build_intersection_adopting`.
        const { assert!(ADOPTS_LAST_COLUMN_EXCEPTION) };
        let opt_a = &embedded::build_intersection_adopting(false).unwrap();

        let mut failures = Vec::new();
        let mut saw_rule3_safe = 0usize;
        let mut saw_decision2_eligible = 0usize;
        let mut saw_fallback = 0usize;

        for (item, cluster) in &clusters {
            let verdict = hoh_width_oracle::verdict(item, &raw_tables);
            match verdict {
                IndependentVerdict::Rule3Safe(_) => saw_rule3_safe += 1,
                IndependentVerdict::Decision2Eligible(_) => saw_decision2_eligible += 1,
                IndependentVerdict::Fallback => saw_fallback += 1,
            }

            let want_prod = expected_cells(verdict, ADOPTS_LAST_COLUMN_EXCEPTION);
            let want_a = expected_cells(verdict, false);
            let want_eligible = match verdict {
                IndependentVerdict::Decision2Eligible(n) => Some(n),
                _ => None,
            };

            for (label, ix, want) in [
                ("embedded(prod)", &prod, want_prod),
                ("embedded<false>", opt_a, want_a),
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

        let raw_tables = load_all_raw_committed_tables();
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

            // Expected span is the oracle's, never `x.cells` (T11, R-251).
            let item: Vec<u32> = g.chars().map(u32::from).collect();
            let verdict = hoh_width_oracle::verdict(&item, &raw_tables);
            let want = expected_cells(verdict, ADOPTS_LAST_COLUMN_EXCEPTION);
            match want {
                Some(span) if span >= 1 => {
                    if x.cells(g) != Some(span) {
                        failures.push(format!(
                            "UI glyph {g:?} cells {:?} != oracle span {span}",
                            x.cells(g)
                        ));
                    } else if x.draw(g) != (Drawn::Itself { cluster: g, span }) {
                        failures.push(format!(
                            "UI glyph {g:?} not drawn as-is at oracle span {span}"
                        ));
                    }
                }
                other => failures.push(format!(
                    "UI glyph {g:?} ({:?}, sources={sources:?}) not in the oracle safe intersection: {other:?}",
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
        check_boundary(&embedded_prod, "中", 2, "embedded CJK s=2");
        check_boundary(&embedded_prod, "🙂", 2, "embedded emoji s=2");
        check_boundary(&embedded_prod, "✅", 2, "embedded check s=2");

        let span4_seq = embedded::load_embedded_tables()
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .sequences
            .into_keys()
            .find(|seq| embedded_prod.cells(seq) == Some(4))
            .unwrap();
        check_boundary(&embedded_prod, &span4_seq, 4, "embedded span-4 sequence");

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

    /// An item of a committed table: a code point of a range or a sequence, and the place of its observation.
    enum Item<'a> {
        Single(u32, usize),
        Sequence(&'a [u32], usize),
    }

    /// The items of `part`, each checked: the independent classifier against the committed observation, and the loader
    /// against the classifier, case by case. Returns how many there were.
    fn check_items(
        raw: &RawCommittedTable,
        loaded: &PathTable,
        platform: &str,
        path_name: &str,
        part: &[Item<'_>],
    ) -> usize {
        let mut count = 0usize;
        for item in part {
            match *item {
                Item::Single(cp, obs_idx) => {
                    let obs = &raw.observations[obs_idx];
                    let ch = char::from_u32(cp).unwrap();
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    let (cells, expected) =
                        hoh_width_oracle::classify_four_cases(raw.path, &obs.cases, &[cp]).unwrap();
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
                }
                Item::Sequence(seq, obs_idx) => {
                    let obs = &raw.observations[obs_idx];
                    let text: String = seq.iter().map(|&cp| char::from_u32(cp).unwrap()).collect();
                    let (cells, expected) =
                        hoh_width_oracle::classify_four_cases(raw.path, &obs.cases, seq).unwrap();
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
                }
            }
            count += 1;
        }
        count
    }

    #[test]
    fn loader_per_case_results_match_independent_classification_for_every_committed_item() {
        let fixtures = repo_root().join("tests/fixtures/terminal-width");
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        let mut total_items = 0usize;
        // A minute and more on one thread: every table's items are dealt out to one thread per processor.
        let workers = std::thread::available_parallelism().map_or(1, usize::from);
        for platform in manifest["measurements"].as_object().unwrap().keys() {
            for path_name in ["direct", "ssh", "tmux", "ssh-tmux"] {
                let bytes =
                    std::fs::read(fixtures.join(platform).join(format!("{path_name}.json")))
                        .unwrap();
                let raw = RawCommittedTable::from_json_bytes(&bytes);
                let loaded = PathTable::from_measurements_json(&bytes).unwrap();
                let singles = raw.ranges.iter().flat_map(|&(first, last, obs_idx)| {
                    (first..=last).map(move |cp| Item::Single(cp, obs_idx))
                });
                let sequences = raw.sequences.iter();
                let items: Vec<Item<'_>> = singles
                    .chain(sequences.map(|(seq, &obs_idx)| Item::Sequence(seq, obs_idx)))
                    .collect();
                let count: usize = std::thread::scope(|on| {
                    let running: Vec<_> = items
                        .chunks(items.len().div_ceil(workers).max(1))
                        .map(|part| {
                            let (raw, loaded) = (&raw, &loaded);
                            on.spawn(move || check_items(raw, loaded, platform, path_name, part))
                        })
                        .collect();
                    // A failed item's message is on stderr from its thread; its panic goes on here.
                    running
                        .into_iter()
                        .map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
                        .sum()
                });
                assert!(count > 0, "{platform}/{path_name}: empty table");
                assert_eq!(count, items.len(), "{platform}/{path_name}: items checked");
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
        // The classifier is the `hoh-width-oracle` crate. Naming `hoh_client` there fails
        // `test_t07s4b2_i5_oracle_crate_cannot_name_hoh_client` (T10).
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
        let cases: Vec<hoh_width_oracle::SnapCase> = serde_json::from_value(value).unwrap();
        hoh_width_oracle::classify_four_cases(
            hoh_width_oracle::PathKind::Direct,
            &cases,
            &[u32::from('A')],
        )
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

    /// The committed tmux table with a `live` screen in one stage of what it holds for U+0041, changed by `edit`.
    fn tmux_with_live(path: &str, edit: impl FnOnce(&mut Value)) -> (Value, usize) {
        let file = repo_root()
            .join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64")
            .join(format!("{path}.json"));
        let mut table: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let ranges = table["ranges"].as_array().unwrap();
        let of_a = ranges
            .iter()
            .find(|r| r["first"].as_u64().unwrap() <= 0x41 && 0x41 <= r["last"].as_u64().unwrap());
        let at = usize::try_from(of_a.unwrap()["observation"].as_u64().unwrap()).unwrap();
        edit(&mut table["observations"][at]["cases"]);
        (table, at)
    }

    fn drifted(stage: &Value, cursor: bool, cell: bool) -> Value {
        let mut live = stage["outer"].clone();
        if cursor {
            live["cursor"][1] = Value::from(live["cursor"][1].as_u64().unwrap() - 1);
        }
        if cell {
            live["cells"][0][2] = serde_json::json!([88]);
        }
        live
    }

    /// DC-T07S4B2-STEP2 Amendment 7, L3, by the independent classifier: the case whose stage has another screen before
    /// tmux's redraw is unsafe for that reason, and the other three are what they were.
    #[test]
    fn t07s4_the_independent_classifier_gives_live_outer_drift() {
        for (cursor, cell) in [(true, false), (false, true), (true, true)] {
            for stage in ["before_ruler", "after_ruler"] {
                let (table, at) = tmux_with_live("tmux", |cases| {
                    cases[1][stage]["live"] = drifted(&cases[1][stage], cursor, cell);
                });
                let raw = RawCommittedTable::from_json_bytes(&serde_json::to_vec(&table).unwrap());
                let (cells, results) = hoh_width_oracle::classify_four_cases(
                    raw.path,
                    &raw.observations[at].cases,
                    &[0x41],
                )
                .unwrap();
                assert_eq!(cells, None, "{stage} cursor {cursor} cell {cell}");
                let safe = IndepCaseResult::Safe(1);
                let want = IndepCaseResults {
                    start: safe.clone(),
                    non_zero: IndepCaseResult::Unsafe(vec!["live-outer-drift".to_owned()]),
                    concatenation: safe.clone(),
                    last_column: safe,
                };
                assert_eq!(results, want, "{stage} cursor {cursor} cell {cell}");
            }
        }
    }

    /// L2 by the independent reader: its reasons for refusing a table with a `live` that says nothing, or without a pane.
    #[test]
    fn t07s4_the_independent_reader_refuses_a_live_that_is_none() {
        let refusal = |table: &Value| -> String {
            let bytes = serde_json::to_vec(table).unwrap();
            let read = std::panic::catch_unwind(|| RawCommittedTable::from_json_bytes(&bytes));
            let error = read.expect_err("the table was accepted");
            let text = error.downcast_ref::<String>().cloned();
            text.unwrap_or_else(|| format!("{:?}", error.downcast_ref::<&str>()))
        };
        let same = "live shows what outer shows";
        let (equal, _) = tmux_with_live("tmux", |cases| {
            cases[1]["before_ruler"]["live"] = cases[1]["before_ruler"]["outer"].clone();
        });
        assert!(refusal(&equal).contains(same), "{}", refusal(&equal));
        // In the committed snapshot of the last column the pane waits for the wrap in column 128 and the redrawn outer
        // cursor is in 127: a live cursor that waits with the pane is the same place.
        let waiting = |live: u16| {
            let edit = |cases: &mut Value| {
                let stage = &mut cases[3]["before_ruler"];
                assert_eq!(stage["pane"]["cursor"], serde_json::json!([1, 128]));
                assert_eq!(stage["outer"]["cursor"], serde_json::json!([1, 127]));
                stage["live"] = stage["outer"].clone();
                stage["live"]["cursor"] = serde_json::json!([1, live]);
            };
            tmux_with_live("ssh-tmux", edit).0
        };
        assert!(refusal(&waiting(128)).contains(same));
        let kept = serde_json::to_vec(&waiting(126)).unwrap();
        assert!(!RawCommittedTable::from_json_bytes(&kept).ranges.is_empty());

        for path in ["direct", "ssh"] {
            let (table, _) = tmux_with_live(path, |cases| {
                cases[1]["before_ruler"]["live"] = drifted(&cases[1]["before_ruler"], true, true);
            });
            let said = refusal(&table);
            assert!(said.contains("live without a pane"), "{path}: {said}");
        }
        let (null, _) = tmux_with_live("tmux", |cases| {
            cases[1]["before_ruler"]["live"] = Value::Null;
        });
        assert!(refusal(&null).contains("invalid type: null"));
    }

    /// The cases of `live-cases.json`, each put into a stage of what a tmux table holds for U+0041 and handed to `load`,
    /// which says why it refuses the table: the answers one classifier gives, written on its own, and the file's.
    fn answers(load: fn(&[u8]) -> Result<(), String>, same: &str, repeated: &str) {
        let file = repo_root().join("tests/fixtures/terminal-width/live-cases.json");
        let file: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let (table, at) = tmux_with_live("tmux", |_| ());
        let with = |edit: &dyn Fn(&mut Value)| -> Result<(), String> {
            let mut table = table.clone();
            let mut only = table["observations"][at].clone();
            edit(&mut only["cases"][1]["before_ruler"]);
            table["observations"] = serde_json::json!([only]);
            table["ranges"] = serde_json::json!([{"first": 0x41, "last": 0x41, "observation": 0}]);
            table["sequences"] = serde_json::json!([]);
            load(&serde_json::to_vec(&table).unwrap())
        };
        let mut wrong = Vec::new();
        let mut check = |name: String, got: Result<(), String>, want: Option<&str>| {
            let right = match (&got, want) {
                (Ok(()), None) => true,
                (Err(said), Some(reason)) => said.contains(reason),
                _ => false,
            };
            if !right {
                wrong.push(format!("{name}: {got:?}"));
            }
        };

        let cursors = file["cursors"].as_array().unwrap();
        for case in cursors {
            let got = with(&|stage| {
                let mut live = stage["outer"].clone();
                live["cursor"][1] = case["live"].clone();
                match case["cells"].as_str().unwrap() {
                    "equal" => {}
                    "one differs" => live["cells"][0][2] = serde_json::json!([88]),
                    other => panic!("{other}"),
                }
                stage["outer"]["cursor"][1] = case["outer"].clone();
                stage["pane"]["cursor"][1] = case["pane"].clone();
                stage["dsr"][1] = case["pane"].clone();
                stage["live"] = live;
            });
            let want = match case["answer"].as_str().unwrap() {
                "refused: the same screen" => Some(same),
                "a live screen" => None,
                other => panic!("{other}"),
            };
            check(case.to_string(), got, want);
        }

        for case in file["repeated"].as_array().unwrap() {
            let list = case["list"].as_str().unwrap();
            let got = with(&|stage| {
                if list == "live" {
                    stage["live"] = drifted(stage, true, false);
                }
                let cells = stage[list]["cells"].as_array_mut().unwrap();
                let adds = &case["adds"];
                assert!(cells.iter().any(|c| c[0] == adds[0] && c[1] == adds[1]));
                cells.push(adds.clone());
            });
            check(case.to_string(), got, Some(repeated));
        }
        // As many cells in both, one of `outer` missing in `live` behind the neighbour that stands there twice.
        let got = with(&|stage| {
            stage["live"] = stage["outer"].clone();
            stage["live"]["cells"][1] = stage["live"]["cells"][0].clone();
        });
        check("one hidden behind another".to_owned(), got, Some(repeated));

        assert_eq!(wrong, Vec::<String>::new(), "of {} and 5", cursors.len());
        assert_eq!(cursors.len(), 2 * 9 * 2);
    }

    /// T07S4-R-150 and R-151 by the loader of the product.
    #[test]
    fn t07s4_the_table_loader_answers_the_live_cases() {
        answers(
            |bytes| {
                let loaded = PathTable::from_measurements_json(bytes);
                loaded.map(|_| ()).map_err(|e| format!("{e:?}"))
            },
            "live outer screen is the same as the outer one",
            "a screen has one cell position twice",
        );
    }

    /// T07S4-R-150 and R-151 by the independent reader.
    #[test]
    fn t07s4_the_independent_reader_answers_the_live_cases() {
        answers(
            |bytes| {
                let read = std::panic::catch_unwind(|| RawCommittedTable::from_json_bytes(bytes));
                read.map(|_| ()).map_err(|error| {
                    let text = error.downcast_ref::<String>().cloned();
                    text.unwrap_or_else(|| format!("{:?}", error.downcast_ref::<&str>()))
                })
            },
            "live shows what outer shows",
            "one position twice",
        );
    }

    fn direct_zhong_cases_with_extra(
        extra: Option<Value>,
    ) -> (Option<u16>, hoh_width_oracle::IndepCaseResults) {
        let bytes = std::fs::read(
            repo_root().join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"),
        )
        .unwrap();
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        let obs = value["ranges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|range| {
                range["first"].as_u64().unwrap() <= 0x4E2D
                    && 0x4E2D <= range["last"].as_u64().unwrap()
            })
            .unwrap()["observation"]
            .as_u64()
            .unwrap() as usize;
        assert_eq!(obs, 50, "direct U+4E2D observation index");
        if let Some(cell) = extra {
            for case in value["observations"][obs]["cases"].as_array_mut().unwrap() {
                case["after_ruler"]["outer"]["cells"]
                    .as_array_mut()
                    .unwrap()
                    .push(cell.clone());
            }
        }
        let cases: Vec<hoh_width_oracle::SnapCase> =
            serde_json::from_value(value["observations"][obs]["cases"].clone()).unwrap();
        hoh_width_oracle::classify_four_cases(hoh_width_oracle::PathKind::Direct, &cases, &[0x4E2D])
            .unwrap()
    }

    #[test]
    fn test_015_t13_duplicate_continuation_is_refused_before_the_grid() {
        let (cells, _) = direct_zhong_cases_with_extra(None);
        assert_eq!(cells, Some(2), "unmodified direct U+4E2D is Safe(2)");
        let (cells, results) =
            direct_zhong_cases_with_extra(Some(serde_json::json!([1, 0, [], false, true])));
        assert!(
            cells.is_none(),
            "a duplicate continuation must not stay Safe(2), got {results:?}"
        );
        for case in [
            &results.start,
            &results.non_zero,
            &results.concatenation,
            &results.last_column,
        ] {
            match case {
                hoh_width_oracle::IndepCaseResult::Unsafe(reasons)
                    if reasons
                        .iter()
                        .any(|reason| reason == "unpaired-continuation") => {}
                other => panic!("expected unpaired-continuation, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_015_t13_out_of_range_continuation_is_refused_before_the_grid() {
        let (cells, results) =
            direct_zhong_cases_with_extra(Some(serde_json::json!([1, 128, [], false, true])));
        assert!(
            cells.is_none(),
            "an out-of-range continuation must not stay Safe(2), got {results:?}"
        );
        match &results.start {
            hoh_width_oracle::IndepCaseResult::Unsafe(reasons)
                if reasons
                    .iter()
                    .any(|reason| reason == "unpaired-continuation") => {}
            other => panic!("expected unpaired-continuation, got {other:?}"),
        }
    }

    /// Packages the resolved closure of `hoh-width-oracle` may name. Written by hand from the
    /// registry crates that `cargo metadata --locked --offline` walks for this member.
    const ORACLE_ALLOW: &[&str] = &[
        "hoh-width-oracle",
        "itoa",
        "memchr",
        "proc-macro2",
        "quote",
        "serde",
        "serde_core",
        "serde_derive",
        "serde_json",
        "syn",
        "unicode-ident",
        "zmij",
    ];

    const WORKSPACE_MEMBERS: &[&str] = &[
        "crates/hoh-core",
        "crates/hoh-agents",
        "crates/hoh-client",
        "crates/hoh-app",
        "crates/hoh-width",
        "tools/terminal-width",
        "tools/width-oracle",
    ];

    fn cargo_program() -> std::ffi::OsString {
        std::env::var_os("CARGO").unwrap_or_else(|| std::ffi::OsString::from("cargo"))
    }

    fn cargo_metadata(manifest: &Path) -> Result<Value, String> {
        cargo_metadata_with(manifest, &[])
    }

    fn cargo_metadata_with(manifest: &Path, extra: &[&str]) -> Result<Value, String> {
        let mut command = std::process::Command::new(cargo_program());
        command.args(["metadata", "--locked", "--offline", "--format-version", "1"]);
        command.args(extra);
        command
            .arg("--manifest-path")
            .arg(manifest)
            .env("CARGO_TERM_COLOR", "never");
        let output = command
            .output()
            .map_err(|err| format!("rule=E5 file=cargo-metadata item=spawn {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "rule=E5 file=cargo-metadata item=exit {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        serde_json::from_slice(&output.stdout).map_err(|err| err.to_string())
    }

    /// Package ids reachable from `hoh-width-oracle`, including itself.
    fn closure_edge_ids(metadata: &Value) -> Result<BTreeSet<String>, String> {
        let packages = metadata
            .get("packages")
            .and_then(|item| item.as_array())
            .ok_or("packages")?;
        let mut oracle_id: Option<&str> = None;
        for pkg in packages {
            if pkg.get("name").and_then(|item| item.as_str()) == Some("hoh-width-oracle") {
                if oracle_id.is_some() {
                    return Err("rule=E5 file=hoh-width-oracle item=duplicate".to_owned());
                }
                oracle_id = Some(pkg.get("id").and_then(|item| item.as_str()).ok_or("id")?);
            }
        }
        let oracle_id = oracle_id.ok_or("rule=E5 file=hoh-width-oracle item=missing")?;
        let nodes = metadata
            .get("resolve")
            .and_then(|item| item.get("nodes"))
            .and_then(|item| item.as_array())
            .ok_or("nodes")?;
        let mut deps_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for node in nodes {
            let id = node
                .get("id")
                .and_then(|item| item.as_str())
                .ok_or("node")?;
            let mut deps = Vec::new();
            for dep in node
                .get("deps")
                .and_then(|item| item.as_array())
                .ok_or("deps")?
            {
                if let Some(pkg) = dep.get("pkg").and_then(|item| item.as_str()) {
                    deps.push(pkg);
                }
            }
            deps_of.insert(id, deps);
        }
        let mut closure = BTreeSet::new();
        let mut stack = vec![oracle_id];
        while let Some(id) = stack.pop() {
            if !closure.insert(id.to_owned()) {
                continue;
            }
            if let Some(deps) = deps_of.get(id) {
                stack.extend(deps.iter().copied());
            }
        }
        Ok(closure)
    }

    /// Explicit `[features]` keys and optional-dependency names on the oracle package.
    fn declared_switches(metadata: &Value) -> Result<Vec<String>, String> {
        let packages = metadata
            .get("packages")
            .and_then(|item| item.as_array())
            .ok_or("packages")?;
        let pkg = packages
            .iter()
            .find(|item| {
                item.get("name").and_then(|name| name.as_str()) == Some("hoh-width-oracle")
            })
            .ok_or("rule=E5 file=hoh-width-oracle item=missing")?;
        let mut names = BTreeSet::new();
        if let Some(table) = pkg.get("features").and_then(|item| item.as_object()) {
            for key in table.keys() {
                if key != "default" {
                    names.insert(key.clone());
                }
            }
        }
        if let Some(deps) = pkg.get("dependencies").and_then(|item| item.as_array()) {
            for dep in deps {
                if dep.get("optional").and_then(|item| item.as_bool()) == Some(true)
                    && let Some(name) = dep.get("name").and_then(|item| item.as_str())
                {
                    names.insert(name.to_owned());
                }
            }
        }
        Ok(names.into_iter().collect())
    }

    /// E5 (a). Resolved closure of `hoh-width-oracle`: normal, build and dev edges, every
    /// activated feature. A hit names the package, never a manifest fragment.
    fn oracle_closure_violations(metadata: &Value) -> Result<Vec<String>, String> {
        let members: BTreeSet<&str> = metadata
            .get("workspace_members")
            .and_then(|item| item.as_array())
            .ok_or("workspace_members")?
            .iter()
            .filter_map(|item| item.as_str())
            .collect();
        let packages = metadata
            .get("packages")
            .and_then(|item| item.as_array())
            .ok_or("packages")?;
        let mut by_id: BTreeMap<&str, &Value> = BTreeMap::new();
        let mut oracle_id: Option<&str> = None;
        for pkg in packages {
            let id = pkg.get("id").and_then(|item| item.as_str()).ok_or("id")?;
            by_id.insert(id, pkg);
            if pkg.get("name").and_then(|item| item.as_str()) == Some("hoh-width-oracle") {
                if oracle_id.is_some() {
                    return Err("rule=E5 file=hoh-width-oracle item=duplicate".to_owned());
                }
                oracle_id = Some(id);
            }
        }
        let oracle_id = oracle_id.ok_or("rule=E5 file=hoh-width-oracle item=missing")?;
        let nodes = metadata
            .get("resolve")
            .and_then(|item| item.get("nodes"))
            .and_then(|item| item.as_array())
            .ok_or("nodes")?;
        let mut deps_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for node in nodes {
            let id = node
                .get("id")
                .and_then(|item| item.as_str())
                .ok_or("node")?;
            let mut deps = Vec::new();
            for dep in node
                .get("deps")
                .and_then(|item| item.as_array())
                .ok_or("deps")?
            {
                if let Some(pkg) = dep.get("pkg").and_then(|item| item.as_str()) {
                    deps.push(pkg);
                }
            }
            deps_of.insert(id, deps);
        }
        let mut closure = BTreeSet::new();
        let mut stack = vec![oracle_id];
        while let Some(id) = stack.pop() {
            if !closure.insert(id) {
                continue;
            }
            if let Some(deps) = deps_of.get(id) {
                stack.extend(deps.iter().copied());
            }
        }
        let mut hits = Vec::new();
        for id in &closure {
            let pkg = by_id.get(id).copied().ok_or("resolve package")?;
            let name = pkg
                .get("name")
                .and_then(|item| item.as_str())
                .ok_or("name")?;
            let path_dep = match pkg.get("source") {
                None | Some(Value::Null) => true,
                Some(_) => false,
            };
            let allowed = ORACLE_ALLOW.contains(&name);
            let other_member = members.contains(id) && name != "hoh-width-oracle";
            if !allowed || (path_dep && name != "hoh-width-oracle") || other_member {
                hits.push(format!("rule=E5 file=hoh-width-oracle item={name}"));
            }
        }
        hits.sort();
        hits.dedup();
        Ok(hits)
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fresh_scratch(label: &str) -> Scratch {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("s4b2f4d-oracle-{label}-{nanos}"));
        let _ = std::fs::remove_dir_all(&path);
        Scratch(path)
    }

    fn copy_file(from: &Path, to: &Path) {
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(from, to).unwrap();
    }

    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dest = to.join(entry.file_name());
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                copy_tree(&entry.path(), &dest);
            } else if kind.is_file() {
                std::fs::copy(entry.path(), &dest).unwrap();
            } else {
                panic!("rule=E5 file={} item=symlink", entry.path().display());
            }
        }
    }

    fn touch_stub(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"// staged target stub\n").unwrap();
    }

    /// Private workspace: real root manifest and lock, every member manifest, and the oracle
    /// sources. Other members keep a stub target so cargo can load the workspace, and are not built.
    fn stage_oracle_workspace(dest: &Path) {
        let root = repo_root();
        copy_file(&root.join("Cargo.toml"), &dest.join("Cargo.toml"));
        copy_file(&root.join("Cargo.lock"), &dest.join("Cargo.lock"));
        for member in WORKSPACE_MEMBERS {
            if *member == "tools/width-oracle" {
                copy_tree(&root.join(member), &dest.join(member));
            } else {
                copy_file(
                    &root.join(member).join("Cargo.toml"),
                    &dest.join(member).join("Cargo.toml"),
                );
            }
        }
        let stubs = [
            "crates/hoh-core/src/lib.rs",
            "crates/hoh-core/tests/reaper.rs",
            "crates/hoh-agents/src/lib.rs",
            "crates/hoh-client/src/lib.rs",
            "crates/hoh-app/src/lib.rs",
            "crates/hoh-app/src/main.rs",
            "crates/hoh-app/examples/m4_measure/main.rs",
            "tools/terminal-width/examples/measure/main.rs",
            "crates/hoh-width/src/lib.rs",
        ];
        for stub in stubs {
            touch_stub(&dest.join(stub));
        }
    }

    fn cargo_at(manifest: &Path, target: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new(cargo_program())
            .args(args)
            .arg("--manifest-path")
            .arg(manifest)
            .env("CARGO_TARGET_DIR", target)
            .env("CARGO_TERM_COLOR", "never")
            .output()
            .unwrap()
    }

    /// Parse the lock and insert `dep` on `package`. Order of the existing list does not matter.
    fn insert_lock_dep(lock: &str, package: &str, dep: &str) -> Result<String, String> {
        let mut lines: Vec<String> = lock.lines().map(|line| line.to_owned()).collect();
        let mut index = 0usize;
        let mut found: Option<(usize, usize)> = None;
        while index < lines.len() {
            if lines[index].trim() != "[[package]]" {
                index += 1;
                continue;
            }
            let mut name: Option<String> = None;
            let mut dep_at: Option<usize> = None;
            let mut dep_end: Option<usize> = None;
            let mut cursor = index + 1;
            while cursor < lines.len() && lines[cursor].trim() != "[[package]]" {
                let trimmed = lines[cursor].trim();
                if let Some(rest) = trimmed.strip_prefix("name = ") {
                    name = Some(rest.trim_matches('"').to_owned());
                }
                if trimmed == "dependencies = [" {
                    dep_at = Some(cursor);
                }
                if dep_at.is_some() && dep_end.is_none() && trimmed == "]" {
                    dep_end = Some(cursor);
                }
                cursor += 1;
            }
            if name.as_deref() == Some(package) {
                let (Some(start), Some(end)) = (dep_at, dep_end) else {
                    return Err("lock has no oracle package".to_owned());
                };
                found = Some((start, end));
                break;
            }
            index = cursor;
        }
        let Some((start, end)) = found else {
            return Err("lock has no oracle package".to_owned());
        };
        let mut deps = Vec::new();
        for line in &lines[start + 1..end] {
            let name = line.trim().trim_end_matches(',').trim().trim_matches('"');
            if !name.is_empty() {
                deps.push(name.to_owned());
            }
        }
        if !deps.iter().any(|item| item == dep) {
            deps.push(dep.to_owned());
        }
        deps.sort();
        let mut rebuilt = vec!["dependencies = [".to_owned()];
        for item in &deps {
            rebuilt.push(format!(" \"{item}\","));
        }
        let tail = lines.split_off(end);
        lines.truncate(start);
        lines.extend(rebuilt);
        lines.extend(tail);
        let mut out = lines.join("\n");
        if lock.ends_with('\n') {
            out.push('\n');
        }
        Ok(out)
    }

    /// The first graph is the all-switches resolve. A later graph is judged only when it
    /// adds an edge that graph does not have.
    fn closure_hits_for_graphs(graphs: &[Value]) -> Result<Vec<String>, String> {
        let Some(first) = graphs.first() else {
            return Ok(Vec::new());
        };
        let mut hits = oracle_closure_violations(first)?;
        let base = closure_edge_ids(first)?;
        for graph in graphs.iter().skip(1) {
            let edges = closure_edge_ids(graph)?;
            if edges.iter().any(|edge| !base.contains(edge)) {
                for hit in oracle_closure_violations(graph)? {
                    if !hits.contains(&hit) {
                        hits.push(hit);
                    }
                }
            }
        }
        hits.sort();
        hits.dedup();
        Ok(hits)
    }

    /// `--all-features`, then each declared switch on and with defaults off.
    fn oracle_isolation_hits(manifest: &Path) -> Result<Vec<String>, String> {
        let all = cargo_metadata_with(manifest, &["--all-features"])?;
        let mut graphs = vec![all.clone()];
        for name in declared_switches(&all)? {
            let qualified = format!("hoh-width-oracle/{name}");
            graphs.push(cargo_metadata_with(
                manifest,
                &["--no-default-features", "--features", qualified.as_str()],
            )?);
            graphs.push(cargo_metadata_with(
                manifest,
                &["--features", qualified.as_str()],
            )?);
        }
        closure_hits_for_graphs(&graphs)
    }

    /// E5 (a). The workspace resolve of this member stays inside the hand-written set.
    #[test]
    fn test_015_e5_oracle_resolved_closure_is_hand_allowlisted() {
        let hits = oracle_isolation_hits(&repo_root().join("Cargo.toml")).unwrap();
        assert!(hits.is_empty(), "{}", hits.join("\n"));
    }

    /// E5 (b). The oracle is built as the real workspace member. The unplanted copy is the
    /// control. The planted `hoh_client` path fails at that line.
    #[test]
    fn test_015_e5_member_compile_names_the_planted_line() {
        let scratch = fresh_scratch("e5b");
        stage_oracle_workspace(&scratch.0);
        let manifest = scratch.0.join("Cargo.toml");
        let target = scratch.0.join("target");
        let hits = oracle_isolation_hits(&manifest).unwrap();
        assert!(hits.is_empty(), "{}", hits.join("\n"));
        let control = cargo_at(
            &manifest,
            &target,
            &[
                "build",
                "--offline",
                "--locked",
                "--all-features",
                "-p",
                "hoh-width-oracle",
            ],
        );
        assert!(
            control.status.success(),
            "unplanted member did not build: {}",
            String::from_utf8_lossy(&control.stderr)
        );
        let lib = scratch.0.join("tools/width-oracle/src/lib.rs");
        let mut text = std::fs::read_to_string(&lib).unwrap();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let plant_line = text.lines().count() + 2;
        text.push_str(
            "pub fn planted_hoh_client_reference() {\n    let _ = hoh_client::width::fallback;\n}\n",
        );
        std::fs::write(&lib, text).unwrap();
        let planted = cargo_at(
            &manifest,
            &target,
            &[
                "build",
                "--offline",
                "--locked",
                "--all-features",
                "-p",
                "hoh-width-oracle",
            ],
        );
        let stderr = String::from_utf8_lossy(&planted.stderr);
        assert!(
            !planted.status.success(),
            "planted hoh_client reference compiled"
        );
        assert!(
            stderr.contains("E0432") || stderr.contains("E0433"),
            "{stderr}"
        );
        let cited = format!("lib.rs:{plant_line}:");
        assert!(stderr.contains(&cited), "expected {cited}\n{stderr}");
    }

    /// E5 (c). linked.diff adds `hoh-client` on the real graph. The same closure judge names it.
    #[test]
    fn test_015_e5_linked_diff_fails_the_closure_by_name() {
        let scratch = fresh_scratch("e5c");
        stage_oracle_workspace(&scratch.0);
        let cargo_toml = scratch.0.join("tools/width-oracle/Cargo.toml");
        let toml = std::fs::read_to_string(&cargo_toml).unwrap();
        let toml_needle = "[dependencies]\n";
        assert!(
            toml.contains(toml_needle),
            "oracle manifest has no dependencies table"
        );
        std::fs::write(
            &cargo_toml,
            toml.replacen(
                toml_needle,
                "[dependencies]\nhoh-client = { path = \"../../crates/hoh-client\" }\n",
                1,
            ),
        )
        .unwrap();
        let lock_path = scratch.0.join("Cargo.lock");
        let lock = std::fs::read_to_string(&lock_path).unwrap();
        let updated = insert_lock_dep(&lock, "hoh-width-oracle", "hoh-client").unwrap();
        std::fs::write(&lock_path, updated).unwrap();
        let lib = scratch.0.join("tools/width-oracle/src/lib.rs");
        let source = std::fs::read_to_string(&lib).unwrap();
        let old = "fn decode_tokens(tokens: &[i64], item: &[u32]) -> Option<String> {\n    let mut out = String::with_capacity(tokens.len());\n    for &tok in tokens {\n        let cp = if tok < 0 {\n            let idx = usize::try_from(-tok - 1).ok()?;\n            *item.get(idx)?\n        } else {\n            u32::try_from(tok).ok()?\n        };\n        out.push(char::from_u32(cp)?);\n    }\n    Some(out)\n}";
        assert!(
            source.contains(old),
            "decode_tokens is not the independent body"
        );
        let planted = source.replacen(
            old,
            "use hoh_client::width as product;\nfn decode_tokens(tokens: &[i64], item: &[u32]) -> Option<String> { product::classify::decode(tokens,item).ok() }",
            1,
        );
        std::fs::write(&lib, planted).unwrap();
        let metadata = cargo_metadata(&scratch.0.join("Cargo.toml")).unwrap();
        let hits = oracle_closure_violations(&metadata).unwrap();
        assert!(
            hits.iter()
                .any(|hit| hit == "rule=E5 file=hoh-width-oracle item=hoh-client"),
            "{}",
            hits.join("\n")
        );
    }

    fn pkg(id: &str, name: &str, source: Option<&str>) -> Value {
        let mut pkg = serde_json::json!({ "id": id, "name": name });
        if let Some(source) = source {
            pkg["source"] = Value::String(source.to_owned());
        }
        pkg
    }

    fn graph(deps: &[&str]) -> Value {
        let mut nodes = vec![serde_json::json!({
            "id": "oracle",
            "deps": deps.iter().map(|id| serde_json::json!({"pkg": id})).collect::<Vec<_>>(),
        })];
        for id in ["serde", "client"] {
            nodes.push(serde_json::json!({"id": id, "deps": []}));
        }
        serde_json::json!({
            "workspace_members": ["oracle", "client"],
            "packages": [
                pkg("oracle", "hoh-width-oracle", None),
                pkg("serde", "serde", Some("registry+https://github.com/rust-lang/crates.io-index")),
                pkg("client", "hoh-client", None),
            ],
            "resolve": {"nodes": nodes},
        })
    }

    /// A feature graph can carry an edge the all-features graph does not (T07S4B2-R-452).
    #[test]
    fn test_015_e5_feature_graph_edge_is_not_dropped() {
        let all = graph(&["serde"]);
        let with_client = graph(&["serde", "client"]);
        let hits = closure_hits_for_graphs(&[all, with_client]).unwrap();
        assert!(
            hits.iter()
                .any(|hit| hit == "rule=E5 file=hoh-width-oracle item=hoh-client"),
            "rule=E5 file=hoh-width-oracle item=hoh-client missing\n{}",
            hits.join("\n")
        );
    }

    /// Optional `hoh-client` is in the resolved closure once its feature is on (T07S4B2-R-452).
    #[test]
    fn test_015_e5_optional_feature_dependency_is_named() {
        let scratch = fresh_scratch("e5opt");
        stage_oracle_workspace(&scratch.0);
        let cargo_toml = scratch.0.join("tools/width-oracle/Cargo.toml");
        let toml = std::fs::read_to_string(&cargo_toml).unwrap();
        let needle = "[dependencies]\n";
        assert!(
            toml.contains(needle),
            "oracle manifest has no dependencies table"
        );
        std::fs::write(
            &cargo_toml,
            toml.replacen(
                needle,
                "[dependencies]\nhoh-client = { path = \"../../crates/hoh-client\", optional = true }\n",
                1,
            ),
        )
        .unwrap();
        let lib = scratch.0.join("tools/width-oracle/src/lib.rs");
        let mut source = std::fs::read_to_string(&lib).unwrap();
        source.push_str(
            "\n#[cfg(feature = \"hoh-client\")]\npub fn review_product_decode() -> String {\n    hoh_client::width::classify::decode(&[0x4e00], &[]).unwrap()\n}\n",
        );
        std::fs::write(&lib, source).unwrap();
        let lock_path = scratch.0.join("Cargo.lock");
        let lock = std::fs::read_to_string(&lock_path).unwrap();
        let updated = insert_lock_dep(&lock, "hoh-width-oracle", "hoh-client").unwrap();
        std::fs::write(&lock_path, updated).unwrap();
        let hits = oracle_isolation_hits(&scratch.0.join("Cargo.toml")).unwrap();
        assert!(
            hits.iter()
                .any(|hit| hit == "rule=E5 file=hoh-width-oracle item=hoh-client"),
            "rule=E5 file=hoh-width-oracle item=hoh-client missing\n{}",
            hits.join("\n")
        );
    }

    /// E5 (c) parses the lock. Dependency order is not a template (T07S4B2-R-452).
    #[test]
    fn test_015_e5_lock_order_does_not_hide_the_dependency() {
        let scratch = fresh_scratch("e5lock");
        stage_oracle_workspace(&scratch.0);
        let cargo_toml = scratch.0.join("tools/width-oracle/Cargo.toml");
        let toml = std::fs::read_to_string(&cargo_toml).unwrap();
        let needle = "[dependencies]\n";
        assert!(
            toml.contains(needle),
            "oracle manifest has no dependencies table"
        );
        std::fs::write(
            &cargo_toml,
            toml.replacen(
                needle,
                "[dependencies]\nhoh-client = { path = \"../../crates/hoh-client\" }\n",
                1,
            ),
        )
        .unwrap();
        let lock_path = scratch.0.join("Cargo.lock");
        let lock = std::fs::read_to_string(&lock_path).unwrap();
        let reordered = lock.replacen(
            "name = \"hoh-width-oracle\"\nversion = \"0.0.0\"\ndependencies = [\n \"serde\",\n \"serde_json\",\n]",
            "name = \"hoh-width-oracle\"\nversion = \"0.0.0\"\ndependencies = [\n \"serde_json\",\n \"serde\",\n]",
            1,
        );
        assert_ne!(reordered, lock, "oracle package block was not reordered");
        let updated =
            insert_lock_dep(&reordered, "hoh-width-oracle", "hoh-client").expect("lock parse");
        std::fs::write(&lock_path, updated).unwrap();
        let metadata = cargo_metadata(&scratch.0.join("Cargo.toml")).unwrap();
        let hits = oracle_closure_violations(&metadata).unwrap();
        assert!(
            hits.iter()
                .any(|hit| hit == "rule=E5 file=hoh-width-oracle item=hoh-client"),
            "{}",
            hits.join("\n")
        );
    }

    fn nested_measurement(depth: usize) -> Vec<u8> {
        let mut text = String::with_capacity(depth.saturating_mul(2).saturating_add(16));
        text.push_str("{\"ranges\":");
        text.extend(std::iter::repeat_n('[', depth));
        text.push('0');
        text.extend(std::iter::repeat_n(']', depth));
        text.push('}');
        text.into_bytes()
    }

    /// Nesting serde_json accepts is not reported as its recursion limit (T07S4B2-R-456).
    #[test]
    fn test_015_r456_shallow_nesting_is_not_a_depth_error() {
        let err = PathTable::from_measurements_json(&nested_measurement(20)).unwrap_err();
        match err {
            TableError::InvalidMeasurements(msg) => {
                assert!(
                    !msg.contains("recursion limit exceeded"),
                    "rule=R456 file=observed item=shallow {msg}"
                );
            }
            other => panic!("rule=R456 file=observed item=shallow {other:?}"),
        }
    }

    /// Past serde_json's own limit the loader names the depth error (T07S4B2-R-456).
    #[test]
    fn test_015_r456_over_limit_names_the_depth_error() {
        let err = PathTable::from_measurements_json(&nested_measurement(200)).unwrap_err();
        match err {
            TableError::InvalidMeasurements(msg) => {
                assert!(
                    msg.contains("recursion limit exceeded"),
                    "rule=R456 file=observed item=depth {msg}"
                );
            }
            other => panic!("rule=R456 file=observed item=depth {other:?}"),
        }
    }

    /// One container under serde_json's limit is not its recursion error (T07S4B2-R-456).
    #[test]
    fn test_015_r456_one_under_the_limit_is_not_a_depth_error() {
        match PathTable::from_measurements_json(&nested_measurement(126)) {
            Ok(_) => {}
            Err(TableError::InvalidMeasurements(msg)) => {
                assert!(
                    !msg.contains("recursion limit exceeded"),
                    "rule=R456 file=observed item=under {msg}"
                );
            }
            Err(other) => panic!("rule=R456 file=observed item=under {other:?}"),
        }
    }

    /// The container serde_json itself refuses is the named depth error (T07S4B2-R-456).
    #[test]
    fn test_015_r456_at_the_limit_names_the_depth_error() {
        let err = PathTable::from_measurements_json(&nested_measurement(127)).unwrap_err();
        match err {
            TableError::InvalidMeasurements(msg) => {
                assert!(
                    msg.contains("recursion limit exceeded"),
                    "rule=R456 file=observed item=boundary {msg}"
                );
            }
            other => panic!("rule=R456 file=observed item=boundary {other:?}"),
        }
    }

    /// The 131072-deep array that aborts on 3fec8b821 is the same named error (T07S4B2-R-456).
    #[test]
    fn test_015_r456_131072_deep_array_names_the_depth_error() {
        let err = PathTable::from_measurements_json(&nested_measurement(131_072)).unwrap_err();
        match err {
            TableError::InvalidMeasurements(msg) => {
                assert!(
                    msg.contains("recursion limit exceeded"),
                    "rule=R456 file=observed item=depth {msg}"
                );
            }
            other => panic!("rule=R456 file=observed item=depth {other:?}"),
        }
    }

    /// Both const values agree with the oracle's eligible count. The comparison cannot
    /// live in `hoh-width` (W5: that crate's closure must not name the oracle).
    #[test]
    fn decision_2_oracle_count_matches_both_constant_values() {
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
        let opt_a = embedded::build_intersection_adopting(false).unwrap();
        let opt_b = embedded::build_intersection_adopting(true).unwrap();
        let raw_tables: Vec<hoh_width_oracle::RawCommittedTable> = raw
            .into_iter()
            .map(hoh_width_oracle::RawCommittedTable::from_json_bytes)
            .collect();
        let oracle_count = hoh_width_oracle::last_column_eligible_count(&raw_tables);
        assert_eq!(opt_a.last_column_eligible_count(), oracle_count);
        assert_eq!(opt_b.last_column_eligible_count(), oracle_count);

        // Production is the adopting build: it draws as themselves exactly the sequences the classifier finds eligible
        // in the tables, 216 of them (the count includes the ranges), and no other sequence is drawn differently from
        // the build that adopts nothing.
        let prod = Intersection::embedded().unwrap();
        assert_eq!(prod, opt_b);
        assert_eq!(oracle_count, 216, "eligible in the committed tables");
        let items: std::collections::BTreeSet<&Vec<u32>> =
            raw_tables.iter().flat_map(|t| t.sequences.keys()).collect();
        let mut adopted = 0;
        for item in items {
            let cluster: String = item.iter().filter_map(|&c| char::from_u32(c)).collect();
            let want = match hoh_width_oracle::verdict(item, &raw_tables) {
                IndependentVerdict::Decision2Eligible(n) => {
                    adopted += 1;
                    (None, Some(n))
                }
                IndependentVerdict::Rule3Safe(n) => (Some(n), Some(n)),
                IndependentVerdict::Fallback => (None, None),
            };
            assert_eq!(
                (opt_a.cells(&cluster), prod.cells(&cluster)),
                want,
                "{cluster:?}"
            );
        }
        assert_eq!(
            adopted, 216,
            "sequences production draws only by the exception"
        );
    }

    /// The one platform whose tables the choice below reads, if the manifest measures exactly that one.
    fn measured_platform(manifest: &Value) -> Result<&'static str, String> {
        const READ: &str = "ubuntu-26.04-x86_64";
        let measured: Vec<&String> = manifest["measurements"]
            .as_object()
            .map(|m| m.keys().collect())
            .unwrap_or_default();
        if measured != [READ] {
            return Err(format!(
                "the manifest measures {measured:?}, the clusters are chosen from {READ} alone"
            ));
        }
        Ok(READ)
    }

    #[test]
    fn t07s4b2b_a_platform_the_choice_does_not_read_is_refused() {
        let measured = |platforms: &[&str]| {
            let entries = platforms.iter().map(|p| ((*p).to_owned(), Value::Null));
            serde_json::json!({"measurements": entries.collect::<serde_json::Map<_, _>>()})
        };
        assert!(measured_platform(&measured(&["ubuntu-26.04-x86_64"])).is_ok());
        for platforms in [
            &["ubuntu-24.04-x86_64", "ubuntu-26.04-x86_64"][..],
            &["ubuntu-24.04-x86_64"],
            &[],
        ] {
            let got = measured_platform(&measured(platforms));
            assert!(got.is_err(), "{platforms:?} accepted: {got:?}");
        }
    }

    /// The committed tables were measured before tmux's redraw as well (DC-T07S4B2-STEP2 Amendment 7): only the tmux paths
    /// hold a case that is unsafe for it, and the corpus has the fallback items the independent classifier counts from
    /// them. A range counts whole, by one code point of each stretch in which no table changes.
    #[test]
    fn t07s4_the_committed_tables_say_what_tmux_drew_before_its_redraw() {
        let root = repo_root().join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64");
        let tables: Vec<hoh_width_oracle::RawCommittedTable> =
            ["direct", "ssh", "tmux", "ssh-tmux"]
                .iter()
                .map(|path| std::fs::read(root.join(format!("{path}.json"))).unwrap())
                .map(|bytes| hoh_width_oracle::RawCommittedTable::from_json_bytes(&bytes))
                .collect();
        let drifts = |table: &hoh_width_oracle::RawCommittedTable| {
            let all = &table.observations;
            all.iter()
                .any(|o| o.unsafe_reasons.contains("live-outer-drift"))
        };
        assert_eq!(
            tables.iter().map(drifts).collect::<Vec<_>>(),
            [false, false, true, true]
        );

        let sequences: std::collections::BTreeSet<&Vec<u32>> =
            tables.iter().flat_map(|t| t.sequences.keys()).collect();
        let cuts: std::collections::BTreeSet<u32> = tables
            .iter()
            .flat_map(|t| &t.ranges)
            .flat_map(|(first, last, _)| [*first, last + 1])
            .collect();
        let cuts: Vec<u32> = cuts.into_iter().collect();
        let stretches = cuts
            .windows(2)
            .filter(|pair| {
                tables[0]
                    .ranges
                    .iter()
                    .any(|(first, last, _)| (*first..=*last).contains(&pair[0]))
            })
            .map(|pair| (vec![pair[0]], (pair[1] - pair[0]) as usize));
        let (mut items, mut fallback) = (0, 0);
        for (item, count) in sequences
            .into_iter()
            .map(|s| (s.clone(), 1))
            .chain(stretches)
        {
            items += count;
            if hoh_width_oracle::verdict(&item, &tables) == IndependentVerdict::Fallback {
                fallback += count;
            }
        }
        assert_eq!((items, fallback), (158_821, 5065));
    }

    /// The clusters the last-column cases of `tui_matrix` draw on the four paths (M4-T07 S4b-2 2b-1): the choice is
    /// committed with the tables' digests. The PTY test also classifies what it draws across all platforms. A hand edit fails here; a table that changed fails here and in `tui_matrix`. Taken in order
    /// (sequences, then the first code point of each range) and only if one grapheme between two ASCII characters. The
    /// product's table is the intersection over every measured platform, so the choice stands only while these four
    /// tables are all there are (`measured_platform`, T07B1-R-151).
    #[test]
    fn t07s4b2b_the_matrix_clusters_are_the_classifiers_choice() {
        let root = repo_root().join("tests/fixtures");
        let manifest = std::fs::read(root.join("terminal-width/manifest.json")).unwrap();
        let platform = measured_platform(&serde_json::from_slice(&manifest).unwrap()).unwrap();
        let (mut tables, mut digests) = (Vec::new(), serde_json::Map::new());
        for path in ["direct", "ssh", "tmux", "ssh-tmux"] {
            let name = format!("{path}.json");
            let at = root.join("terminal-width").join(platform).join(&name);
            let bytes = std::fs::read(at).unwrap();
            let digest: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            digests.insert(name, digest.into());
            tables.push(RawCommittedTable::from_json_bytes(&bytes));
        }
        let singles = tables[0].ranges.iter().map(|(first, _, _)| vec![*first]);
        let items: Vec<(String, IndependentVerdict)> = tables[0]
            .sequences
            .keys()
            .cloned()
            .chain(singles)
            .filter_map(|item| {
                let verdict = hoh_width_oracle::verdict(&item, &tables);
                let text: String = item
                    .iter()
                    .map(|c| char::from_u32(*c))
                    .collect::<Option<_>>()?;
                let framed = format!("x{text}0");
                let whole = framed.graphemes(true).eq(["x", text.as_str(), "0"]);
                whole.then_some((text, verdict))
            })
            .collect();
        let of = |want: IndependentVerdict| items.iter().filter(move |(_, v)| *v == want);
        let cluster = |found: Option<&(String, IndependentVerdict)>, span: u16| serde_json::json!({"text": found.unwrap().0, "span": span});
        let eligible = IndependentVerdict::Decision2Eligible(2);
        let want = serde_json::json!({
            "chosen_by": "crates/hoh-client/tests/width_oracle.rs, t07s4b2b_the_matrix_clusters_are_the_classifiers_choice",
            "platform": platform,
            "tables_sha256": digests,
            "clusters": {
                "eligible": cluster(of(eligible).next(), 2),
                "eligible_end": cluster(of(eligible).next_back(), 2),
                "safe2": cluster(of(IndependentVerdict::Rule3Safe(2)).next(), 2),
                "safe4": cluster(of(IndependentVerdict::Rule3Safe(4)).next(), 4),
            },
        });
        for name in ["eligible", "eligible_end"] {
            let text = want["clusters"][name]["text"].as_str().unwrap();
            assert!(text.contains('\u{fe0f}'), "{name} must be VS16");
        }
        let file = root.join(format!("tui-matrix/{platform}.clusters.json"));
        let committed: Value =
            serde_json::from_slice(&std::fs::read(file).unwrap_or_default()).unwrap_or_default();
        assert!(
            committed == want,
            "the committed clusters are not the classifier's choice; it chooses:\n{}",
            serde_json::to_string_pretty(&want).unwrap()
        );
    }

    /// `build_intersection_adopting` is the public test seam. W9 locks production edges
    /// so a non-test body outside `hoh-width` cannot call it. Named clusters still match
    /// the oracle when the last-column exception is adopted. Expected cells come from the oracle.
    #[test]
    fn exception_builder_matches_oracle_for_named_clusters() {
        use std::collections::BTreeMap;

        let opt_b = embedded::build_intersection_adopting(true).unwrap();
        let root = repo_root();
        let corpus: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.join("tests/fixtures/terminal-width/corpus.json")).unwrap(),
        )
        .unwrap();
        let fixtures = root.join("tests/fixtures/terminal-width");
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        let mut raw_tables = Vec::new();
        for platform in manifest["measurements"].as_object().unwrap().keys() {
            for path in ["direct", "ssh", "tmux", "ssh-tmux"] {
                let bytes =
                    std::fs::read(fixtures.join(platform).join(format!("{path}.json"))).unwrap();
                raw_tables.push(RawCommittedTable::from_json_bytes(&bytes));
            }
        }
        let mut clusters: BTreeMap<Vec<u32>, String> = BTreeMap::new();
        for group in corpus["named_clusters"].as_array().unwrap() {
            for entry in group["clusters"].as_array().unwrap() {
                let item: Vec<u32> = entry["code_points"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|hex| u32::from_str_radix(hex.as_str().unwrap(), 16).unwrap())
                    .collect();
                let text: String = item.iter().copied().filter_map(char::from_u32).collect();
                clusters.insert(item, text);
            }
        }
        assert_eq!(clusters.len(), 65);
        for tone in 0x1F3FBu32..=0x1F3FFu32 {
            clusters.insert(vec![tone], char::from_u32(tone).unwrap().to_string());
            let thumb = vec![0x1F44D, tone];
            let text: String = thumb.iter().copied().filter_map(char::from_u32).collect();
            clusters.insert(thumb, text);
        }
        for seq in raw_tables[0].sequences.keys() {
            if seq.iter().any(|cp| (0x1F3FB..=0x1F3FF).contains(cp)) {
                let text: String = seq.iter().copied().filter_map(char::from_u32).collect();
                clusters.insert(seq.clone(), text);
            }
        }

        let hand_fallback = |cluster: &str| -> String {
            let parts: Vec<String> = cluster
                .chars()
                .map(|c| format!("U+{:04X}", u32::from(c)))
                .collect();
            format!("<{}>", parts.join(" "))
        };

        let mut failures = Vec::new();
        for (item, cluster) in &clusters {
            let verdict = hoh_width_oracle::verdict(item, &raw_tables);
            let want_cells = match verdict {
                IndependentVerdict::Rule3Safe(n) | IndependentVerdict::Decision2Eligible(n) => {
                    Some(n)
                }
                IndependentVerdict::Fallback => None,
            };
            let want_eligible = match verdict {
                IndependentVerdict::Decision2Eligible(n) => Some(n),
                _ => None,
            };
            if opt_b.cells(cluster) != want_cells {
                failures.push(format!(
                    "cells {cluster:?} got {:?} want {want_cells:?}",
                    opt_b.cells(cluster)
                ));
            }
            let want_drawn = match want_cells {
                Some(span) => Drawn::Itself {
                    cluster: cluster.as_str(),
                    span,
                },
                None => Drawn::Fallback(hand_fallback(cluster)),
            };
            if opt_b.draw(cluster) != want_drawn {
                failures.push(format!("draw {cluster:?} got {:?}", opt_b.draw(cluster)));
            }
            if opt_b.last_column_eligible_cells(cluster) != want_eligible {
                failures.push(format!(
                    "eligible {cluster:?} got {:?} want {want_eligible:?}",
                    opt_b.last_column_eligible_cells(cluster)
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "exception builder mismatches:\n{}",
            failures.join("\n")
        );
    }
}

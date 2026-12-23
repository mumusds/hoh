#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::prelude::rust_2024::panic;
    use std::prelude::rust_2024::*;

    use crate::classify::classify;
    use crate::classify::{CANONICAL_CASES, Observation, RULER};
    use crate::observed::*;
    use crate::*;
    use crate::{CaseResult, CaseResults, Measure, TerminalPath, expand};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    /// Hand constant. A measured cell count `n` is `Safe(n)` on every case.
    /// This does not call `CaseResults::all_safe`.
    fn expected_safe(span: u16) -> CaseResults {
        CaseResults {
            start: CaseResult::Safe(span),
            non_zero: CaseResult::Safe(span),
            concatenation: CaseResult::Safe(span),
            last_column: CaseResult::Safe(span),
        }
    }

    fn fixture() -> Value {
        let mut value = json!({"schema_version":"1.0","platform":"synthetic","path":"direct",
            "observations":[{"cells":1,"unsafe_reasons":[]},{"cells":null,"unsafe_reasons":["zero-span"]}],
            "ranges":[{"first":32,"last":126,"observation":0}],
            "sequences":[{"item":[101,769],"observation":1}],
            "raw_file":"raw/direct.jsonl.gz", "repetitions":2,
            "raw_key":"hex code points"});
        let stage = json!({"outer":{"cursor":[1,1],"cells":[]},"pane":null,"dsr":null});
        let cases: Vec<_> = [(0, 1), (5, 1), (5, 2), (127, 1)]
            .into_iter()
            .map(|(col, copies)| {
                json!({"start":[1,col],"copies":copies,"before_ruler":stage,"after_ruler":stage})
            })
            .collect();
        for observation in value["observations"].as_array_mut().unwrap() {
            observation["cases"] = json!(cases);
        }
        value
    }

    #[test]
    fn canonical_measurements_load_as_checked_ranges_and_explicit_unsafe_sequences() {
        let table =
            PathTable::from_measurements_json(&serde_json::to_vec(&fixture()).unwrap()).unwrap();
        assert_eq!(table.path, TerminalPath::Direct);
        assert_eq!(expand(&table.ranges).unwrap().len(), 95);
        assert_eq!(table.sequences.get("e\u{301}"), Some(&Measure::Unsafe));
    }

    #[test]
    fn malformed_measurement_tables_are_rejected() {
        for fault in [
            "reference",
            "duplicate",
            "range",
            "path",
            "zero",
            "unsafe-number",
            "missing-reason",
            "scalar-sequence",
        ] {
            let mut value = fixture();
            match fault {
                "reference" => value["ranges"][0]["observation"] = json!(99),
                "duplicate" => {
                    let seq = value["sequences"][0].clone();
                    value["sequences"].as_array_mut().unwrap().push(seq);
                }
                "range" => value["ranges"][0]["last"] = json!(31),
                "path" => value["path"] = json!("invented"),
                "zero" => value["observations"][0]["cells"] = json!(0),
                "unsafe-number" => value["observations"][0]["unsafe_reasons"] = json!(["drift"]),
                "missing-reason" => value["observations"][1]["unsafe_reasons"] = json!([]),
                "scalar-sequence" => value["sequences"][0]["item"] = json!([101]),
                _ => unreachable!(),
            }
            assert!(
                PathTable::from_measurements_json(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{fault}"
            );
        }
    }

    fn reject_mutation(fault: &str) {
        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"
        ))
        .unwrap();
        match fault {
            "repetitions" => value["repetitions"] = json!(1),
            "raw-file" => {
                value.as_object_mut().unwrap().remove("raw_file");
            }
            "raw-key" => {
                value.as_object_mut().unwrap().remove("raw_key");
            }
            "empty-raw-file" => value["raw_file"] = json!(""),
            "empty-raw-key" => value["raw_key"] = json!(" "),
            "cases" => value["observations"][0]["cases"] = json!([]),
            "missing-cases" => {
                value["observations"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("cases");
            }
            "truncated-cases" => {
                value["observations"][0]["cases"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }
            // M4T07S4A-400: the four case shapes are checked by value, not only by count.
            "case-start" => value["observations"][0]["cases"][3]["start"] = json!([1, 126]),
            "case-copies" => value["observations"][0]["cases"][2]["copies"] = json!(1),
            "empty" => {
                value["ranges"] = json!([]);
                value["sequences"] = json!([]);
            }
            "unreferenced" => {
                let extra = value["observations"][0].clone();
                value["observations"].as_array_mut().unwrap().push(extra);
            }
            _ => unreachable!(),
        }
        assert!(
            PathTable::from_measurements_json(&serde_json::to_vec(&value).unwrap()).is_err(),
            "accepted malformed committed table: {fault}"
        );
    }

    // Amendment 10 C1: a macro metavariable is not an accepted form, so these are ordinary tests.
    #[test]
    fn reject_repetitions_below_two() {
        reject_mutation("repetitions");
    }
    #[test]
    fn reject_missing_raw_file() {
        reject_mutation("raw-file");
    }
    #[test]
    fn reject_missing_raw_key() {
        reject_mutation("raw-key");
    }
    #[test]
    fn reject_empty_raw_file() {
        reject_mutation("empty-raw-file");
    }
    #[test]
    fn reject_empty_raw_key() {
        reject_mutation("empty-raw-key");
    }
    #[test]
    fn reject_empty_cases() {
        reject_mutation("cases");
    }
    #[test]
    fn reject_missing_cases() {
        reject_mutation("missing-cases");
    }
    #[test]
    fn reject_truncated_cases() {
        reject_mutation("truncated-cases");
    }
    #[test]
    fn reject_empty_table() {
        reject_mutation("empty");
    }
    #[test]
    fn reject_unreferenced_observations() {
        reject_mutation("unreferenced");
    }
    #[test]
    fn reject_changed_last_case_start() {
        reject_mutation("case-start");
    }
    #[test]
    fn reject_changed_concatenation_copies() {
        reject_mutation("case-copies");
    }

    #[test]
    fn per_case_results_are_derived_from_committed_snapshots_for_all_four_cases() {
        let tmux_bytes = include_bytes!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json"
        );
        let direct_bytes = include_bytes!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"
        );
        let tmux = PathTable::from_measurements_json(tmux_bytes).unwrap();
        let direct = PathTable::from_measurements_json(direct_bytes).unwrap();

        // Safe items keep all four cases Safe(span).
        assert_eq!(tmux.case_results("a"), Some(expected_safe(1)));
        assert_eq!(tmux.case_results("中"), Some(expected_safe(2)));
        assert_eq!(tmux.case_results("🙂"), Some(expected_safe(2)));
        assert_eq!(direct.case_results("✈\u{fe0f}"), Some(expected_safe(2)));

        // Last-column-only unsafe on tmux: start/non-zero/concatenation Safe(2), last_column Unsafe.
        let plane = tmux.case_results("✈\u{fe0f}").unwrap();
        assert_eq!(plane.start, CaseResult::Safe(2));
        assert_eq!(plane.non_zero, CaseResult::Safe(2));
        assert_eq!(plane.concatenation, CaseResult::Safe(2));
        match &plane.last_column {
            CaseResult::Unsafe(reasons) => {
                assert!(reasons.iter().any(|r| r == "last-column-span-drift"));
            }
            other => panic!("expected last_column Unsafe for plane on tmux, got {other:?}"),
        }

        // Concatenation-only unsafe on tmux: start/non-zero/last_column Safe(4), concatenation Unsafe.
        let thumb = tmux.case_results("👍🏻").unwrap();
        assert_eq!(thumb.start, CaseResult::Safe(4));
        assert_eq!(thumb.non_zero, CaseResult::Safe(4));
        assert_eq!(thumb.last_column, CaseResult::Safe(4));
        match &thumb.concatenation {
            CaseResult::Unsafe(reasons) => {
                assert!(reasons.iter().any(|r| r == "neighbour-dependent-span"));
            }
            other => panic!("expected concatenation Unsafe for thumb on tmux, got {other:?}"),
        }

        // Regional indicator pair on tmux: start/non-zero Safe(2), concatenation & last_column Unsafe.
        let flag = tmux.case_results("🇺🇸").unwrap();
        assert_eq!(flag.start, CaseResult::Safe(2));
        assert_eq!(flag.non_zero, CaseResult::Safe(2));
        assert!(matches!(flag.concatenation, CaseResult::Unsafe(_)));
        assert!(matches!(flag.last_column, CaseResult::Unsafe(_)));

        // ZWJ on tmux: all four cases Unsafe.
        let tech = tmux.case_results("👩\u{200d}💻").unwrap();
        assert!(matches!(tech.start, CaseResult::Unsafe(_)));
        assert!(matches!(tech.non_zero, CaseResult::Unsafe(_)));
        assert!(matches!(tech.concatenation, CaseResult::Unsafe(_)));
        assert!(matches!(tech.last_column, CaseResult::Unsafe(_)));
    }

    #[test]
    fn union_mismatch_or_bad_snapshot_gives_no_per_case_result_and_plain_unsafe() {
        let tmux_raw: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json"
        ))
        .unwrap();

        // Find the observation index of ✈️ (U+2708 U+FE0F) in tmux.json.
        let plane_obs = tmux_raw["sequences"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["item"] == json!([0x2708, 0xFE0F]))
            .unwrap()["observation"]
            .as_u64()
            .unwrap() as usize;

        // Fault 1: merged unsafe_reasons differs from the union of per-case reasons.
        let mut mismatch_unsafe = tmux_raw.clone();
        mismatch_unsafe["observations"][plane_obs]["unsafe_reasons"]
            .as_array_mut()
            .unwrap()
            .push(json!("extra-unobserved-reason"));
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&mismatch_unsafe).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        // Fault 1b: replace one stored reason. The set changes and the length does not
        // (T14, R-256). A comparison that only checks the count stays Safe-shaped.
        let mut replaced = tmux_raw.clone();
        replaced["observations"][plane_obs]["unsafe_reasons"][0] =
            json!("neighbour-dependent-span");
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&replaced).unwrap()).unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        // Fault 2: snapshot contains an invalid item token (-99) so classify cannot decode it.
        let mut bad_snapshot = tmux_raw.clone();
        bad_snapshot["observations"][plane_obs]["cases"][0]["before_ruler"]["outer"]["cells"][0]
            [2] = json!([-99]);
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&bad_snapshot).unwrap()).unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        // Fault 3: table claims Safe (cells=1, unsafe_reasons=[]), but snapshot fails classify.
        let a_obs = tmux_raw["ranges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["first"].as_u64().unwrap() <= 65 && 65 <= r["last"].as_u64().unwrap())
            .unwrap()["observation"]
            .as_u64()
            .unwrap() as usize;
        let mut mismatch_safe = tmux_raw;
        mismatch_safe["observations"][a_obs]["cases"][0]["before_ruler"]["outer"]["cells"] =
            json!([]);
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&mismatch_safe).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("A"), None);
        let a_measure = expand(&loaded.ranges)
            .unwrap()
            .into_iter()
            .find(|(c, _)| *c == 'A')
            .unwrap()
            .1;
        assert_eq!(a_measure, Measure::Unsafe);
    }

    #[test]
    fn finalize_case_results_compares_kept_union_reasons_directly_to_table_reasons() {
        let kept = CaseResults {
            start: CaseResult::Safe(2),
            non_zero: CaseResult::Safe(2),
            concatenation: CaseResult::Safe(2),
            last_column: CaseResult::Unsafe(vec!["last-column-span-drift".to_owned()]),
        };
        let matching: BTreeSet<String> = ["last-column-span-drift".to_owned()].into();
        let mismatched: BTreeSet<String> = [
            "last-column-span-drift".to_owned(),
            "neighbour-dependent-span".to_owned(),
        ]
        .into();
        assert_eq!(
            finalize_case_results(kept.clone(), None, None, &matching),
            Measure::UnsafeCases(Arc::new(kept.clone()))
        );
        assert_eq!(
            finalize_case_results(kept.clone(), None, None, &mismatched),
            Measure::Unsafe
        );
        // Same number of reasons, different content (T14, R-256). A count-only compare
        // would keep UnsafeCases here.
        let different: BTreeSet<String> = ["neighbour-dependent-span".to_owned()].into();
        assert_eq!(
            finalize_case_results(kept, None, None, &different),
            Measure::Unsafe
        );
    }

    #[test]
    fn missing_per_path_layer_snapshot_gives_no_per_case_result_and_plain_unsafe() {
        use crate::{Intersection, embedded};

        let tmux_raw: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json"
        ))
        .unwrap();
        let ssh_tmux_raw: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh-tmux.json"
        ))
        .unwrap();
        let ssh_raw: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh.json"
        ))
        .unwrap();
        let direct_bytes = include_bytes!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"
        );

        let find_seq_obs = |raw: &Value, item: &[u32]| -> usize {
            raw["sequences"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["item"] == json!(item))
                .unwrap()["observation"]
                .as_u64()
                .unwrap() as usize
        };
        let find_cp_obs = |raw: &Value, cp: u64| -> usize {
            raw["ranges"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["first"].as_u64().unwrap() <= cp && cp <= r["last"].as_u64().unwrap())
                .unwrap()["observation"]
                .as_u64()
                .unwrap() as usize
        };

        // 1. tmux: dropping pane and DSR in cases 0..3 for U+2708 U+FE0F (T07S4B1-101 repro)
        // must yield no per-case result, plain Measure::Unsafe, and no decision-2 eligibility.
        let plane_tmux_obs = find_seq_obs(&tmux_raw, &[0x2708, 0xFE0F]);
        let mut tmux_drop_both = tmux_raw.clone();
        for k in 0..3 {
            for stage in ["before_ruler", "after_ruler"] {
                tmux_drop_both["observations"][plane_tmux_obs]["cases"][k][stage]["pane"] =
                    Value::Null;
                tmux_drop_both["observations"][plane_tmux_obs]["cases"][k][stage]["dsr"] =
                    Value::Null;
            }
        }
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&tmux_drop_both).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));
        let mut tables = embedded::load_embedded_tables().unwrap();
        let tmux_idx = tables
            .iter()
            .position(|t| t.path == TerminalPath::Tmux)
            .unwrap();
        tables[tmux_idx] = loaded;
        let ix = Intersection::of(embedded::EMBEDDED_PLATFORMS, &tables).unwrap();
        assert_eq!(ix.last_column_eligible_cells("✈\u{fe0f}"), None);

        // 2. tmux: dropping ONLY pane in one stage, or ONLY dsr in one stage, gives plain Unsafe.
        let mut tmux_drop_pane = tmux_raw.clone();
        tmux_drop_pane["observations"][plane_tmux_obs]["cases"][0]["after_ruler"]["pane"] =
            Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&tmux_drop_pane).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        let mut tmux_drop_dsr = tmux_raw.clone();
        tmux_drop_dsr["observations"][plane_tmux_obs]["cases"][3]["before_ruler"]["dsr"] =
            Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&tmux_drop_dsr).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        // 3. tmux: dropping pane on a Safe observation ('A') also gives plain Unsafe (not Cells(1)).
        let a_tmux_obs = find_cp_obs(&tmux_raw, 65);
        let mut tmux_safe_drop_pane = tmux_raw;
        tmux_safe_drop_pane["observations"][a_tmux_obs]["cases"][0]["before_ruler"]["pane"] =
            Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&tmux_safe_drop_pane).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("A"), None);
        let a_measure = expand(&loaded.ranges)
            .unwrap()
            .into_iter()
            .find(|(c, _)| *c == 'A')
            .unwrap()
            .1;
        assert_eq!(a_measure, Measure::Unsafe);

        // 4. ssh-tmux: requires both pane and DSR in every case/stage.
        let plane_ssh_tmux_obs = find_seq_obs(&ssh_tmux_raw, &[0x2708, 0xFE0F]);
        let mut ssh_tmux_drop_pane = ssh_tmux_raw.clone();
        ssh_tmux_drop_pane["observations"][plane_ssh_tmux_obs]["cases"][1]["before_ruler"]["pane"] =
            Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&ssh_tmux_drop_pane).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        let mut ssh_tmux_drop_dsr = ssh_tmux_raw;
        ssh_tmux_drop_dsr["observations"][plane_ssh_tmux_obs]["cases"][2]["after_ruler"]["dsr"] =
            Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&ssh_tmux_drop_dsr).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        // 5. ssh: requires DSR in every case/stage (no pane required).
        let a_ssh_obs = find_cp_obs(&ssh_raw, 65);
        let mut ssh_drop_dsr = ssh_raw.clone();
        ssh_drop_dsr["observations"][a_ssh_obs]["cases"][0]["before_ruler"]["dsr"] = Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&ssh_drop_dsr).unwrap()).unwrap();
        assert_eq!(loaded.case_results("A"), None);
        let a_measure = expand(&loaded.ranges)
            .unwrap()
            .into_iter()
            .find(|(c, _)| *c == 'A')
            .unwrap()
            .1;
        assert_eq!(a_measure, Measure::Unsafe);

        let plane_ssh_obs = find_seq_obs(&ssh_raw, &[0x2708, 0xFE0F]);
        let mut ssh_plane_drop_dsr = ssh_raw;
        ssh_plane_drop_dsr["observations"][plane_ssh_obs]["cases"][2]["after_ruler"]["dsr"] =
            Value::Null;
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&ssh_plane_drop_dsr).unwrap())
                .unwrap();
        assert_eq!(loaded.case_results("✈\u{fe0f}"), None);
        assert_eq!(loaded.sequences.get("✈\u{fe0f}"), Some(&Measure::Unsafe));

        // 6. direct: requires neither pane nor DSR and keeps full per-case results.
        let direct = PathTable::from_measurements_json(direct_bytes).unwrap();
        assert_eq!(direct.case_results("A"), Some(expected_safe(1)));
        assert_eq!(direct.case_results("✈\u{fe0f}"), Some(expected_safe(2)));
    }

    #[test]
    fn reject_unknown_fields_in_measurement_table() {
        for fault in ["top-level", "range", "sequence"] {
            let mut value = fixture();
            match fault {
                "top-level" => {
                    value
                        .as_object_mut()
                        .unwrap()
                        .insert("unexpected".to_owned(), json!(1));
                }
                "range" => {
                    value["ranges"][0]
                        .as_object_mut()
                        .unwrap()
                        .insert("unexpected".to_owned(), json!(1));
                }
                "sequence" => {
                    value["sequences"][0]
                        .as_object_mut()
                        .unwrap()
                        .insert("unexpected".to_owned(), json!(1));
                }
                _ => unreachable!(),
            }
            assert!(
                PathTable::from_measurements_json(&serde_json::to_vec(&value).unwrap()).is_err(),
                "accepted unknown field in {fault}"
            );
        }
    }

    #[test]
    fn duplicate_json_keys_are_rejected_before_the_map_at_every_level() {
        let text = String::from_utf8(serde_json::to_vec(&fixture()).unwrap()).unwrap();
        let plants = [
            (
                "top",
                "\"repetitions\":2",
                "\"repetitions\":2,\"repetitions\":2",
            ),
            ("observation", "\"cells\":1", "\"cells\":1,\"cells\":1"),
            ("scenario", "\"copies\":1", "\"copies\":1,\"copies\":1"),
            (
                "snapshot",
                "\"cursor\":[1,1]",
                "\"cursor\":[1,1],\"cursor\":[1,1]",
            ),
        ];
        for (level, needle, replacement) in plants {
            let planted = text.replacen(needle, replacement, 1);
            assert_ne!(planted, text, "{level} needle missing");
            match PathTable::from_measurements_json(planted.as_bytes()) {
                Err(TableError::InvalidMeasurements(msg)) if msg.contains("duplicate field") => {}
                other => panic!("{level}: {other:?}"),
            }
        }
    }

    #[test]
    fn reclassifying_all_committed_snapshots_matches_all_four_tables_byte_for_byte() {
        #[derive(serde::Serialize)]
        struct CanonicalTable<'a> {
            schema_version: &'a str,
            platform: &'a str,
            path: &'a str,
            raw_file: &'a str,
            raw_key: &'a str,
            repetitions: u16,
            observations: Vec<Value>,
            ranges: &'a [CanonicalRange],
            sequences: &'a [CanonicalSequence],
        }
        #[derive(serde::Serialize, serde::Deserialize)]
        struct CanonicalRange {
            first: u32,
            last: u32,
            observation: usize,
        }
        #[derive(serde::Serialize, serde::Deserialize)]
        struct CanonicalSequence {
            item: Vec<u32>,
            observation: usize,
        }
        #[derive(serde::Deserialize)]
        struct CanonicalInput {
            schema_version: String,
            platform: String,
            path: String,
            raw_file: String,
            raw_key: String,
            repetitions: u16,
            observations: Vec<Observation>,
            ranges: Vec<CanonicalRange>,
            sequences: Vec<CanonicalSequence>,
        }

        let committed: [(&str, &[u8]); 4] = [
            (
                "direct",
                include_bytes!(
                    "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"
                ),
            ),
            (
                "ssh",
                include_bytes!(
                    "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh.json"
                ),
            ),
            (
                "tmux",
                include_bytes!(
                    "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json"
                ),
            ),
            (
                "ssh-tmux",
                include_bytes!(
                    "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh-tmux.json"
                ),
            ),
        ];

        for (name, bytes) in committed {
            let input: CanonicalInput = serde_json::from_slice(bytes).unwrap();
            let loaded = PathTable::from_measurements_json(bytes).unwrap();

            // Re-run classify() over every deduplicated observation using an actual item that references it,
            // plus verify every single sequence and range endpoint individually.
            let mut rep_item: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
            for r in &input.ranges {
                rep_item
                    .entry(r.observation)
                    .or_insert_with(|| vec![r.first]);
                for cp in [r.first, r.last] {
                    let obs = &input.observations[r.observation];
                    let actual = classify(obs.cases.clone(), &[cp]).unwrap();
                    assert_eq!(
                        actual, *obs,
                        "{name}: single code point U+{cp:04X} reclassified differently"
                    );
                    let s = char::from_u32(cp).unwrap().to_string();
                    assert!(
                        loaded.case_results(&s).is_some(),
                        "{name}: loaded table lost per-case results for U+{cp:04X}"
                    );
                }
            }
            for seq in &input.sequences {
                rep_item
                    .entry(seq.observation)
                    .or_insert_with(|| seq.item.clone());
                let obs = &input.observations[seq.observation];
                let actual = classify(obs.cases.clone(), &seq.item).unwrap();
                assert_eq!(
                    actual, *obs,
                    "{name}: sequence {:04X?} reclassified differently",
                    seq.item
                );
                let text: String = seq
                    .item
                    .iter()
                    .map(|&cp| char::from_u32(cp).unwrap())
                    .collect();
                assert!(
                    loaded.case_results(&text).is_some(),
                    "{name}: loaded table lost per-case results for sequence {:04X?}",
                    seq.item
                );
            }
            // Replace every observation with its fresh classify() output and confirm byte-identical JSON.
            let mut fresh_obs = Vec::with_capacity(input.observations.len());
            for (idx, obs) in input.observations.iter().enumerate() {
                let item = rep_item.get(&idx).unwrap();
                let fresh = classify(obs.cases.clone(), item).unwrap();
                assert_eq!(&fresh, obs, "{name}: observation {idx} drifted");
                fresh_obs.push(serde_json::to_value(&fresh).unwrap());
            }
            let rebuilt = CanonicalTable {
                schema_version: &input.schema_version,
                platform: &input.platform,
                path: &input.path,
                raw_file: &input.raw_file,
                raw_key: &input.raw_key,
                repetitions: input.repetitions,
                observations: fresh_obs,
                ranges: &input.ranges,
                sequences: &input.sequences,
            };
            let mut reencoded = serde_json::to_vec(&rebuilt).unwrap();
            reencoded.push(b'\n');
            assert_eq!(
                reencoded.len(),
                bytes.len(),
                "{name}: reclassified table length differs"
            );
            assert!(
                reencoded == bytes,
                "{name}: reclassified table is not byte-identical to committed table"
            );
        }
    }

    /// Build four valid span-1 measurement cases for a synthetic table, allowing callers to
    /// customize the item cell token, left-neighbour token, and optional tmux pane/DSR layer.
    fn synthetic_span1_cases(
        item_token: i64,
        left_token: i64,
        pane_item_token: Option<i64>,
    ) -> Value {
        let ruler_tokens: Vec<i64> = RULER.chars().map(|c| i64::from(u32::from(c))).collect();
        let make_pane = |cells: &[Value], cursor: [u16; 2]| -> Value {
            let Some(ptok) = pane_item_token else {
                return Value::Null;
            };
            let mut rows: Vec<Vec<i64>> = vec![Vec::new(); 8];
            let mut grid = vec![vec![i64::from(b' '); 128]; 8];
            for cell in cells {
                let row = cell[0].as_u64().unwrap() as usize;
                let col = cell[1].as_u64().unwrap() as usize;
                let toks = cell[2].as_array().unwrap();
                let mut tok = toks[0].as_i64().unwrap();
                if tok == item_token
                    && (row == 1 && (col == 0 || col == 5 || col == 6 || col == 127))
                {
                    tok = ptok;
                }
                grid[row][col] = tok;
            }
            for (r, row_cells) in grid.into_iter().enumerate() {
                let end = row_cells
                    .iter()
                    .rposition(|&t| t != i64::from(b' '))
                    .map_or(0, |idx| idx + 1);
                rows[r] = row_cells[..end].to_vec();
            }
            json!({"origin": [0, 0], "cursor": cursor, "rows": rows})
        };
        let make_stage = |cursor: [u16; 2], cells: Vec<Value>| -> Value {
            let pane = make_pane(&cells, cursor);
            let dsr = if pane_item_token.is_some() {
                json!(cursor)
            } else {
                Value::Null
            };
            json!({
                "outer": { "cursor": cursor, "cells": cells },
                "pane": pane,
                "dsr": dsr,
            })
        };
        struct CaseSpec {
            start: [u16; 2],
            copies: u16,
            before_cur: [u16; 2],
            after_cur: [u16; 2],
            before_cells: Vec<Value>,
            ruler_at: (u16, u16),
        }
        let mut cases = Vec::with_capacity(4);
        let specs = [
            CaseSpec {
                start: [1, 0],
                copies: 1,
                before_cur: [1, 1],
                after_cur: [1, 11],
                before_cells: vec![json!([1, 0, [item_token], false, false])],
                ruler_at: (1, 1),
            },
            CaseSpec {
                start: [1, 5],
                copies: 1,
                before_cur: [1, 6],
                after_cur: [1, 16],
                before_cells: vec![
                    json!([1, 4, [left_token], false, false]),
                    json!([1, 5, [item_token], false, false]),
                ],
                ruler_at: (1, 6),
            },
            CaseSpec {
                start: [1, 5],
                copies: 2,
                before_cur: [1, 7],
                after_cur: [1, 17],
                before_cells: vec![
                    json!([1, 4, [left_token], false, false]),
                    json!([1, 5, [item_token], false, false]),
                    json!([1, 6, [item_token], false, false]),
                ],
                ruler_at: (1, 7),
            },
            CaseSpec {
                start: [1, 127],
                copies: 1,
                before_cur: [1, 128],
                after_cur: [2, 10],
                before_cells: vec![
                    json!([1, 126, [left_token], false, false]),
                    json!([1, 127, [item_token], false, false]),
                ],
                ruler_at: (2, 0),
            },
        ];
        for CaseSpec {
            start,
            copies,
            before_cur,
            after_cur,
            before_cells,
            ruler_at: (r_row, r_col),
        } in specs
        {
            let mut after_cells = before_cells.clone();
            for (off, &rtok) in ruler_tokens.iter().enumerate() {
                after_cells.push(json!([r_row, r_col + off as u16, [rtok], false, false]));
            }
            cases.push(json!({
                "start": start,
                "copies": copies,
                "before_ruler": make_stage(before_cur, before_cells),
                "after_ruler": make_stage(after_cur, after_cells),
            }));
        }
        Value::Array(cases)
    }

    #[test]
    fn safe_observation_whose_declared_cells_disagree_with_classified_span_falls_back_to_unsafe() {
        // LEAD-LOW-19 105: kills mutant E (`classified_cells != table_cells` removed in
        // `finalize_case_results`). The observation claims Safe(2) with empty `unsafe_reasons`,
        // while its four valid case snapshots actually measure Safe(1) with empty reasons.
        let cases = synthetic_span1_cases(-1, i64::from(b'L'), None);
        let mismatched = json!({
            "schema_version": "1.0",
            "platform": "synthetic-mutant-e",
            "path": "direct",
            "repetitions": 2,
            "raw_file": "raw/direct.jsonl.gz",
            "raw_key": "hex code points",
            "observations": [{
                "cells": 2,
                "unsafe_reasons": [],
                "cases": cases,
            }],
            "ranges": [{"first": 0x41, "last": 0x41, "observation": 0}],
            "sequences": [],
        });
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&mismatched).unwrap()).unwrap();
        assert_eq!(
            loaded.case_results("A"),
            None,
            "declared cells=2 vs classified span=1 must keep no per-case result"
        );
        assert_eq!(
            expand(&loaded.ranges).unwrap(),
            vec![('A', Measure::Unsafe)],
            "declared cells=2 vs classified span=1 must downgrade to Measure::Unsafe"
        );

        // Positive control: the exact same snapshots with declared cells=1 load as Cells(1).
        let mut matching = mismatched;
        matching["observations"][0]["cells"] = json!(1);
        let loaded_ok =
            PathTable::from_measurements_json(&serde_json::to_vec(&matching).unwrap()).unwrap();
        let got = loaded_ok.case_results("A").expect("A");
        assert_eq!(got.start, CaseResult::Safe(1));
        assert_eq!(got.non_zero, CaseResult::Safe(1));
        assert_eq!(got.concatenation, CaseResult::Safe(1));
        assert_eq!(got.last_column, CaseResult::Safe(1));
        assert_eq!(
            expand(&loaded_ok.ranges).unwrap(),
            vec![('A', Measure::Cells(1))]
        );
    }

    #[test]
    fn range_with_literal_outer_scalar_token_splits_at_sensitive_scalar() {
        // LEAD-LOW-19 105: kills mutant F (dropping positive scalar tokens from `outer.cells`
        // when building `PreparedObservation::sensitive`) and also kills mutant F2.
        // Range 'A'..='C' (0x41..=0x43) shares one observation whose outer cells store the
        // positive literal scalar 0x42 ('B') instead of `-1`. Only 'B' satisfies
        // `input-not-preserved-in-cells`; 'A' and 'C' must be Measure::Unsafe.
        let cases = synthetic_span1_cases(i64::from(b'B'), i64::from(b'L'), None);
        let table_json = json!({
            "schema_version": "1.0",
            "platform": "synthetic-mutant-f",
            "path": "direct",
            "repetitions": 2,
            "raw_file": "raw/direct.jsonl.gz",
            "raw_key": "hex code points",
            "observations": [{
                "cells": 1,
                "unsafe_reasons": [],
                "cases": cases,
            }],
            "ranges": [{"first": 0x41, "last": 0x43, "observation": 0}],
            "sequences": [],
        });
        let loaded =
            PathTable::from_measurements_json(&serde_json::to_vec(&table_json).unwrap()).unwrap();
        assert_eq!(
            expand(&loaded.ranges).unwrap(),
            vec![
                ('A', Measure::Unsafe),
                ('B', Measure::Cells(1)),
                ('C', Measure::Unsafe),
            ],
            "positive literal outer token 'B' must split range 0x41..=0x43 so 'B' classifies as Cells(1)"
        );
        assert_eq!(loaded.case_results("A"), None);
        let got_b = loaded.case_results("B").expect("B");
        assert_eq!(got_b.start, CaseResult::Safe(1));
        assert_eq!(got_b.non_zero, CaseResult::Safe(1));
        assert_eq!(got_b.concatenation, CaseResult::Safe(1));
        assert_eq!(got_b.last_column, CaseResult::Safe(1));
        assert_eq!(loaded.case_results("C"), None);
    }

    #[test]
    fn range_with_builtin_sensitive_scalar_and_pane_token_splits_accurately() {
        // LEAD-LOW-19 105: kills mutant F2 (omitting sensitive-scalar range splitting) even via
        // the built-in sensitive scalar 'L', and kills dropping positive `pane.rows` tokens.
        // Part 1: range 'K'..='M' (0x4B..=0x4D) uses `-1` for the left-neighbour cell at (1, 4).
        // Only 'L' (0x4C) decodes the left neighbour as "L" and classifies Safe(1).
        let cases_l = synthetic_span1_cases(-1, -1, None);
        let table_l = json!({
            "schema_version": "1.0",
            "platform": "synthetic-mutant-f2",
            "path": "direct",
            "repetitions": 2,
            "raw_file": "raw/direct.jsonl.gz",
            "raw_key": "hex code points",
            "observations": [{
                "cells": 1,
                "unsafe_reasons": [],
                "cases": cases_l,
            }],
            "ranges": [{"first": 0x4B, "last": 0x4D, "observation": 0}],
            "sequences": [],
        });
        let loaded_l =
            PathTable::from_measurements_json(&serde_json::to_vec(&table_l).unwrap()).unwrap();
        assert_eq!(
            expand(&loaded_l.ranges).unwrap(),
            vec![
                ('K', Measure::Unsafe),
                ('L', Measure::Cells(1)),
                ('M', Measure::Unsafe),
            ],
            "built-in sensitive scalar 'L' must split range 0x4B..=0x4D"
        );

        // Part 2: synthetic tmux table where `outer.cells` uses `-1` while `pane.rows` stores
        // the positive literal scalar 0x42 ('B'). Only 'B' matches `pane.rows` without
        // `layer-cells-disagree`.
        let cases_pane = synthetic_span1_cases(-1, i64::from(b'L'), Some(i64::from(b'B')));
        let table_pane = json!({
            "schema_version": "1.0",
            "platform": "synthetic-mutant-f-pane",
            "path": "tmux",
            "repetitions": 2,
            "raw_file": "raw/tmux.jsonl.gz",
            "raw_key": "hex code points",
            "observations": [{
                "cells": 1,
                "unsafe_reasons": [],
                "cases": cases_pane,
            }],
            "ranges": [{"first": 0x41, "last": 0x43, "observation": 0}],
            "sequences": [],
        });
        let loaded_pane =
            PathTable::from_measurements_json(&serde_json::to_vec(&table_pane).unwrap()).unwrap();
        assert_eq!(
            expand(&loaded_pane.ranges).unwrap(),
            vec![
                ('A', Measure::Unsafe),
                ('B', Measure::Cells(1)),
                ('C', Measure::Unsafe),
            ],
            "positive literal pane.rows token 'B' must split range 0x41..=0x43"
        );
    }

    /// A synthetic tmux table with one item, 'A', whose snapshots all agree, after `edit` changed its four cases.
    fn live_table(path: &str, reasons: &[&str], edit: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut cases = synthetic_span1_cases(-1, i64::from(b'L'), Some(-1));
        edit(&mut cases);
        let cells = if reasons.is_empty() {
            json!(1)
        } else {
            Value::Null
        };
        let table = json!({
            "schema_version": "1.0",
            "platform": "synthetic-live",
            "path": path,
            "repetitions": 2,
            "raw_file": format!("raw/{path}.jsonl.gz"),
            "raw_key": "hex code points",
            "observations": [{"cells": cells, "unsafe_reasons": reasons, "cases": cases}],
            "ranges": [{"first": 0x41, "last": 0x41, "observation": 0}],
            "sequences": [],
        });
        serde_json::to_vec(&table).unwrap()
    }

    /// The outer screen of a stage as it was before tmux drew it again, changed as `drift` says.
    fn live_of(stage: &Value, drift: &str) -> Value {
        let mut live = stage["outer"].clone();
        if drift != "cell" {
            let column = live["cursor"][1].as_u64().unwrap();
            live["cursor"][1] = json!(column - 1);
        }
        if drift != "cursor" {
            let last = live["cells"].as_array().unwrap().len() - 1;
            live["cells"][last][2] = json!([88]);
        }
        live
    }

    /// DC-T07S4B2-STEP2 Amendment 7, L2 and L3: a stage that has another screen before tmux's redraw makes its case,
    /// and no other, unsafe for that reason; whatever differs, and in both stages.
    #[test]
    fn t07s4_a_live_screen_gives_its_case_the_reason_live_outer_drift() {
        for stage in ["before_ruler", "after_ruler"] {
            for drift in ["cursor", "cell", "both"] {
                for (at, _) in CANONICAL_CASES.iter().enumerate() {
                    let bytes = live_table("tmux", &["live-outer-drift"], |cases| {
                        cases[at][stage]["live"] = live_of(&cases[at][stage], drift);
                    });
                    let table = PathTable::from_measurements_json(&bytes)
                        .unwrap_or_else(|e| panic!("{stage} {drift} {at}: {e:?}"));
                    let of = |case: usize| {
                        if case == at {
                            CaseResult::Unsafe(vec!["live-outer-drift".to_owned()])
                        } else {
                            CaseResult::Safe(1)
                        }
                    };
                    let want = CaseResults {
                        start: of(0),
                        non_zero: of(1),
                        concatenation: of(2),
                        last_column: of(3),
                    };
                    assert_eq!(table.case_results("A"), Some(want), "{stage} {drift} {at}");
                }
            }
        }
        // A table that says this item is safe is not believed.
        let bytes = live_table("tmux", &[], |cases| {
            cases[1]["before_ruler"]["live"] = live_of(&cases[1]["before_ruler"], "cell");
        });
        let table = PathTable::from_measurements_json(&bytes).unwrap();
        assert_eq!(table.case_results("A"), None);
    }

    fn live_refusal(bytes: &[u8]) -> String {
        match PathTable::from_measurements_json(bytes) {
            Err(TableError::InvalidMeasurements(reason)) => reason,
            other => panic!("accepted: {other:?}"),
        }
    }

    /// L2: one spelling. `live` is there only where the screen was another one, and only where there is a pane.
    #[test]
    fn t07s4_a_live_screen_that_says_nothing_or_has_no_pane_is_refused() {
        let same = "live outer screen is the same as the outer one";
        let equal = live_table("tmux", &["live-outer-drift"], |cases| {
            cases[1]["after_ruler"]["live"] = cases[1]["after_ruler"]["outer"].clone();
        });
        assert_eq!(live_refusal(&equal), same);
        let reordered = live_table("tmux", &["live-outer-drift"], |cases| {
            let mut live = cases[1]["after_ruler"]["outer"].clone();
            live["cells"].as_array_mut().unwrap().reverse();
            cases[1]["after_ruler"]["live"] = live;
        });
        assert_eq!(live_refusal(&reordered), same, "the order of the cells");
        // After a glyph in the last column the pane's cursor and the live one wait there for the wrap (column 128); the
        // redraw puts the outer one back on the column a user sees it in either way (127).
        let waiting = |pane: u16, live: u16| {
            live_table("ssh-tmux", &["live-outer-drift"], |cases| {
                let stage = &mut cases[3]["before_ruler"];
                stage["pane"]["cursor"] = json!([1, pane]);
                stage["dsr"] = json!([1, pane]);
                stage["live"] = stage["outer"].clone();
                stage["live"]["cursor"] = json!([1, live]);
                stage["outer"]["cursor"] = json!([1, 127]);
            })
        };
        assert_eq!(live_refusal(&waiting(128, 128)), same, "the pending wrap");
        // The same cursor where the pane does not wait for a wrap is a drift, and so is one column before it.
        for (pane, live) in [(127, 128), (128, 126)] {
            let loaded = PathTable::from_measurements_json(&waiting(pane, live));
            assert!(loaded.is_ok(), "pane {pane}, live {live}: {loaded:?}");
        }

        let no_pane = "live outer screen on a path without a pane";
        for path in ["direct", "ssh"] {
            let bytes = live_table(path, &["live-outer-drift"], |cases| {
                cases[1]["before_ruler"]["live"] = live_of(&cases[1]["before_ruler"], "both");
            });
            assert_eq!(live_refusal(&bytes), no_pane, "{path}");
        }
        let lost = live_table("tmux", &["live-outer-drift"], |cases| {
            cases[1]["before_ruler"]["live"] = live_of(&cases[1]["before_ruler"], "both");
            cases[1]["before_ruler"]["pane"] = Value::Null;
        });
        assert_eq!(
            live_refusal(&lost),
            no_pane,
            "a stage whose pane is missing"
        );
        let null = live_table("tmux", &[], |cases| {
            cases[1]["before_ruler"]["live"] = Value::Null;
        });
        assert_eq!(live_refusal(&null), "malformed measurement json");
    }

    /// The measurer writes `live` as it was seen and only where there is one, and reads the same back.
    #[test]
    fn t07s4_a_live_screen_is_written_where_there_is_one_and_only_there() {
        let mut cases = synthetic_span1_cases(-1, i64::from(b'L'), Some(-1));
        cases[1]["before_ruler"]["live"] = live_of(&cases[1]["before_ruler"], "both");
        let value = json!({"cells": null, "unsafe_reasons": ["live-outer-drift"], "cases": cases});
        let read: Observation = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), value);
        let judged = classify(read.cases.clone(), &[0x41]).unwrap();
        assert_eq!(judged, read);
        let mut null = value;
        null["cases"][0]["before_ruler"]["live"] = Value::Null;
        assert!(serde_json::from_value::<Observation>(null).is_err());
    }
}

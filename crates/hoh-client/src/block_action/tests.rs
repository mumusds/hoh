use super::*;
use unicode_segmentation::UnicodeSegmentation;

fn mk_desc(id: &str, kind: BlockKind, run_id: Option<&str>, seq: u64) -> BlockDescriptor {
    BlockDescriptor {
        block_id: id.to_owned(),
        kind,
        run_id: run_id.map(str::to_owned),
        seq,
    }
}

fn mk_upsert(id: &str, kind: BlockKind, run_id: Option<&str>, seq: u64, body: &str) -> BlockAction {
    BlockAction::UpsertBlock {
        descriptor: mk_desc(id, kind, run_id, seq),
        body: BlockBody::Loaded(body.to_owned()),
    }
}

#[test]
fn eight_public_block_kinds_round_trip_and_reject_unknown() {
    let expected = [
        (BlockKind::Message, "message"),
        (BlockKind::Task, "task"),
        (BlockKind::Tool, "tool"),
        (BlockKind::Diff, "diff"),
        (BlockKind::Test, "test"),
        (BlockKind::Evidence, "evidence"),
        (BlockKind::Decision, "decision"),
        (BlockKind::Handoff, "handoff"),
    ];
    assert_eq!(BlockKind::ALL.len(), 8);
    for (i, (kind, name)) in expected.iter().enumerate() {
        assert_eq!(BlockKind::ALL[i], *kind);
        assert_eq!(kind.as_str(), *name);
        assert_eq!(BlockKind::parse(name), Some(*kind));
    }
    for non_block in ["gap", "diagnostic", "public.gap", "unknown", "", "MESSAGE"] {
        assert_eq!(BlockKind::parse(non_block), None, "{non_block}");
    }
}

#[test]
fn all_eight_kinds_support_expand_collapse_fullscreen_return_search_and_copy() {
    let mut state = BlockState::new();
    for (i, kind) in BlockKind::ALL.iter().enumerate() {
        let id = format!("blk-{}-{}", kind.as_str(), i);
        let body = format!("头部标记X 中间内容e\u{0301} ({}) 尾部标记X", kind.as_str());
        state.apply(mk_upsert(
            &id,
            *kind,
            Some("R1"),
            (i as u64 + 1) * 10,
            &body,
        ));
    }

    for (i, kind) in BlockKind::ALL.iter().enumerate() {
        let id = format!("blk-{}-{}", kind.as_str(), i);
        // Selecting keeps collapsed state.
        state.apply(BlockAction::Select(id.clone()));
        assert_eq!(
            state.anchor(),
            Some(&Anchor {
                block_id: id.clone(),
                grapheme_offset: 0,
            })
        );
        assert!(!state.is_expanded(&id));

        // Scroll to a known parent offset before entering actions.
        let set_outcome = state.apply(BlockAction::SetGraphemeOffset(3));
        assert!(set_outcome.notices.is_empty());
        assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(3));

        // Expand / Collapse / ToggleExpand.
        state.apply(BlockAction::Expand);
        assert!(state.is_expanded(&id));
        state.apply(BlockAction::Collapse);
        assert!(!state.is_expanded(&id));
        state.apply(BlockAction::ToggleExpand);
        assert!(state.is_expanded(&id));

        // Search X -> x1, n -> x2, N -> x1; selected block_id unchanged.
        state.apply(BlockAction::Search("X".to_owned()));
        let first = state
            .search()
            .and_then(SearchState::current_match)
            .cloned()
            .expect("first match for X");
        state.apply(BlockAction::NextMatch);
        let second = state
            .search()
            .and_then(SearchState::current_match)
            .cloned()
            .expect("second match for X");
        assert!(first.byte_offset < second.byte_offset);
        assert!(first.grapheme_offset < second.grapheme_offset);
        state.apply(BlockAction::PrevMatch);
        assert_eq!(
            state.search().and_then(SearchState::current_match),
            Some(&first)
        );
        assert_eq!(
            state.anchor().map(|a| a.block_id.as_str()),
            Some(id.as_str())
        );

        // Fullscreen saves parent anchor (id, 3); scrolling inside fullscreen then Return restores (id, 3).
        state.apply(BlockAction::Fullscreen);
        assert_eq!(state.fullscreen_block(), Some(id.as_str()));
        state.apply(BlockAction::SetGraphemeOffset(0));
        assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(0));

        // Entering fullscreen again while already fullscreen must not overwrite the saved parent anchor.
        state.apply(BlockAction::Fullscreen);
        let ret = state.apply(BlockAction::Return);
        assert!(ret.notices.is_empty());
        assert_eq!(state.fullscreen_block(), None);
        assert_eq!(
            state.anchor(),
            Some(&Anchor {
                block_id: id.clone(),
                grapheme_offset: 3,
            })
        );

        // Copy emits a pure CopyRequest (block identity + grapheme range) without cloning body text.
        let expected_graphemes = grapheme_count(state.loaded_body(&id).expect("loaded body"));
        let copied = state.apply(BlockAction::Copy);
        assert_eq!(
            copied.effect,
            BlockEffect::RequestCopy(CopyRequest {
                block_id: id.clone(),
                kind: *kind,
                grapheme_range: GraphemeRange {
                    start: 0,
                    end: Some(expected_graphemes),
                },
            })
        );

        // Return steps back through search, then collapses expanded block while keeping selection.
        state.apply(BlockAction::Return);
        assert!(state.search().is_none());
        assert!(state.is_expanded(&id));
        state.apply(BlockAction::Return);
        assert!(!state.is_expanded(&id));
        assert_eq!(
            state.anchor(),
            Some(&Anchor {
                block_id: id,
                grapheme_offset: 3,
            })
        );
    }
}

#[test]
fn search_supports_chinese_combining_overlapping_and_wraparound() {
    let mut state = BlockState::new();
    // "aaa" has overlapping matches for "aa" at bytes 0 and 1.
    // "中e\u{0301}文X和e\u{0301}文X" tests multi-byte UTF-8 and combining marks.
    let body = "aaa 中e\u{0301}文X 和 e\u{0301}文X";
    state.apply(mk_upsert("b1", BlockKind::Tool, Some("R1"), 1, body));
    state.apply(BlockAction::Select("b1".to_owned()));

    // Overlapping matches: "aa" at byte 0 and byte 1.
    state.apply(BlockAction::Search("aa".to_owned()));
    let s = state.search().expect("search state");
    let offsets: Vec<usize> = s.matches.iter().map(|m| m.byte_offset).collect();
    assert_eq!(offsets, vec![0, 1]);
    assert_eq!(s.current, Some(0));
    assert_eq!(s.next_cursor, None);
    state.apply(BlockAction::NextMatch);
    assert_eq!(state.search().and_then(|s| s.current), Some(1));
    // Wrap forward.
    state.apply(BlockAction::NextMatch);
    assert_eq!(state.search().and_then(|s| s.current), Some(0));
    // Wrap backward.
    state.apply(BlockAction::PrevMatch);
    assert_eq!(state.search().and_then(|s| s.current), Some(1));

    // Combining character cluster search: "e\u{0301}文X".
    let needle = "e\u{0301}文X";
    state.apply(BlockAction::Search(needle.to_owned()));
    let s = state.search().expect("combining search");
    assert_eq!(s.matches.len(), 2);
    for m in &s.matches {
        assert_eq!(&body[m.byte_offset..m.byte_offset + m.byte_len], needle);
        let boundary = byte_offset_for_grapheme(body, m.grapheme_offset);
        assert_eq!(boundary, m.byte_offset);
    }
    // Searching a lone combining mark snaps its grapheme_offset to the cluster start (never mid-cluster).
    state.apply(BlockAction::Search("\u{0301}".to_owned()));
    let s = state.search().expect("combining mark search");
    assert_eq!(s.matches.len(), 2);
    for m in &s.matches {
        let cluster_start = byte_offset_for_grapheme(body, m.grapheme_offset);
        assert!(body.is_char_boundary(cluster_start));
        assert!(cluster_start < m.byte_offset);
        assert_eq!(
            &body[cluster_start..cluster_start + "e\u{0301}".len()],
            "e\u{0301}"
        );
    }

    // Empty query and missing query produce 0 matches and safe n/N no-ops.
    for missing in ["", "不存在"] {
        state.apply(BlockAction::Search(missing.to_owned()));
        assert!(state.search().expect("search state").matches.is_empty());
        assert_eq!(state.search().and_then(SearchState::current_match), None);
        state.apply(BlockAction::NextMatch);
        state.apply(BlockAction::PrevMatch);
        assert_eq!(state.search().and_then(SearchState::current_match), None);
    }
}

#[test]
fn anchor_clamps_to_last_grapheme_with_notice_on_chinese_and_combining_text() {
    // 4 extended graphemes: "你", "好", "e\u{0301}", "👩\u{200d}🔬" (last grapheme index = 3).
    let body = "你好e\u{0301}👩\u{200d}🔬";
    assert_eq!(grapheme_count(body), 4);
    assert_eq!(last_grapheme_offset(body), 3);

    let mut state = BlockState::new();
    state.apply(mk_upsert("b1", BlockKind::Message, Some("R1"), 10, body));
    state.apply(BlockAction::Select("b1".to_owned()));

    // Setting an offset past the body clamps to 3 (last grapheme) and emits AnchorClamped.
    let out = state.apply(BlockAction::SetGraphemeOffset(10));
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "b1".to_owned(),
            grapheme_offset: 3,
        })
    );
    assert_eq!(
        out.notices,
        vec![Notice::AnchorClamped {
            block_id: "b1".to_owned(),
            requested: 10,
            clamped: 3,
        }]
    );
    let byte_at = byte_offset_for_grapheme(body, 3);
    assert_eq!(&body[byte_at..], "👩\u{200d}🔬");

    // Offset exactly equal to grapheme_count (4) also passes the body and clamps to 3 with notice.
    let out = state.apply(BlockAction::SetGraphemeOffset(4));
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(3));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorClamped {
            block_id: "b1".to_owned(),
            requested: 4,
            clamped: 3,
        }]
    );

    // Shrinking the body via UpsertBlock clamps existing anchor offset to new last grapheme with notice.
    let shorter = "中a\u{0300}\u{0323}"; // 2 graphemes: "中", "ạ̀" -> last offset = 1
    assert_eq!(grapheme_count(shorter), 2);
    let out = state.apply(mk_upsert("b1", BlockKind::Message, Some("R1"), 11, shorter));
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(1));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorClamped {
            block_id: "b1".to_owned(),
            requested: 3,
            clamped: 1,
        }]
    );
    assert_eq!(
        &shorter[byte_offset_for_grapheme(shorter, 1)..],
        "a\u{0300}\u{0323}"
    );

    // Shrinking to empty clamps to 0 with notice; 0 on empty emits no notice.
    let out = state.apply(mk_upsert("b1", BlockKind::Message, Some("R1"), 12, ""));
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(0));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorClamped {
            block_id: "b1".to_owned(),
            requested: 1,
            clamped: 0,
        }]
    );
    let ok_zero = state.apply(BlockAction::SetGraphemeOffset(0));
    assert!(ok_zero.notices.is_empty());
}

#[test]
fn anchor_does_not_drift_under_prepends_100_appends_10_resizes_and_duplicate_events() {
    let mut state = BlockState::new();
    for (i, kind) in BlockKind::ALL.iter().enumerate() {
        let seq = 100 + i as u64;
        state.apply(mk_upsert(
            &format!("seed-{i}"),
            *kind,
            Some("R1"),
            seq,
            "中文前缀 e\u{0301} 组合字符 正文结尾",
        ));
    }
    // Focus on the third block ("seed-2", Tool) at grapheme offset 6.
    state.apply(BlockAction::Select("seed-2".to_owned()));
    state.apply(BlockAction::SetGraphemeOffset(6));
    state.apply(BlockAction::Expand);
    let expected = Anchor {
        block_id: "seed-2".to_owned(),
        grapheme_offset: 6,
    };
    assert_eq!(state.anchor(), Some(&expected));

    // Prepend 20 older blocks (lower seq).
    for seq in 1..=20 {
        let out = state.apply(mk_upsert(
            &format!("older-{seq}"),
            BlockKind::Message,
            Some("R1"),
            seq,
            "历史消息",
        ));
        assert!(out.notices.is_empty());
        assert_eq!(state.anchor(), Some(&expected));
    }

    // Append 100 newer blocks.
    for i in 0..100u64 {
        let kind = BlockKind::ALL[(i as usize) % BlockKind::ALL.len()];
        let out = state.apply(mk_upsert(
            &format!("append-{i}"),
            kind,
            Some("R1"),
            200 + i,
            "新追加正文内容",
        ));
        assert!(out.notices.is_empty());
        assert_eq!(state.anchor(), Some(&expected));
    }

    // Apply 10 resizes across narrow/medium/wide thresholds.
    for (cols, rows) in [
        (80, 24),
        (99, 24),
        (100, 30),
        (120, 40),
        (159, 40),
        (160, 45),
        (180, 50),
        (60, 15),
        (40, 12),
        (200, 60),
    ] {
        let out = state.apply(BlockAction::Resize(Viewport { cols, rows }));
        assert!(out.notices.is_empty());
        assert_eq!(state.anchor(), Some(&expected));
        assert!(state.is_expanded("seed-2"));
    }

    // Re-deliver duplicate committed events (including the anchored block itself).
    let count_before = state.descriptors().len();
    for i in 0..BlockKind::ALL.len() {
        let id = format!("seed-{i}");
        let descriptor = state.descriptor(&id).expect("seed exists").clone();
        let body = state.body(&id).expect("seed body exists").clone();
        let out = state.apply(BlockAction::UpsertBlock { descriptor, body });
        assert!(out.notices.is_empty());
        assert_eq!(state.anchor(), Some(&expected));
    }
    assert_eq!(state.descriptors().len(), count_before);
}

#[test]
fn filter_keeps_hidden_anchor_and_unfiltering_restores_it() {
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "m1",
        BlockKind::Message,
        Some("R1"),
        10,
        "中文消息正文",
    ));
    state.apply(mk_upsert("t1", BlockKind::Tool, Some("R1"), 20, "工具输出"));
    state.apply(BlockAction::Select("m1".to_owned()));
    state.apply(BlockAction::SetGraphemeOffset(4));
    let expected = Anchor {
        block_id: "m1".to_owned(),
        grapheme_offset: 4,
    };

    // Filter to Tool only: m1 is hidden, anchor is preserved as a hidden anchor.
    let out = state.apply(BlockAction::SetFilter(BlockFilter {
        kinds: Some(vec![BlockKind::Tool]),
        run_id: None,
        text_contains: None,
    }));
    assert!(out.notices.is_empty());
    assert!(state.is_anchor_hidden());
    assert_eq!(state.anchor(), Some(&expected));
    assert_eq!(state.visible_anchor(), None);
    assert_eq!(state.visible_descriptors().len(), 1);
    assert_eq!(state.visible_descriptors()[0].block_id, "t1");

    // Clearing the filter brings the exact same anchor back visibly.
    let out = state.apply(BlockAction::ClearFilter);
    assert!(out.notices.is_empty());
    assert!(!state.is_anchor_hidden());
    assert_eq!(state.anchor(), Some(&expected));
    assert_eq!(state.visible_anchor(), Some(&expected));
}

#[test]
fn unrecoverable_block_falls_back_to_prev_else_next_within_same_run_only() {
    // Case 1: previous block exists in same Run -> pick closest previous by seq, ignoring closer block from another Run.
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "r1-10",
        BlockKind::Message,
        Some("R1"),
        10,
        "r1 prev",
    ));
    state.apply(mk_upsert(
        "r2-19",
        BlockKind::Message,
        Some("R2"),
        19,
        "other run closer prev",
    ));
    state.apply(mk_upsert(
        "r1-20",
        BlockKind::Evidence,
        Some("R1"),
        20,
        "r1 target",
    ));
    state.apply(mk_upsert(
        "r1-30",
        BlockKind::Decision,
        Some("R1"),
        30,
        "r1 next",
    ));
    state.apply(BlockAction::Select("r1-20".to_owned()));
    state.apply(BlockAction::SetGraphemeOffset(3));
    let out = state.apply(BlockAction::MarkUnrecoverable("r1-20".to_owned()));
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "r1-10".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "r1-20".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("r1-10".to_owned()),
        }]
    );

    // Case 2: no previous block in same Run -> pick closest next by seq in same Run, ignoring R2 before/between.
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "r2-5",
        BlockKind::Task,
        Some("R2"),
        5,
        "other run before",
    ));
    state.apply(mk_upsert(
        "r1-10",
        BlockKind::Evidence,
        Some("R1"),
        10,
        "r1 first",
    ));
    state.apply(mk_upsert(
        "r2-15",
        BlockKind::Task,
        Some("R2"),
        15,
        "other run between",
    ));
    state.apply(mk_upsert(
        "r1-25",
        BlockKind::Handoff,
        Some("R1"),
        25,
        "r1 next",
    ));
    state.apply(BlockAction::Select("r1-10".to_owned()));
    let out = state.apply(BlockAction::MarkUnrecoverable("r1-10".to_owned()));
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "r1-25".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "r1-10".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("r1-25".to_owned()),
        }]
    );

    // Case 3: no other block in same Run -> anchor becomes None, NEVER jumps to R2 or project-level (None).
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "r2-9",
        BlockKind::Message,
        Some("R2"),
        9,
        "other run",
    ));
    state.apply(mk_upsert(
        "proj-11",
        BlockKind::Message,
        None,
        11,
        "project level",
    ));
    state.apply(mk_upsert(
        "r1-only",
        BlockKind::Test,
        Some("R1"),
        10,
        "only block in R1",
    ));
    state.apply(BlockAction::Select("r1-only".to_owned()));
    let out = state.apply(BlockAction::MarkUnrecoverable("r1-only".to_owned()));
    assert_eq!(state.anchor(), None);
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "r1-only".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: None,
        }]
    );
}

#[test]
fn return_from_fullscreen_handles_unrecoverable_parent_anchor_within_same_run() {
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "r1-prev",
        BlockKind::Message,
        Some("R1"),
        10,
        "prev",
    ));
    state.apply(mk_upsert(
        "r2-closer",
        BlockKind::Message,
        Some("R2"),
        19,
        "other run",
    ));
    state.apply(mk_upsert(
        "r1-parent",
        BlockKind::Diff,
        Some("R1"),
        20,
        "parent body 中文",
    ));
    state.apply(BlockAction::Select("r1-parent".to_owned()));
    state.apply(BlockAction::SetGraphemeOffset(5));
    state.apply(BlockAction::Fullscreen);
    assert_eq!(state.fullscreen_block(), Some("r1-parent"));

    let out = state.apply(BlockAction::MarkUnrecoverable("r1-parent".to_owned()));
    assert_eq!(state.fullscreen_block(), None);
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "r1-prev".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "r1-parent".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("r1-prev".to_owned()),
        }]
    );
}

/// Deterministic splitmix64 PRNG for zero-dependency property testing.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }
}

const CORPUS: &[&str] = &[
    "",
    "X",
    "aaa",
    "中文测试X",
    "你好e\u{0301}世界X",
    "a\u{0300}\u{0323}中\u{0308}文\u{0301}X结尾X",
    "👩\u{200d}🔬👍\u{1f3fd}中文与组合o\u{0302}\u{0323}标记",
    "line1\n第二行e\u{0301}\nX末行X",
];

fn assert_invariants(state: &BlockState) {
    // 1. Descriptors are strictly sorted by (seq, block_id) with unique block_ids and matching body slots.
    for pair in state.descriptors().windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        assert!(
            (a.seq, a.block_id.as_str()) < (b.seq, b.block_id.as_str()),
            "descriptors out of order or duplicated: {a:?} vs {b:?}"
        );
    }
    let mut ids = std::collections::BTreeSet::new();
    for d in state.descriptors() {
        assert!(
            ids.insert(d.block_id.as_str()),
            "duplicate block_id {}",
            d.block_id
        );
        assert!(
            state.body(&d.block_id).is_some(),
            "descriptor {} missing body state",
            d.block_id
        );
    }

    // 2. Anchor (if any) always refers to an existing descriptor; when body is Loaded, offset is clamped
    // to a valid grapheme boundary.
    if let Some(anchor) = state.anchor() {
        let desc = state
            .descriptor(&anchor.block_id)
            .expect("anchor must reference an existing descriptor");
        let body_state = state
            .body(&anchor.block_id)
            .expect("anchor must have body state");
        if let Some(body) = body_state.as_loaded() {
            let max = last_grapheme_offset(body);
            assert!(
                anchor.grapheme_offset <= max,
                "anchor offset {} > max {} for body {:?}",
                anchor.grapheme_offset,
                max,
                body
            );
            let byte = byte_offset_for_grapheme(body, anchor.grapheme_offset);
            assert!(body.is_char_boundary(byte));
            if !body.is_empty() {
                let valid_starts: Vec<usize> =
                    body.grapheme_indices(true).map(|(i, _)| i).collect();
                assert!(
                    valid_starts.contains(&byte),
                    "byte {byte} is not a grapheme boundary in {body:?}"
                );
            }
        }
        // Hidden anchor consistency.
        let matches = state.filter().matches(desc, body_state);
        assert_eq!(state.is_anchor_hidden(), !matches);
        assert_eq!(state.visible_anchor().is_some(), matches);
    } else {
        assert!(!state.is_anchor_hidden());
        assert_eq!(state.visible_anchor(), None);
        assert_eq!(state.fullscreen_block(), None);
    }

    // 3. Fullscreen (if any) matches the current anchor.
    if let Some(fs) = state.fullscreen_block() {
        assert_eq!(state.anchor().map(|a| a.block_id.as_str()), Some(fs));
    }

    // 4. Search (if any) runs only over loaded text, is bounded by MAX_SEARCH_MATCHES, and has strictly
    // increasing valid UTF-8 matches.
    if let Some(search) = state.search() {
        assert!(
            search.matches.len() <= MAX_SEARCH_MATCHES,
            "search page exceeded MAX_SEARCH_MATCHES"
        );
        let body = state
            .loaded_body(&search.block_id)
            .expect("search must only exist for a block with Loaded body");
        let mut prev_start: Option<usize> = None;
        for m in &search.matches {
            assert!(m.byte_offset + m.byte_len <= body.len());
            assert_eq!(
                &body[m.byte_offset..m.byte_offset + m.byte_len],
                search.query
            );
            if let Some(prev) = prev_start {
                assert!(
                    m.byte_offset > prev,
                    "match byte_offsets must strictly increase"
                );
            }
            prev_start = Some(m.byte_offset);
            let boundary = byte_offset_for_grapheme(body, m.grapheme_offset);
            assert!(boundary <= m.byte_offset);
        }
        if let Some(cursor) = search.next_cursor {
            assert!(cursor.next_byte_offset <= body.len());
            assert!(body.is_char_boundary(cursor.next_byte_offset));
        }
        if let Some(idx) = search.current {
            assert!(idx < search.matches.len());
        } else {
            assert!(search.matches.is_empty());
        }
    }

    // 5. Action layer stack has unique layers matching the current anchor's active layers.
    let layers = state.action_layers();
    for (i, layer) in layers.iter().enumerate() {
        assert!(
            !layers[i + 1..].contains(layer),
            "duplicate action layer {layer:?} in {layers:?}"
        );
    }
    assert_eq!(
        layers.contains(&ActionLayer::Fullscreen),
        state.fullscreen_block().is_some()
    );
    assert_eq!(
        layers.contains(&ActionLayer::Search),
        state.search().is_some()
    );
    assert_eq!(
        layers.contains(&ActionLayer::Expand),
        state
            .anchor()
            .is_some_and(|a| state.is_expanded(&a.block_id))
    );
}

#[test]
fn property_state_machine_invariants_hold_under_random_actions_and_mutations() {
    let runs = [Some("R1"), Some("R2"), None];
    let queries = ["", "X", "aa", "中文", "e\u{0301}", "\u{0301}", "不存在"];

    let mut total_inserts = 0usize;
    let mut total_clamps = 0usize;
    let mut total_fallbacks = 0usize;
    let mut total_evictions = 0usize;
    let mut total_stale_replays = 0usize;

    for seed in 1..=200u64 {
        let mut rng = Rng(seed);
        let mut state = BlockState::new();
        let mut next_id = 0u64;
        let mut history: Vec<(BlockDescriptor, BlockBody)> = Vec::new();

        for _step in 0..80 {
            let op = rng.usize(18);
            match op {
                0..=2 => {
                    // Upsert new block (prepend, append, or middle seq) or update existing body.
                    let update_existing = !state.descriptors().is_empty() && rng.usize(3) == 0;
                    if update_existing {
                        let idx = rng.usize(state.descriptors().len());
                        let mut desc = state.descriptors()[idx].clone();
                        desc.seq = desc.seq.saturating_add(1);
                        let old_anchor = state.anchor().cloned();
                        let new_body = CORPUS[rng.usize(CORPUS.len())];
                        let body_state = BlockBody::Loaded(new_body.to_owned());
                        history.push((desc.clone(), body_state.clone()));
                        let out = state.apply(BlockAction::UpsertBlock {
                            descriptor: desc.clone(),
                            body: body_state,
                        });
                        if let Some(old) = old_anchor
                            && old.block_id == desc.block_id
                        {
                            let max = last_grapheme_offset(new_body);
                            if old.grapheme_offset > max {
                                total_clamps += 1;
                                assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(max));
                                assert!(out.notices.contains(&Notice::AnchorClamped {
                                    block_id: desc.block_id,
                                    requested: old.grapheme_offset,
                                    clamped: max,
                                }));
                            } else {
                                assert_eq!(state.anchor(), Some(&old));
                            }
                        }
                    } else {
                        next_id += 1;
                        let id = format!("b-{seed}-{next_id}");
                        let kind = BlockKind::ALL[rng.usize(BlockKind::ALL.len())];
                        let run_id = runs[rng.usize(runs.len())];
                        let seq = (rng.next_u64() % 500) + 1;
                        let body = CORPUS[rng.usize(CORPUS.len())];
                        let desc = mk_desc(&id, kind, run_id, seq);
                        let body_state = BlockBody::Loaded(body.to_owned());
                        history.push((desc.clone(), body_state.clone()));
                        let before = state.anchor().cloned();
                        let out = state.apply(BlockAction::UpsertBlock {
                            descriptor: desc,
                            body: body_state,
                        });
                        assert!(out.notices.is_empty());
                        assert!(
                            state.descriptor(&id).is_some(),
                            "inserted descriptor must be present"
                        );
                        assert_eq!(state.anchor(), before.as_ref());
                        total_inserts += 1;
                    }
                }
                3 => {
                    // Replaying an older or equal committed event for a live block is a strict no-op.
                    if !history.is_empty() {
                        let idx = rng.usize(history.len());
                        let (desc, body) = history[idx].clone();
                        if state
                            .descriptor(&desc.block_id)
                            .is_some_and(|cur| desc.seq <= cur.seq)
                        {
                            let before = state.clone();
                            let out = state.apply(BlockAction::UpsertBlock {
                                descriptor: desc,
                                body,
                            });
                            assert!(out.notices.is_empty());
                            assert_eq!(state, before);
                            total_stale_replays += 1;
                        }
                    }
                }
                4 => {
                    // Select an existing block.
                    if !state.descriptors().is_empty() {
                        let idx = rng.usize(state.descriptors().len());
                        let id = state.descriptors()[idx].block_id.clone();
                        state.apply(BlockAction::Select(id.clone()));
                        assert_eq!(
                            state.anchor().map(|a| a.block_id.as_str()),
                            Some(id.as_str())
                        );
                    }
                }
                5 => {
                    state.apply(BlockAction::SelectNext);
                }
                6 => {
                    state.apply(BlockAction::SelectPrev);
                }
                7 => {
                    state.apply(BlockAction::ToggleExpand);
                }
                8 => {
                    state.apply(BlockAction::Fullscreen);
                }
                9 => {
                    state.apply(BlockAction::Return);
                }
                10 => {
                    let q = queries[rng.usize(queries.len())].to_owned();
                    let before_id = state.anchor().map(|a| a.block_id.clone());
                    state.apply(BlockAction::Search(q));
                    assert_eq!(state.anchor().map(|a| a.block_id.clone()), before_id);
                }
                11 => {
                    // NextMatch followed by PrevMatch returns to the exact same match.
                    let before = state.search().and_then(|s| s.current);
                    state.apply(BlockAction::NextMatch);
                    state.apply(BlockAction::PrevMatch);
                    assert_eq!(state.search().and_then(|s| s.current), before);
                }
                12 => {
                    // SetGraphemeOffset with arbitrary offset (including past body).
                    let req = rng.usize(30);
                    let before_anchor = state.anchor().cloned();
                    let out = state.apply(BlockAction::SetGraphemeOffset(req));
                    if let Some(a) = before_anchor {
                        if let Some(body) = state.loaded_body(&a.block_id) {
                            let max = last_grapheme_offset(body);
                            if req > max {
                                assert_eq!(state.anchor().map(|x| x.grapheme_offset), Some(max));
                                assert_eq!(
                                    out.notices,
                                    vec![Notice::AnchorClamped {
                                        block_id: a.block_id,
                                        requested: req,
                                        clamped: max,
                                    }]
                                );
                            } else {
                                assert_eq!(state.anchor().map(|x| x.grapheme_offset), Some(req));
                                assert!(out.notices.is_empty());
                            }
                        } else {
                            // Unloaded or evicted body never clamps.
                            assert_eq!(state.anchor().map(|x| x.grapheme_offset), Some(req));
                            assert!(out.notices.is_empty());
                        }
                    }
                }
                13 => {
                    // Toggle filter: hidden anchor must remain equal and restore on ClearFilter.
                    let before = state.anchor().cloned();
                    if state.filter().is_empty() {
                        let k = BlockKind::ALL[rng.usize(BlockKind::ALL.len())];
                        state.apply(BlockAction::SetFilter(BlockFilter {
                            kinds: Some(vec![k]),
                            run_id: None,
                            text_contains: None,
                        }));
                    } else {
                        state.apply(BlockAction::ClearFilter);
                    }
                    assert_eq!(state.anchor(), before.as_ref());
                }
                14 => {
                    // Resize never changes anchor.
                    let before = state.anchor().cloned();
                    let cols = 40 + (rng.usize(180) as u16);
                    let rows = 12 + (rng.usize(50) as u16);
                    let out = state.apply(BlockAction::Resize(Viewport { cols, rows }));
                    assert!(out.notices.is_empty());
                    assert_eq!(state.anchor(), before.as_ref());
                }
                15 => {
                    // EvictBody never clamps anchor or emits notices.
                    if !state.descriptors().is_empty() {
                        let idx = rng.usize(state.descriptors().len());
                        let id = state.descriptors()[idx].block_id.clone();
                        let before_anchor = state.anchor().cloned();
                        let out = state.apply(BlockAction::EvictBody(id));
                        assert!(out.notices.is_empty());
                        assert_eq!(state.anchor(), before_anchor.as_ref());
                        total_evictions += 1;
                    }
                }
                16 => {
                    // LoadBody reloads an existing block at its current seq.
                    if !state.descriptors().is_empty() {
                        let idx = rng.usize(state.descriptors().len());
                        let desc = state.descriptors()[idx].clone();
                        let text = CORPUS[rng.usize(CORPUS.len())].to_owned();
                        state.apply(BlockAction::LoadBody {
                            block_id: desc.block_id,
                            seq: desc.seq,
                            text,
                        });
                    }
                }
                _ => {
                    // MarkUnrecoverable on a random block; if it was the anchor, verify same-Run prev-else-next
                    // from the FULL same-Run set regardless of filter.
                    if !state.descriptors().is_empty() {
                        let idx = rng.usize(state.descriptors().len());
                        let target = state.descriptors()[idx].clone();
                        let was_anchor = state
                            .anchor()
                            .is_some_and(|a| a.block_id == target.block_id);
                        let expected_fallback = if was_anchor {
                            let same_run: Vec<&BlockDescriptor> = state
                                .descriptors()
                                .iter()
                                .filter(|d| {
                                    d.block_id != target.block_id && d.run_id == target.run_id
                                })
                                .collect();
                            let target_key = (target.seq, target.block_id.as_str());
                            let prev = same_run
                                .iter()
                                .copied()
                                .filter(|d| (d.seq, d.block_id.as_str()) < target_key)
                                .max_by_key(|d| (d.seq, d.block_id.as_str()));
                            prev.or_else(|| {
                                same_run
                                    .iter()
                                    .copied()
                                    .filter(|d| (d.seq, d.block_id.as_str()) > target_key)
                                    .min_by_key(|d| (d.seq, d.block_id.as_str()))
                            })
                            .map(|d| d.block_id.clone())
                        } else {
                            None
                        };
                        let out =
                            state.apply(BlockAction::MarkUnrecoverable(target.block_id.clone()));
                        if was_anchor {
                            total_fallbacks += 1;
                            assert_eq!(
                                state.anchor().map(|a| a.block_id.clone()),
                                expected_fallback
                            );
                            if let Some(fb) = state.anchor() {
                                let fb_desc =
                                    state.descriptor(&fb.block_id).expect("fallback exists");
                                assert_eq!(
                                    fb_desc.run_id, target.run_id,
                                    "fallback must never jump to another Run"
                                );
                            }
                            assert!(out.notices.contains(&Notice::AnchorUnrecoverable {
                                lost_block_id: target.block_id,
                                lost_run_id: target.run_id,
                                fallback_block_id: expected_fallback,
                            }));
                        }
                    }
                }
            }
            assert_invariants(&state);
        }
    }
    assert!(total_inserts > 500, "property test must exercise inserts");
    assert!(
        total_clamps > 10,
        "property test must exercise body-shrink clamps"
    );
    assert!(
        total_fallbacks > 10,
        "property test must exercise unrecoverable fallbacks"
    );
    assert!(
        total_evictions > 10,
        "property test must exercise body evictions"
    );
    assert!(
        total_stale_replays > 10,
        "property test must exercise historical/duplicate replays"
    );
}

#[test]
fn filtered_unrecoverable_block_restores_nearest_same_run_predecessor_as_hidden_anchor() {
    // M4T05S0-001: same Run has seq 10 Message, seq 20 Tool (lost), seq 30 Tool.
    // Under a Tool filter, restore MUST pick seq 10 (nearest same-Run predecessor from the FULL
    // same-Run set) and preserve it as a hidden anchor, never skipping ahead to visible seq 30.
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "previous",
        BlockKind::Message,
        Some("R1"),
        10,
        "prev message",
    ));
    state.apply(mk_upsert(
        "lost",
        BlockKind::Tool,
        Some("R1"),
        20,
        "lost tool",
    ));
    state.apply(mk_upsert(
        "next",
        BlockKind::Tool,
        Some("R1"),
        30,
        "next tool",
    ));
    state.apply(BlockAction::Select("lost".to_owned()));
    state.apply(BlockAction::SetFilter(BlockFilter {
        kinds: Some(vec![BlockKind::Tool]),
        run_id: None,
        text_contains: None,
    }));

    let out = state.apply(BlockAction::MarkUnrecoverable("lost".to_owned()));
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "previous".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert!(state.is_anchor_hidden());
    assert_eq!(state.visible_anchor(), None);
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "lost".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("previous".to_owned()),
        }]
    );

    // Clearing the filter reveals the preserved anchor.
    state.apply(BlockAction::ClearFilter);
    assert!(!state.is_anchor_hidden());
    assert_eq!(
        state.visible_anchor(),
        Some(&Anchor {
            block_id: "previous".to_owned(),
            grapheme_offset: 0,
        })
    );

    // No predecessor exists: fall back to nearest same-Run successor even if filtered out.
    let mut state2 = BlockState::new();
    state2.apply(mk_upsert(
        "lost-first",
        BlockKind::Tool,
        Some("R1"),
        20,
        "lost first",
    ));
    state2.apply(mk_upsert(
        "hidden-next",
        BlockKind::Message,
        Some("R1"),
        25,
        "hidden closer successor",
    ));
    state2.apply(mk_upsert(
        "visible-far",
        BlockKind::Tool,
        Some("R1"),
        40,
        "farther visible successor",
    ));
    state2.apply(BlockAction::Select("lost-first".to_owned()));
    state2.apply(BlockAction::SetFilter(BlockFilter {
        kinds: Some(vec![BlockKind::Tool]),
        run_id: None,
        text_contains: None,
    }));
    let out2 = state2.apply(BlockAction::MarkUnrecoverable("lost-first".to_owned()));
    assert_eq!(
        state2.anchor(),
        Some(&Anchor {
            block_id: "hidden-next".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert!(state2.is_anchor_hidden());
    assert_eq!(
        out2.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "lost-first".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("hidden-next".to_owned()),
        }]
    );
}

#[test]
fn return_leaves_last_entered_action_layer_for_both_search_and_fullscreen_orders() {
    // M4T05S0-002: Return/Esc leaves exactly one layer, the last one entered.
    // Order A: Expand -> Search -> Fullscreen -> Return leaves Fullscreen first, then Search, then Expand.
    let mut a = BlockState::new();
    a.apply(mk_upsert(
        "K",
        BlockKind::Message,
        Some("R1"),
        10,
        "头部X 中间内容 尾部X",
    ));
    a.apply(BlockAction::Select("K".to_owned()));
    a.apply(BlockAction::SetGraphemeOffset(3));
    a.apply(BlockAction::Expand);
    a.apply(BlockAction::Search("X".to_owned()));
    a.apply(BlockAction::Fullscreen);
    a.apply(BlockAction::SetGraphemeOffset(0));
    assert_eq!(
        a.action_layers(),
        &[
            ActionLayer::Expand,
            ActionLayer::Search,
            ActionLayer::Fullscreen
        ]
    );

    a.apply(BlockAction::Return);
    assert_eq!(a.fullscreen_block(), None);
    assert!(a.search().is_some());
    assert!(a.is_expanded("K"));
    assert_eq!(
        a.anchor(),
        Some(&Anchor {
            block_id: "K".to_owned(),
            grapheme_offset: 3,
        })
    );

    a.apply(BlockAction::Return);
    assert!(a.search().is_none());
    assert!(a.is_expanded("K"));

    a.apply(BlockAction::Return);
    assert!(!a.is_expanded("K"));
    assert_eq!(
        a.anchor(),
        Some(&Anchor {
            block_id: "K".to_owned(),
            grapheme_offset: 3,
        })
    );
    assert!(a.action_layers().is_empty());

    // Order B: Expand -> Fullscreen -> Search -> Return leaves Search first (staying in Fullscreen),
    // then Fullscreen (restoring parent anchor), then Expand.
    let mut b = BlockState::new();
    b.apply(mk_upsert(
        "K",
        BlockKind::Message,
        Some("R1"),
        10,
        "头部X 中间内容 尾部X",
    ));
    b.apply(BlockAction::Select("K".to_owned()));
    b.apply(BlockAction::SetGraphemeOffset(3));
    b.apply(BlockAction::Expand);
    b.apply(BlockAction::Fullscreen);
    b.apply(BlockAction::SetGraphemeOffset(0));
    b.apply(BlockAction::Search("X".to_owned()));
    assert_eq!(
        b.action_layers(),
        &[
            ActionLayer::Expand,
            ActionLayer::Fullscreen,
            ActionLayer::Search
        ]
    );

    b.apply(BlockAction::Return);
    assert_eq!(
        b.fullscreen_block(),
        Some("K"),
        "Return must close the more recently entered Search layer while staying in Fullscreen"
    );
    assert!(b.search().is_none());
    assert!(b.is_expanded("K"));
    assert_eq!(b.anchor().map(|x| x.grapheme_offset), Some(0));

    b.apply(BlockAction::Return);
    assert_eq!(b.fullscreen_block(), None);
    assert!(b.is_expanded("K"));
    assert_eq!(
        b.anchor(),
        Some(&Anchor {
            block_id: "K".to_owned(),
            grapheme_offset: 3,
        })
    );

    b.apply(BlockAction::Return);
    assert!(!b.is_expanded("K"));
    assert!(b.action_layers().is_empty());

    // Re-opening Search inside Fullscreen raises Search above Fullscreen so Return closes Search first.
    let mut c = BlockState::new();
    c.apply(mk_upsert(
        "K",
        BlockKind::Message,
        Some("R1"),
        10,
        "头部X 中间内容 尾部X",
    ));
    c.apply(BlockAction::Select("K".to_owned()));
    c.apply(BlockAction::Search("X".to_owned()));
    c.apply(BlockAction::Fullscreen);
    c.apply(BlockAction::Search("中间".to_owned()));
    assert_eq!(
        c.action_layers(),
        &[ActionLayer::Fullscreen, ActionLayer::Search]
    );
    c.apply(BlockAction::Return);
    assert_eq!(c.fullscreen_block(), Some("K"));
    assert!(c.search().is_none());
    c.apply(BlockAction::Return);
    assert_eq!(c.fullscreen_block(), None);
    assert!(c.action_layers().is_empty());
}

#[test]
fn bounded_search_eviction_and_copy_request_fit_cr028_bounds() {
    // M4T05S0-003: descriptor/anchor separate from body; NotLoaded/Evicted never clamp anchor;
    // search runs only over loaded text and returns <= MAX_SEARCH_MATCHES with continuation;
    // copy returns a CopyRequest (block identity + grapheme range) without cloning the body.
    let mut state = BlockState::new();

    // 1. Insert descriptor with NotLoaded body; anchor offset 200 is preserved without clamping.
    state.apply(BlockAction::UpsertBlock {
        descriptor: mk_desc("large", BlockKind::Tool, Some("R1"), 10),
        body: BlockBody::NotLoaded,
    });
    assert_eq!(state.body("large"), Some(&BlockBody::NotLoaded));
    assert_eq!(state.loaded_body("large"), None);
    state.apply(BlockAction::Select("large".to_owned()));
    let out = state.apply(BlockAction::SetGraphemeOffset(200));
    assert!(out.notices.is_empty());
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "large".to_owned(),
            grapheme_offset: 200,
        })
    );

    // Search does not run over NotLoaded body.
    state.apply(BlockAction::Search("X".to_owned()));
    assert!(state.search().is_none());

    // Copy on NotLoaded body emits CopyRequest with open end (reader streams full body).
    let copy_unloaded = state.apply(BlockAction::Copy);
    assert_eq!(
        copy_unloaded.effect,
        BlockEffect::RequestCopy(CopyRequest {
            block_id: "large".to_owned(),
            kind: BlockKind::Tool,
            grapheme_range: GraphemeRange {
                start: 0,
                end: None,
            },
        })
    );

    // 2. Load 150 occurrences of "X " (300 graphemes): anchor at 200 stays intact without clamping.
    let loaded_text = "X ".repeat(150);
    let out = state.apply(BlockAction::LoadBody {
        block_id: "large".to_owned(),
        seq: 10,
        text: loaded_text.clone(),
    });
    assert!(out.notices.is_empty());
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(200));

    // Stale LoadBody for another seq is ignored.
    let stale_load = state.apply(BlockAction::LoadBody {
        block_id: "large".to_owned(),
        seq: 9,
        text: "short".to_owned(),
    });
    assert!(stale_load.notices.is_empty());
    assert_eq!(state.loaded_body("large"), Some(loaded_text.as_str()));
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(200));

    // Copy on loaded body returns exact grapheme range 0..300 without cloning the text.
    let copy_loaded = state.apply(BlockAction::Copy);
    assert_eq!(
        copy_loaded.effect,
        BlockEffect::RequestCopy(CopyRequest {
            block_id: "large".to_owned(),
            kind: BlockKind::Tool,
            grapheme_range: GraphemeRange {
                start: 0,
                end: Some(300),
            },
        })
    );

    // 3. Bounded search: 150 matches returns page 1 of 100 + continuation, then page 2 of 50 + None.
    state.apply(BlockAction::Search("X".to_owned()));
    let page1 = state.search().expect("page 1 search state");
    assert_eq!(page1.matches.len(), MAX_SEARCH_MATCHES);
    assert_eq!(page1.matches.len(), 100);
    assert_eq!(page1.matches[0].byte_offset, 0);
    assert_eq!(page1.matches[99].byte_offset, 198);
    assert_eq!(
        page1.next_cursor,
        Some(SearchContinuation {
            next_byte_offset: 200
        })
    );

    state.apply(BlockAction::ContinueSearch);
    let page2 = state.search().expect("page 2 search state");
    assert_eq!(page2.matches.len(), 50);
    assert_eq!(page2.matches[0].byte_offset, 200);
    assert_eq!(page2.matches[49].byte_offset, 298);
    assert_eq!(page2.next_cursor, None);

    // Exact bound: 100 matches produces 100 matches and no continuation cursor.
    let exact_100 = "X ".repeat(100);
    let exact_page = find_plain_text_matches_page(&exact_100, "X", 0, MAX_SEARCH_MATCHES);
    assert_eq!(exact_page.matches.len(), 100);
    assert_eq!(exact_page.next_cursor, None);

    // Overlapping matches across page boundary (limit=1) preserve every overlap without skipping.
    let mut offsets = Vec::new();
    let mut cursor = Some(SearchContinuation {
        next_byte_offset: 0,
    });
    while let Some(c) = cursor {
        let p = find_plain_text_matches_page("aaaa", "aa", c.next_byte_offset, 1);
        assert!(p.matches.len() <= 1);
        offsets.extend(p.matches.iter().map(|m| m.byte_offset));
        cursor = p.next_cursor;
    }
    assert_eq!(offsets, vec![0, 1, 2]);

    // 4. EvictBody drops loaded text and active search, NEVER clamps anchor 200.
    let evict_out = state.apply(BlockAction::EvictBody("large".to_owned()));
    assert!(evict_out.notices.is_empty());
    assert_eq!(state.body("large"), Some(&BlockBody::Evicted));
    assert!(state.search().is_none());
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "large".to_owned(),
            grapheme_offset: 200,
        })
    );

    // Search does not run on Evicted body.
    state.apply(BlockAction::Search("X".to_owned()));
    assert!(state.search().is_none());

    // Copy on Evicted body still returns a CopyRequest with open end.
    let copy_evicted = state.apply(BlockAction::Copy);
    assert_eq!(
        copy_evicted.effect,
        BlockEffect::RequestCopy(CopyRequest {
            block_id: "large".to_owned(),
            kind: BlockKind::Tool,
            grapheme_range: GraphemeRange {
                start: 0,
                end: None,
            },
        })
    );

    // 5. Loading a genuinely shorter body clamps anchor 200 -> 2 with AnchorClamped notice.
    let short_out = state.apply(BlockAction::LoadBody {
        block_id: "large".to_owned(),
        seq: 10,
        text: "你好e\u{0301}".to_owned(), // 3 graphemes -> last offset 2
    });
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(2));
    assert_eq!(
        short_out.notices,
        vec![Notice::AnchorClamped {
            block_id: "large".to_owned(),
            requested: 200,
            clamped: 2,
        }]
    );

    // Loading a genuinely empty body clamps 2 -> 0 with notice (distinct from Evicted).
    let empty_out = state.apply(BlockAction::LoadBody {
        block_id: "large".to_owned(),
        seq: 10,
        text: String::new(),
    });
    assert_eq!(state.anchor().map(|a| a.grapheme_offset), Some(0));
    assert_eq!(
        empty_out.notices,
        vec![Notice::AnchorClamped {
            block_id: "large".to_owned(),
            requested: 2,
            clamped: 0,
        }]
    );
}

#[test]
fn replaying_older_or_equal_block_version_never_rewinds_body_or_anchor() {
    // M4T05S0-004: UpsertBlock uses event seq as monotonic version and ignores older or equal
    // versions, so replaying a historical sequence never rewinds body text, search, or anchor.
    let mut state = BlockState::new();
    let v10 = mk_upsert("stream", BlockKind::Message, Some("R1"), 10, "中文");
    let other = mk_upsert("other", BlockKind::Tool, Some("R1"), 15, "other block");
    let v20 = mk_upsert(
        "stream",
        BlockKind::Message,
        Some("R1"),
        20,
        "中文e\u{0301}中间内容",
    );
    let v30 = mk_upsert(
        "stream",
        BlockKind::Message,
        Some("R1"),
        30,
        "中文e\u{0301}中间内容末尾X",
    );

    state.apply(v10.clone());
    state.apply(other);
    state.apply(BlockAction::Select("stream".to_owned()));
    state.apply(v20.clone());
    state.apply(v30.clone());
    state.apply(BlockAction::SetGraphemeOffset(7));
    state.apply(BlockAction::Search("X".to_owned()));

    let expected = state.clone();
    let v30_mutated = mk_upsert("stream", BlockKind::Message, Some("R1"), 30, "短");
    let v20_evicted = BlockAction::UpsertBlock {
        descriptor: mk_desc("stream", BlockKind::Message, Some("R1"), 20),
        body: BlockBody::Evicted,
    };
    let v10_not_loaded = BlockAction::UpsertBlock {
        descriptor: mk_desc("stream", BlockKind::Message, Some("R1"), 10),
        body: BlockBody::NotLoaded,
    };

    // Replay a full historical sequence (oldest, middle, oldest again, equal, equal with different body,
    // and stale unloaded/evicted variants).
    for replayed in [
        v10.clone(),
        v20,
        v10,
        v30,
        v30_mutated,
        v20_evicted,
        v10_not_loaded,
    ] {
        let out = state.apply(replayed);
        assert!(out.notices.is_empty());
        assert_eq!(
            state, expected,
            "replaying older or equal block version must be a strict no-op"
        );
    }

    assert_eq!(state.descriptor("stream").map(|d| d.seq), Some(30));
    assert_eq!(
        state.loaded_body("stream"),
        Some("中文e\u{0301}中间内容末尾X")
    );
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "stream".to_owned(),
            grapheme_offset: 7,
        })
    );
    assert_eq!(state.search().map(|s| s.matches.len()), Some(1));

    // A genuinely newer version (seq 40 > 30) with a shorter loaded body DOES apply and clamps.
    let newer_out = state.apply(mk_upsert(
        "stream",
        BlockKind::Message,
        Some("R1"),
        40,
        "中",
    ));
    assert_eq!(state.descriptor("stream").map(|d| d.seq), Some(40));
    assert_eq!(state.loaded_body("stream"), Some("中"));
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "stream".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert_eq!(
        newer_out.notices,
        vec![Notice::AnchorClamped {
            block_id: "stream".to_owned(),
            requested: 7,
            clamped: 0,
        }]
    );
}

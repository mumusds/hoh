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
    assert_eq!(s.current_index(), Some(0));
    assert_eq!(s.next_cursor, None);
    state.apply(BlockAction::NextMatch);
    assert_eq!(state.search().and_then(SearchState::current_index), Some(1));
    // Wrap forward.
    state.apply(BlockAction::NextMatch);
    assert_eq!(state.search().and_then(SearchState::current_index), Some(0));
    // Wrap backward.
    state.apply(BlockAction::PrevMatch);
    assert_eq!(state.search().and_then(SearchState::current_index), Some(1));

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
fn test_012_04_anchor_clamps_to_last_grapheme_with_notice_on_chinese_and_combining_text() {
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
fn test_012_04_anchor_does_not_drift_under_prepends_100_appends_10_resizes_and_duplicate_events() {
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
fn test_012_04_filter_keeps_hidden_anchor_and_unfiltering_restores_it() {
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
fn test_012_04_unrecoverable_block_falls_back_to_prev_else_next_within_same_run_only() {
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
        if let Some(idx) = search.current_index() {
            assert!(idx < search.matches.len());
        } else {
            assert!(search.matches.is_empty());
        }
        // The window is a contiguous run of the full-text oracle containing the current match, its
        // cursor names the first match after it, and the search is bound to the body's version.
        assert_eq!(
            Some(search.seq()),
            state.descriptor(&search.block_id).map(|d| d.seq)
        );
        assert_eq!(search.current.is_some(), search.current_index().is_some());
        let oracle = oracle_matches(body, &search.query);
        let window: Vec<(usize, usize, usize)> = search
            .matches
            .iter()
            .map(|m| (m.byte_offset, m.grapheme_offset, m.byte_in_grapheme))
            .collect();
        match window.first() {
            None => {
                assert!(oracle.is_empty(), "empty window while the text has matches");
                assert_eq!(search.next_cursor, None);
            }
            Some(first) => {
                let at = oracle
                    .iter()
                    .position(|m| m == first)
                    .expect("window start is an oracle match");
                assert_eq!(&oracle[at..at + window.len()], window.as_slice());
                assert_eq!(
                    search.next_cursor.map(|c| c.next_byte_offset),
                    oracle.get(at + window.len()).map(|m| m.0)
                );
            }
        }
    }

    // 5. Reclaimed blocks are remembered within the bound, each id at most once (a block is
    // either live or tombstoned, never both), and none is present again.
    assert!(state.tombstones.len() <= MAX_UNRECOVERABLE_TOMBSTONES);
    let mut tombstoned = std::collections::BTreeSet::new();
    for (id, _) in &state.tombstones {
        assert!(tombstoned.insert(id.as_str()), "duplicate tombstone {id}");
    }
    for (id, _) in &state.tombstones {
        assert!(
            state.descriptor(id).is_none(),
            "tombstoned block {id} is present"
        );
    }

    // 6. Action layer stack has unique layers matching the current anchor's active layers.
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
    let mut total_reclaimed_replays = 0usize;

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
                    // Replaying an older or equal committed event is a strict no-op, for a live
                    // block (the version barrier) and for a reclaimed one (its tombstone) alike
                    // (M4T05S1-002: a vanished block's event is replayed here too, so removing the
                    // tombstone check turns this test red).
                    if !history.is_empty() {
                        let idx = rng.usize(history.len());
                        let (desc, body) = history[idx].clone();
                        let live = state
                            .descriptor(&desc.block_id)
                            .is_some_and(|cur| desc.seq <= cur.seq);
                        let reclaimed = state
                            .tombstones
                            .iter()
                            .any(|(id, seq)| *id == desc.block_id && desc.seq <= *seq);
                        if live || reclaimed {
                            let before = state.clone();
                            let out = state.apply(BlockAction::UpsertBlock {
                                descriptor: desc,
                                body,
                            });
                            assert!(out.notices.is_empty());
                            assert_eq!(state, before);
                            if live {
                                total_stale_replays += 1;
                            } else {
                                total_reclaimed_replays += 1;
                            }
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
                    let before = state.search().and_then(SearchState::current_match).cloned();
                    state.apply(BlockAction::NextMatch);
                    state.apply(BlockAction::PrevMatch);
                    assert_eq!(
                        state.search().and_then(SearchState::current_match),
                        before.as_ref()
                    );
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
    assert!(
        total_reclaimed_replays > 10,
        "property test must exercise replays of reclaimed blocks ({total_reclaimed_replays})"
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

/// Independent oracle for literal search: every match start (overlaps kept) in byte order as
/// `(byte_offset, grapheme_offset, byte offset inside that grapheme cluster)`.
fn oracle_matches(body: &str, query: &str) -> Vec<(usize, usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let starts: Vec<usize> = body.grapheme_indices(true).map(|(i, _)| i).collect();
    body.char_indices()
        .filter(|(i, _)| body[*i..].starts_with(query))
        .map(|(i, _)| {
            let g = starts.partition_point(|s| *s <= i) - 1;
            (i, g, i - starts[g])
        })
        .collect()
}

fn current_byte(state: &BlockState) -> Option<usize> {
    state
        .search()
        .and_then(SearchState::current_match)
        .map(|m| m.byte_offset)
}

fn current_pos(state: &BlockState) -> Option<(usize, usize)> {
    state
        .search()
        .and_then(SearchState::current_match)
        .map(|m| (m.byte_offset, m.grapheme_offset))
}

fn searched_block(body: &str, query: &str) -> BlockState {
    let mut state = BlockState::new();
    state.apply(mk_upsert("b", BlockKind::Tool, Some("R1"), 10, body));
    state.apply(BlockAction::Select("b".to_owned()));
    state.apply(BlockAction::Search(query.to_owned()));
    state
}

#[test]
fn search_next_and_prev_cross_the_match_100_window_boundary() {
    // M4T05S0-101 reproduction: "X " x 150 has 150 matches at bytes 0, 2, ..., 298, more than one
    // bounded window of MAX_SEARCH_MATCHES.
    let body = "X ".repeat(150);

    // n from the 100th match (byte 198) reaches the 101st (byte 200); N returns to 198.
    let mut state = searched_block(&body, "X");
    for _ in 0..99 {
        state.apply(BlockAction::NextMatch);
    }
    assert_eq!(current_byte(&state), Some(198));
    state.apply(BlockAction::NextMatch);
    assert_eq!(
        current_byte(&state),
        Some(200),
        "n must reach the next match beyond the current window instead of wrapping inside it"
    );
    state.apply(BlockAction::PrevMatch);
    assert_eq!(
        current_byte(&state),
        Some(198),
        "N must return to the previous match across the window boundary"
    );
    assert_invariants(&state);

    // Explicit ContinueSearch to the first match of the next window (byte 200), then N reaches
    // byte 198 and n returns to byte 200.
    let mut state = searched_block(&body, "X");
    state.apply(BlockAction::ContinueSearch);
    assert_eq!(current_byte(&state), Some(200));
    state.apply(BlockAction::PrevMatch);
    assert_eq!(
        current_byte(&state),
        Some(198),
        "N after ContinueSearch must reach the preceding match, not wrap to the window end"
    );
    state.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&state), Some(200));
    assert!(state.search().expect("search").matches.len() <= MAX_SEARCH_MATCHES);
    assert_invariants(&state);
}

/// Searches `query` in `body`, then checks that n visits every oracle match exactly once in
/// full-text order and wraps only after the last one, and that N does the same backwards.
fn assert_full_traversal_in_both_directions(body: &str, query: &str) {
    let oracle = oracle_matches(body, query);
    assert!(
        oracle.len() > MAX_SEARCH_MATCHES,
        "fixture for {query:?} must span more than one window ({} matches)",
        oracle.len()
    );
    let expected: Vec<(usize, usize)> = oracle.iter().map(|(b, g, _)| (*b, *g)).collect();
    let mut state = searched_block(body, query);
    let step = |state: &mut BlockState, action: BlockAction| {
        state.apply(action);
        assert!(state.search().expect("search").matches.len() <= MAX_SEARCH_MATCHES);
        current_pos(state).expect("current match")
    };

    // Forward: the search starts at the first match, then n x (len - 1) visits the rest in order.
    let mut forward = vec![current_pos(&state).expect("first match")];
    for _ in 1..expected.len() {
        forward.push(step(&mut state, BlockAction::NextMatch));
    }
    assert_eq!(
        forward, expected,
        "n must visit every match once in full-text order for {query:?}"
    );
    // n after the confirmed last match wraps to the first.
    assert_eq!(step(&mut state, BlockAction::NextMatch), expected[0]);

    // Backward: N from the first match wraps to the confirmed last match, then N x (len - 1)
    // visits every match once in reverse order and wraps again after the first.
    let mut backward = vec![step(&mut state, BlockAction::PrevMatch)];
    for _ in 1..expected.len() {
        backward.push(step(&mut state, BlockAction::PrevMatch));
    }
    let mut reversed = expected.clone();
    reversed.reverse();
    assert_eq!(
        backward, reversed,
        "N must visit every match once in reverse full-text order for {query:?}"
    );
    assert_eq!(
        step(&mut state, BlockAction::PrevMatch),
        expected[expected.len() - 1]
    );
    assert_invariants(&state);
}

#[test]
fn search_traversal_visits_every_match_once_in_order_then_wraps() {
    assert_full_traversal_in_both_directions(&"X ".repeat(150), "X");
}

#[test]
fn search_traversal_crosses_window_boundary_with_chinese_combining_and_zwj_text() {
    let mixed = "中e\u{0301}X".repeat(150);
    for query in ["X", "中", "e\u{0301}", "\u{0301}"] {
        assert_full_traversal_in_both_directions(&mixed, query);
    }
    // Three matches start inside every grapheme cluster, so the window boundary (match 100 / 101)
    // falls inside cluster 33.
    assert_full_traversal_in_both_directions(&"e\u{0301}\u{0301}\u{0301}".repeat(50), "\u{0301}");
    // ZWJ inside emoji clusters and overlapping matches.
    assert_full_traversal_in_both_directions(&"👩\u{200d}🔬中".repeat(120), "\u{200d}");
    assert_full_traversal_in_both_directions(&"aaaa".repeat(40), "aa");
}

#[test]
fn search_refresh_keeps_current_match_after_append_and_same_version_reload() {
    // M4T05S0-102 reproduction: the current match at byte 200 (second window) still exists after
    // one more "X " is appended under a higher seq.
    let mut state = searched_block(&"X ".repeat(150), "X");
    state.apply(BlockAction::ContinueSearch);
    assert_eq!(current_byte(&state), Some(200));
    state.apply(mk_upsert(
        "b",
        BlockKind::Tool,
        Some("R1"),
        20,
        &"X ".repeat(151),
    ));
    assert_eq!(
        current_byte(&state),
        Some(200),
        "appending must keep the unchanged current match"
    );
    assert_invariants(&state);
    state.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&state), Some(202));
    state.apply(BlockAction::PrevMatch);
    state.apply(BlockAction::PrevMatch);
    assert_eq!(current_byte(&state), Some(198));

    // A match inside the first window survives an append, and n then crosses into the next window.
    state.apply(mk_upsert(
        "b",
        BlockKind::Tool,
        Some("R1"),
        30,
        &"X ".repeat(152),
    ));
    assert_eq!(current_byte(&state), Some(198));
    state.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&state), Some(200));

    // Reloading the same version (same seq, same text) twice keeps the match.
    for _ in 0..2 {
        state.apply(BlockAction::LoadBody {
            block_id: "b".to_owned(),
            seq: 30,
            text: "X ".repeat(152),
        });
        assert_eq!(current_byte(&state), Some(200));
        assert_invariants(&state);
    }

    // At the last match, an append makes n continue to the new match instead of wrapping.
    let mut short = searched_block("X X", "X");
    short.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&short), Some(2));
    short.apply(mk_upsert("b", BlockKind::Tool, Some("R1"), 20, "X X X"));
    assert_eq!(current_byte(&short), Some(2));
    short.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&short), Some(4));
    short.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&short), Some(0));

    // A match that starts inside a grapheme cluster (second combining mark of cluster 33, oracle
    // index 100, the first match of the second window) keeps its position across an append.
    let marks = "e\u{0301}\u{0301}\u{0301}".repeat(50);
    let oracle = oracle_matches(&marks, "\u{0301}");
    let mut combining = searched_block(&marks, "\u{0301}");
    for _ in 0..100 {
        combining.apply(BlockAction::NextMatch);
    }
    let at = |k: usize| Some((oracle[k].0, oracle[k].1));
    assert_eq!(current_pos(&combining), at(100));
    assert_eq!(oracle[100].1, 33);
    assert!(oracle[100].2 > 0);
    combining.apply(mk_upsert(
        "b",
        BlockKind::Tool,
        Some("R1"),
        20,
        &format!("{marks}e\u{0301}"),
    ));
    assert_eq!(current_pos(&combining), at(100));
    combining.apply(BlockAction::PrevMatch);
    assert_eq!(current_pos(&combining), at(99));
    combining.apply(BlockAction::NextMatch);
    combining.apply(BlockAction::NextMatch);
    assert_eq!(current_pos(&combining), at(101));
    assert_invariants(&combining);
}

#[test]
fn search_refresh_without_current_match_uses_nearest_following_else_preceding_else_none() {
    let body = "X ".repeat(150);
    let mut state = searched_block(&body, "X");
    state.apply(BlockAction::ContinueSearch);
    assert_eq!(current_byte(&state), Some(200));

    // The match at byte 200 disappears: the nearest following match (byte 202) becomes current,
    // and navigation continues in full-text order around the removed match.
    let mut gone = body.clone();
    gone.replace_range(200..201, "Y");
    state.apply(mk_upsert("b", BlockKind::Tool, Some("R1"), 20, &gone));
    assert_eq!(
        current_byte(&state),
        Some(202),
        "a vanished match must move to the nearest following match, not an old page index"
    );
    assert_invariants(&state);
    state.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&state), Some(204));
    state.apply(BlockAction::PrevMatch);
    state.apply(BlockAction::PrevMatch);
    assert_eq!(current_byte(&state), Some(198));

    // Move to the last match (byte 298), then remove it: no following match remains, so the nearest
    // preceding match (byte 296) becomes current and n wraps to the first match.
    let mut presses = 0;
    while current_byte(&state) != Some(298) {
        state.apply(BlockAction::NextMatch);
        presses += 1;
        assert!(presses <= 150, "never reached the last match");
    }
    let mut tail_gone = gone.clone();
    tail_gone.replace_range(298..299, "Y");
    state.apply(mk_upsert("b", BlockKind::Tool, Some("R1"), 30, &tail_gone));
    assert_eq!(current_byte(&state), Some(296));
    state.apply(BlockAction::NextMatch);
    assert_eq!(current_byte(&state), Some(0));
    assert_invariants(&state);

    // No match remains: the search stays open with no current match and n/N are no-ops.
    state.apply(mk_upsert(
        "b",
        BlockKind::Tool,
        Some("R1"),
        40,
        &"Y ".repeat(150),
    ));
    let search = state.search().expect("search stays open");
    assert!(search.matches.is_empty());
    assert_eq!(search.next_cursor, None);
    assert_eq!(current_byte(&state), None);
    state.apply(BlockAction::NextMatch);
    state.apply(BlockAction::PrevMatch);
    assert_eq!(current_byte(&state), None);
    assert_invariants(&state);

    // Matches reappear: with no current match the window restarts at the first match.
    state.apply(mk_upsert("b", BlockKind::Tool, Some("R1"), 50, &body));
    assert_eq!(current_byte(&state), Some(0));
    assert_invariants(&state);
}

#[test]
fn search_navigation_and_refresh_follow_full_text_oracle_under_random_sequences() {
    // Model-based check against the independent oracle: n/N move to the adjacent match in
    // full-text order and wrap only at the ends; a refresh keeps the current match's stable
    // position (grapheme offset, byte inside the cluster) or moves to the nearest following,
    // else nearest preceding, else no match.
    const PIECES: &[&str] = &[
        "X",
        "X",
        " ",
        "中",
        "e\u{0301}",
        "\u{0301}",
        "aa",
        "文X",
        "👩\u{200d}🔬",
        "\n",
    ];
    let queries = ["X", "a", "aa", "\u{0301}", "中", "X "];
    let random_text = |rng: &mut Rng, pieces: usize| -> String {
        (0..pieces)
            .map(|_| PIECES[rng.usize(PIECES.len())])
            .collect()
    };
    let mut multi_window_seeds = 0;
    let mut refreshes = 0;
    for seed in 1..=60u64 {
        let mut rng = Rng(seed);
        let query = queries[rng.usize(queries.len())];
        let first_len = 50 + rng.usize(450);
        let mut body = random_text(&mut rng, first_len);
        let mut seq = 10;
        let mut state = searched_block(&body, query);
        let mut oracle = oracle_matches(&body, query);
        let mut cur: Option<usize> = (!oracle.is_empty()).then_some(0);
        if oracle.len() > MAX_SEARCH_MATCHES {
            multi_window_seeds += 1;
        }
        for step in 0..150 {
            match rng.usize(10) {
                0..=3 => {
                    state.apply(BlockAction::NextMatch);
                    cur = cur.map(|k| (k + 1) % oracle.len());
                }
                4..=6 => {
                    state.apply(BlockAction::PrevMatch);
                    cur = cur.map(|k| (k + oracle.len() - 1) % oracle.len());
                }
                7 => {
                    let cursor = state.search().expect("search").next_cursor;
                    state.apply(BlockAction::ContinueSearch);
                    if let Some(c) = cursor {
                        cur = oracle.iter().position(|m| m.0 == c.next_byte_offset);
                        assert!(cur.is_some(), "cursor must point at a match start");
                    }
                }
                choice => {
                    // 8: append; 9: same-version reload or rewrite from a random char boundary.
                    let old_pos = cur.map(|k| (oracle[k].1, oracle[k].2));
                    if choice == 8 {
                        let extra = 1 + rng.usize(3);
                        body.push_str(&random_text(&mut rng, extra));
                    } else if rng.usize(3) == 0 {
                        state.apply(BlockAction::LoadBody {
                            block_id: "b".to_owned(),
                            seq,
                            text: body.clone(),
                        });
                    } else {
                        let boundaries: Vec<usize> = body
                            .char_indices()
                            .map(|(i, _)| i)
                            .chain([body.len()])
                            .collect();
                        let cut = boundaries[rng.usize(boundaries.len())];
                        body.truncate(cut);
                        let extra = rng.usize(200);
                        body.push_str(&random_text(&mut rng, extra));
                    }
                    if choice == 8 || !state.loaded_body("b").is_some_and(|b| b == body) {
                        seq += 1;
                        state.apply(mk_upsert("b", BlockKind::Tool, Some("R1"), seq, &body));
                    }
                    oracle = oracle_matches(&body, query);
                    cur = match old_pos {
                        None => (!oracle.is_empty()).then_some(0),
                        Some(pos) => oracle
                            .iter()
                            .position(|m| (m.1, m.2) >= pos)
                            .or_else(|| oracle.len().checked_sub(1)),
                    };
                    refreshes += 1;
                }
            }
            assert_eq!(
                current_pos(&state),
                cur.map(|k| (oracle[k].0, oracle[k].1)),
                "seed {seed} step {step} query {query:?}: current match diverged from the oracle"
            );
            assert_invariants(&state);
        }
    }
    assert!(
        multi_window_seeds > 5,
        "model test must cover multi-window bodies"
    );
    assert!(refreshes > 100, "model test must exercise refreshes");
}

/// Full enumeration of matches strictly before `end` (the pre-fix scan), keeping the last
/// `limit` of them. The bounded backward window must agree with this on every fixture.
fn oracle_before(body: &str, query: &str, end: usize, limit: usize) -> Vec<SearchMatch> {
    let cap = limit.min(MAX_SEARCH_MATCHES);
    if cap == 0 || query.is_empty() {
        return Vec::new();
    }
    let all = oracle_matches(body, query);
    let filtered: Vec<_> = all.into_iter().filter(|m| m.0 < end).collect();
    let start = filtered.len().saturating_sub(cap);
    filtered[start..]
        .iter()
        .map(
            |(byte_offset, grapheme_offset, byte_in_grapheme)| SearchMatch {
                byte_offset: *byte_offset,
                byte_len: query.len(),
                grapheme_offset: *grapheme_offset,
                byte_in_grapheme: *byte_in_grapheme,
            },
        )
        .collect()
}

#[test]
fn backward_window_work_is_bounded_and_independent_of_prefix() {
    // M4T05S0-201: a backward transition off the first match of a window whose prefix is N,
    // and the same transition at prefix 16N, must examine the same number of bytes on a dense
    // body. The amount is bounded by the window region, not by the prefix. The counter is the
    // bytes the literal search resolves (not wall time).
    let query = "X".repeat(64);
    let n = 4_000; // multiple of the window size, and far past a single window
    assert_eq!(n % MAX_SEARCH_MATCHES, 0);
    let measure = |prefix: usize| -> u64 {
        let body = "X".repeat(prefix + query.len());
        let mut state = searched_block(&body, &query);
        for _ in 0..prefix {
            state.apply(BlockAction::NextMatch);
        }
        assert_eq!(current_byte(&state), Some(prefix));
        assert_eq!(
            state
                .search()
                .expect("search")
                .window()
                .first()
                .map(|m| m.byte_offset),
            Some(prefix),
            "prefix {prefix} must be the first match of its window so PrevMatch fetches the previous one"
        );
        reset_search_bytes_examined();
        state.apply(BlockAction::PrevMatch);
        let examined = search_bytes_examined();
        assert_eq!(
            current_byte(&state),
            Some(prefix - 1),
            "PrevMatch must step to the preceding match"
        );
        assert!(state.search().expect("search").window().len() <= MAX_SEARCH_MATCHES);
        assert_invariants(&state);
        examined
    };
    let w_n = measure(n);
    let w_16 = measure(16 * n);
    assert_eq!(
        w_n,
        w_16,
        "backward transition examined {w_n} bytes at prefix {n} and {w_16} at prefix {}",
        16 * n
    );
    assert!(
        w_n < n as u64,
        "backward transition examined {w_n} bytes, which is not bounded below prefix {n}"
    );
}

#[test]
fn forward_window_work_does_not_scale_with_repetitive_query_length() {
    // The forward window looks at a bounded number of matches. On a repetitive body a per-position
    // cost linear in the query would make a 256-byte needle hundreds of times a 1-byte needle.
    let body = "X".repeat(8_000);
    let measure = |qlen: usize| -> u64 {
        let query = "X".repeat(qlen);
        reset_search_bytes_examined();
        let page = find_plain_text_matches_page(&body, &query, 0, MAX_SEARCH_MATCHES);
        assert_eq!(page.matches.len(), MAX_SEARCH_MATCHES);
        assert!(page.next_cursor.is_some());
        search_bytes_examined()
    };
    let w1 = measure(1);
    let w256 = measure(256);
    assert!(
        w256 < w1.saturating_mul(32),
        "forward window examined {w1} bytes for a 1-byte query and {w256} for a 256-byte query"
    );
}

#[test]
fn backward_window_matches_full_enumeration_on_generated_text() {
    // The bounded backward window matches the old full enumeration: same starts, same order,
    // same grapheme-boundary and overlap rules. Fixtures cover Chinese, combining marks, ZWJ,
    // overlaps, and offsets that fall on window and chunk edges.
    let assert_eq_before = |body: &str, query: &str, end: usize, limit: usize| {
        assert_eq!(
            find_plain_text_matches_before(body, query, end, limit),
            oracle_before(body, query, end, limit),
            "query {query:?} end {end} limit {limit} body {body:?}"
        );
    };

    let fixtures: Vec<(String, String)> = vec![
        (String::new(), "X".to_owned()),
        ("XXXX".to_owned(), String::new()),
        ("X".to_owned(), "XX".to_owned()),
        ("X".repeat(250), "X".to_owned()),
        ("X".repeat(250), "X".repeat(32)),
        ("a".repeat(400), "aa".to_owned()),
        ("中".repeat(180), "中".to_owned()),
        ("中文".repeat(80), "文".to_owned()),
        ("e\u{0301}".repeat(160), "\u{0301}".to_owned()),
        ("e\u{0301}".repeat(160), "e\u{0301}".to_owned()),
        (
            "e\u{0301}\u{0301}\u{0301}".repeat(40),
            "\u{0301}".to_owned(),
        ),
        ("👩\u{200d}🔬中".repeat(50), "\u{200d}".to_owned()),
        ("👩\u{200d}🔬中".repeat(50), "🔬".to_owned()),
        ("aaaX中e\u{0301}aaa".to_owned(), "aa".to_owned()),
        ("abcabcabcabc".to_owned(), "abcab".to_owned()),
        ("aaaaaa".to_owned(), "aaa".to_owned()),
    ];
    for (body, query) in &fixtures {
        let mut ends = vec![0, 1, body.len() / 2, body.len(), body.len() + 3];
        for (i, _) in body.char_indices() {
            ends.push(i);
            ends.push(i + 1); // one past the boundary, including mid-code-unit offsets
        }
        for end in ends {
            for limit in [0usize, 1, 2, 7, 64, 100, 1_000] {
                assert_eq_before(body, query, end, limit);
            }
        }
    }

    let pieces = [
        "X",
        "a",
        "aa",
        "中",
        "文",
        "e\u{0301}",
        "\u{0301}",
        "👩\u{200d}🔬",
        "\n",
        " ",
        "ab",
    ];
    let queries = [
        "X",
        "a",
        "aa",
        "中",
        "\u{0301}",
        "e",
        "e\u{0301}",
        "\u{200d}",
        "ab",
        "X中",
    ];
    for seed in 1..=40u64 {
        let mut rng = Rng(seed);
        let mut body = String::new();
        let count = rng.usize(120);
        for _ in 0..count {
            body.push_str(pieces[rng.usize(pieces.len())]);
        }
        // Repeat a slice so overlaps and chunk edges (powers of two from the end) both occur.
        if !body.is_empty() && rng.usize(2) == 0 {
            let extra = body.chars().take(8).collect::<String>();
            body.push_str(&extra.repeat(rng.usize(6)));
        }
        let query = queries[rng.usize(queries.len())];
        let mut ends = vec![0usize, body.len(), body.len() / 2, 64, 128, 256];
        let chars: Vec<usize> = body.char_indices().map(|(i, _)| i).collect();
        if !chars.is_empty() {
            ends.push(chars[rng.usize(chars.len())]);
            ends.push(chars[chars.len() / 2] + 1);
        }
        for &m in oracle_matches(&body, query).iter().step_by(3).take(8) {
            ends.push(m.0);
            ends.push(m.0 + 1);
        }
        for end in ends {
            for limit in [1usize, 3, 100] {
                assert_eq_before(&body, query, end, limit);
            }
        }
    }
}

#[test]
fn reclaimed_block_stays_out_on_replayed_older_or_equal_event_and_returns_on_newer() {
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "r1-10",
        BlockKind::Message,
        Some("R1"),
        10,
        "前驱",
    ));
    state.apply(mk_upsert(
        "r1-20",
        BlockKind::Tool,
        Some("R1"),
        20,
        "被回收e\u{301}",
    ));
    state.apply(mk_upsert("r1-30", BlockKind::Diff, Some("R1"), 30, "后继"));
    state.apply(BlockAction::Select("r1-20".to_owned()));
    let out = state.apply(BlockAction::MarkUnrecoverable("r1-20".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "r1-20".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("r1-10".to_owned()),
        }]
    );

    // The same committed event, an older one, an unloaded variant and a body load for the reclaimed
    // version never bring the block back.
    let snapshot = state.clone();
    for replayed in [
        mk_upsert("r1-20", BlockKind::Tool, Some("R1"), 20, "被回收e\u{301}"),
        BlockAction::UpsertBlock {
            descriptor: mk_desc("r1-20", BlockKind::Tool, Some("R1"), 20),
            body: BlockBody::NotLoaded,
        },
        mk_upsert("r1-20", BlockKind::Tool, Some("R1"), 12, "更早版本"),
        BlockAction::LoadBody {
            block_id: "r1-20".to_owned(),
            seq: 20,
            text: "被回收e\u{301}".to_owned(),
        },
    ] {
        let out = state.apply(replayed);
        assert!(out.notices.is_empty());
        assert_eq!(state, snapshot, "a reclaimed block must not come back");
    }
    assert_eq!(state.descriptor("r1-20"), None);

    // A strictly newer committed version is a new fact: it is inserted and the anchor stays.
    let out = state.apply(mk_upsert(
        "r1-20",
        BlockKind::Tool,
        Some("R1"),
        21,
        "新版本",
    ));
    assert!(out.notices.is_empty());
    let ids: Vec<&str> = state
        .descriptors()
        .iter()
        .map(|d| d.block_id.as_str())
        .collect();
    assert_eq!(ids, vec!["r1-10", "r1-20", "r1-30"]);
    assert_eq!(state.loaded_body("r1-20"), Some("新版本"));
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "r1-10".to_owned(),
            grapheme_offset: 0,
        })
    );
    assert!(state.tombstones.is_empty());
}

#[test]
fn unrecoverable_tombstones_keep_at_most_1000_and_forget_the_earliest_first() {
    assert_eq!(MAX_UNRECOVERABLE_TOMBSTONES, 1000);
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "keep",
        BlockKind::Message,
        Some("R1"),
        5000,
        "锚点",
    ));
    state.apply(BlockAction::Select("keep".to_owned()));
    for i in 0..1000u64 {
        let id = format!("t-{i:04}");
        state.apply(mk_upsert(&id, BlockKind::Tool, Some("R1"), i + 1, "正文"));
        let out = state.apply(BlockAction::MarkUnrecoverable(id));
        assert!(
            out.notices.is_empty(),
            "a non-anchored block emits no notice"
        );
    }
    // At the limit: 1000 remembered, the first one still blocks its replay.
    assert_eq!(state.tombstones.len(), 1000);
    let mut at_limit = state.clone();
    at_limit.apply(mk_upsert("t-0000", BlockKind::Tool, Some("R1"), 1, "正文"));
    assert_eq!(at_limit.descriptor("t-0000"), None);

    // Limit + 1: the earliest-marked block is forgotten, the rest still block their replays.
    state.apply(mk_upsert(
        "t-1000",
        BlockKind::Tool,
        Some("R1"),
        1001,
        "正文",
    ));
    state.apply(BlockAction::MarkUnrecoverable("t-1000".to_owned()));
    assert_eq!(state.tombstones.len(), 1000);
    state.apply(mk_upsert("t-0001", BlockKind::Tool, Some("R1"), 2, "正文"));
    state.apply(mk_upsert(
        "t-1000",
        BlockKind::Tool,
        Some("R1"),
        1001,
        "正文",
    ));
    assert_eq!(state.descriptor("t-0001"), None);
    assert_eq!(state.descriptor("t-1000"), None);
    state.apply(mk_upsert("t-0000", BlockKind::Tool, Some("R1"), 1, "正文"));
    assert_eq!(
        state.descriptor("t-0000").map(|d| d.seq),
        Some(1),
        "the forgotten tombstone no longer blocks its replay (documented bound)"
    );
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "keep".to_owned(),
            grapheme_offset: 0,
        })
    );
}

// M4T05S1-001: once the bound forgets a block's tombstone, a replay of its event inserts the
// block again with the body that event carries (a committed public body comes back Loaded, a
// reference body comes back NotLoaded); the module doc used to promise "not loaded". Loading it
// fails again and the caller marks it again: a fresh notice when it is anchored, its tombstone
// re-enters at the tail and the next-earliest is forgotten.
#[test]
fn forgotten_tombstone_replay_comes_back_with_the_events_body_and_is_marked_again() {
    let mut state = BlockState::new();
    state.apply(mk_upsert(
        "keep",
        BlockKind::Message,
        Some("R1"),
        5000,
        "锚点",
    ));
    state.apply(BlockAction::Select("keep".to_owned()));
    for i in 0..1002u64 {
        let id = format!("t-{i:04}");
        state.apply(mk_upsert(&id, BlockKind::Tool, Some("R1"), i + 1, "正文"));
        state.apply(BlockAction::MarkUnrecoverable(id));
    }
    // t-0000 and t-0001 are forgotten; t-0002..t-1001 are remembered, the earliest first.
    assert_eq!(state.tombstones.len(), MAX_UNRECOVERABLE_TOMBSTONES);
    assert_eq!(
        state.tombstones.front().map(|(id, _)| id.as_str()),
        Some("t-0002")
    );
    assert_eq!(
        state.tombstones.back().map(|(id, _)| id.as_str()),
        Some("t-1001")
    );

    // A replay of a forgotten event inserts the block with the body the event carries.
    let out = state.apply(mk_upsert(
        "t-0000",
        BlockKind::Tool,
        Some("R1"),
        1,
        "提交的公开正文",
    ));
    assert!(out.notices.is_empty());
    assert_eq!(state.descriptor("t-0000").map(|d| d.seq), Some(1));
    assert_eq!(
        state.body("t-0000"),
        Some(&BlockBody::Loaded("提交的公开正文".to_owned()))
    );
    let out = state.apply(BlockAction::UpsertBlock {
        descriptor: mk_desc("t-0001", BlockKind::Tool, Some("R1"), 2),
        body: BlockBody::NotLoaded,
    });
    assert!(out.notices.is_empty());
    assert_eq!(state.body("t-0001"), Some(&BlockBody::NotLoaded));
    assert!(!state.is_expanded("t-0000"));
    // A replay of a remembered event is still a strict no-op.
    let snapshot = state.clone();
    state.apply(mk_upsert("t-0002", BlockKind::Tool, Some("R1"), 3, "正文"));
    assert_eq!(state, snapshot);

    // The caller loads the returned block again, that fails again, and it marks the block again:
    // a fresh notice (the fallback is the nearest same-Run successor), its tombstone re-enters at
    // the tail and the next-earliest tombstone is forgotten.
    state.apply(BlockAction::Select("t-0000".to_owned()));
    state.apply(BlockAction::SetGraphemeOffset(3));
    let out = state.apply(BlockAction::MarkUnrecoverable("t-0000".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "t-0000".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("t-0001".to_owned()),
        }]
    );
    assert_eq!(state.descriptor("t-0000"), None);
    assert_eq!(state.tombstones.len(), MAX_UNRECOVERABLE_TOMBSTONES);
    assert_eq!(
        state.tombstones.front().map(|(id, _)| id.as_str()),
        Some("t-0003"),
        "marking again forgets the next-earliest tombstone"
    );
    assert_eq!(
        state.tombstones.back().map(|(id, seq)| (id.as_str(), *seq)),
        Some(("t-0000", 1)),
        "the re-marked block re-enters at the tail"
    );
    // The block whose tombstone was just forgotten returns on its replay in turn.
    state.apply(mk_upsert("t-0002", BlockKind::Tool, Some("R1"), 3, "正文"));
    assert_eq!(state.descriptor("t-0002").map(|d| d.seq), Some(3));
    assert_eq!(
        state
            .tombstones
            .iter()
            .filter(|(id, _)| id == "t-0002")
            .count(),
        0
    );

    // Same cycle for the block that came back with a reference body (NotLoaded).
    state.apply(BlockAction::Select("t-0001".to_owned()));
    let out = state.apply(BlockAction::MarkUnrecoverable("t-0001".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "t-0001".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("t-0002".to_owned()),
        }]
    );
    assert_eq!(state.tombstones.len(), MAX_UNRECOVERABLE_TOMBSTONES);
    assert_eq!(
        state.tombstones.front().map(|(id, _)| id.as_str()),
        Some("t-0004")
    );
    assert_eq!(
        state.tombstones.back().map(|(id, seq)| (id.as_str(), *seq)),
        Some(("t-0001", 2))
    );
    assert_invariants(&state);
}

fn anchor_at(block_id: &str, grapheme_offset: usize) -> Option<Anchor> {
    Some(Anchor {
        block_id: block_id.to_owned(),
        grapheme_offset,
    })
}

/// AC-012-04 given/when sequence driven against the pure [`BlockState`] (S1 pure part). The
/// then-clause is only complete once S1 wires this to the TUI App state (M4-T02), so the name
/// carries no TEST-012-04 number. Every expected value is written out by hand.
#[test]
fn test_012_04_pure_sequence_eight_kinds_appends_resizes_filter_and_reclaim() {
    // Third block body: 13 graphemes 工 具 输 出 ： é ạ̀ 中 文 X 结 束 X (last offset 12),
    // 37 bytes; "X" at byte 29 (grapheme 9) and byte 36 (grapheme 12).
    const TOOL_BODY: &str = "工具输出：e\u{301}a\u{300}\u{323}中文X结束X";
    let seeds = [
        ("blk-message", BlockKind::Message, 10),
        ("blk-task", BlockKind::Task, 20),
        ("blk-tool", BlockKind::Tool, 30),
        ("blk-diff", BlockKind::Diff, 40),
        ("blk-test", BlockKind::Test, 50),
        ("blk-evidence", BlockKind::Evidence, 60),
        ("blk-decision", BlockKind::Decision, 70),
        ("blk-handoff", BlockKind::Handoff, 80),
    ];
    let seed_event = |id: &str, kind: BlockKind, seq: u64| {
        let body = if id == "blk-tool" {
            TOOL_BODY.to_owned()
        } else {
            format!("{id}正文中文e\u{301}")
        };
        mk_upsert(id, kind, Some("R1"), seq, &body)
    };
    let mut state = BlockState::new();
    for (id, kind, seq) in seeds {
        assert!(state.apply(seed_event(id, kind, seq)).notices.is_empty());
    }

    // Focus on the third block by keyboard selection from no selection.
    for expected in ["blk-message", "blk-task", "blk-tool"] {
        state.apply(BlockAction::SelectNext);
        assert_eq!(state.anchor().cloned(), anchor_at(expected, 0));
    }
    assert!(
        state
            .apply(BlockAction::SetGraphemeOffset(9))
            .notices
            .is_empty()
    );
    state.apply(BlockAction::Expand);
    assert!(state.is_expanded("blk-tool"));
    assert_eq!(state.action_layers(), &[ActionLayer::Expand]);

    // Prepends (smaller seq), project-level and other-Run blocks around the anchor, a lone Run R3,
    // then 100 appends: the anchor never moves and no notice is emitted.
    let others: [(&str, BlockKind, Option<&str>, u64); 10] = [
        ("proj-01", BlockKind::Message, None, 1),
        ("pre-02", BlockKind::Message, Some("R1"), 2),
        ("r2-03", BlockKind::Test, Some("R2"), 3),
        ("pre-04", BlockKind::Task, Some("R1"), 4),
        ("pre-06", BlockKind::Tool, Some("R1"), 6),
        ("pre-08", BlockKind::Diff, Some("R1"), 8),
        ("r2-25", BlockKind::Evidence, Some("R2"), 25),
        ("proj-28", BlockKind::Decision, None, 28),
        ("r3-only", BlockKind::Handoff, Some("R3"), 300),
        ("r2-301", BlockKind::Task, Some("R2"), 301),
    ];
    let other_event = |id: &str, kind: BlockKind, run: Option<&str>, seq: u64| {
        mk_upsert(id, kind, run, seq, &format!("{id}中文a\u{300}\u{323}"))
    };
    for (id, kind, run, seq) in others {
        let out = state.apply(other_event(id, kind, run, seq));
        assert!(out.notices.is_empty(), "{id}");
        assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 9), "{id}");
    }
    let append_event = |i: u64| {
        mk_upsert(
            &format!("app-{i:03}"),
            BlockKind::ALL[(i % 8) as usize],
            Some("R1"),
            100 + i,
            &format!("追加{i}中文e\u{301}"),
        )
    };
    for i in 0..100u64 {
        let out = state.apply(append_event(i));
        assert!(out.notices.is_empty(), "append {i}");
        assert_eq!(
            state.anchor().cloned(),
            anchor_at("blk-tool", 9),
            "append {i}"
        );
    }
    assert_eq!(state.descriptors().len(), 118);

    // 10 resizes across the layout thresholds keep identity, offset and expansion.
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
        assert_eq!(state.viewport(), Viewport { cols, rows });
        assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 9));
        assert!(state.is_expanded("blk-tool"));
    }

    // Search X: x1 = byte 29 (grapheme 9), n -> x2 = byte 36 (grapheme 12), N -> x1.
    state.apply(BlockAction::Search("X".to_owned()));
    let x1 = SearchMatch {
        byte_offset: 29,
        byte_len: 1,
        grapheme_offset: 9,
        byte_in_grapheme: 0,
    };
    let x2 = SearchMatch {
        byte_offset: 36,
        byte_len: 1,
        grapheme_offset: 12,
        byte_in_grapheme: 0,
    };
    let search = state.search().expect("search is open");
    assert_eq!(search.window(), &[x1.clone(), x2.clone()]);
    assert_eq!(search.current_match(), Some(&x1));
    assert_eq!(
        state.action_layers(),
        &[ActionLayer::Expand, ActionLayer::Search]
    );
    state.apply(BlockAction::NextMatch);
    assert_eq!(
        state.search().and_then(SearchState::current_match),
        Some(&x2)
    );
    state.apply(BlockAction::PrevMatch);
    assert_eq!(
        state.search().and_then(SearchState::current_match),
        Some(&x1)
    );
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 9));

    // Fullscreen, scroll inside it, Return to the parent anchor.
    state.apply(BlockAction::Fullscreen);
    assert_eq!(state.fullscreen_block(), Some("blk-tool"));
    assert_eq!(
        state.action_layers(),
        &[
            ActionLayer::Expand,
            ActionLayer::Search,
            ActionLayer::Fullscreen
        ]
    );
    assert!(
        state
            .apply(BlockAction::SetGraphemeOffset(12))
            .notices
            .is_empty()
    );
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 12));
    assert!(state.apply(BlockAction::Return).notices.is_empty());
    assert_eq!(state.fullscreen_block(), None);
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 9));
    assert_eq!(
        state.action_layers(),
        &[ActionLayer::Expand, ActionLayer::Search]
    );

    // The same committed events repeated (anchored block, a prepend, an append, another Run) are
    // strict no-ops, search included.
    let snapshot = state.clone();
    for repeated in [
        seed_event("blk-tool", BlockKind::Tool, 30),
        other_event("pre-04", BlockKind::Task, Some("R1"), 4),
        append_event(42),
        other_event("r2-25", BlockKind::Evidence, Some("R2"), 25),
    ] {
        assert!(state.apply(repeated).notices.is_empty());
        assert_eq!(state, snapshot);
    }

    // Return leaves search, then expansion; expand/collapse by key keeps the anchor.
    state.apply(BlockAction::Return);
    assert!(state.search().is_none());
    assert_eq!(state.action_layers(), &[ActionLayer::Expand]);
    state.apply(BlockAction::Return);
    assert!(!state.is_expanded("blk-tool"));
    assert_eq!(state.action_layers(), &[] as &[ActionLayer]);
    state.apply(BlockAction::ToggleExpand);
    assert_eq!(state.action_layers(), &[ActionLayer::Expand]);
    state.apply(BlockAction::Collapse);
    assert!(!state.is_expanded("blk-tool"));
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 9));

    // A newer, shorter body (工 具 é, last offset 2) clamps with a notice; the older event replayed
    // afterwards does not rewind it; evict + reload of the same version keeps the clamped anchor.
    let out = state.apply(mk_upsert(
        "blk-tool",
        BlockKind::Tool,
        Some("R1"),
        31,
        "工具e\u{301}",
    ));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorClamped {
            block_id: "blk-tool".to_owned(),
            requested: 9,
            clamped: 2,
        }]
    );
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 2));
    assert!(
        state
            .apply(seed_event("blk-tool", BlockKind::Tool, 30))
            .notices
            .is_empty()
    );
    assert_eq!(state.loaded_body("blk-tool"), Some("工具e\u{301}"));
    assert!(
        state
            .apply(BlockAction::EvictBody("blk-tool".to_owned()))
            .notices
            .is_empty()
    );
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 2));
    let out = state.apply(BlockAction::LoadBody {
        block_id: "blk-tool".to_owned(),
        seq: 31,
        text: "工具e\u{301}".to_owned(),
    });
    assert!(out.notices.is_empty());
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 2));
    let out = state.apply(BlockAction::SetGraphemeOffset(3));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorClamped {
            block_id: "blk-tool".to_owned(),
            requested: 3,
            clamped: 2,
        }]
    );

    // Filter to messages: the anchor stays as a hidden anchor, block actions do not reach it, a
    // prepend and a repeated event under the filter do not move it, clearing the filter returns.
    let messages_only = BlockFilter {
        kinds: Some(vec![BlockKind::Message]),
        run_id: None,
        text_contains: None,
    };
    assert!(
        state
            .apply(BlockAction::SetFilter(messages_only.clone()))
            .notices
            .is_empty()
    );
    assert!(state.is_anchor_hidden());
    assert_eq!(state.visible_anchor(), None);
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 2));
    let visible: Vec<&str> = state
        .visible_descriptors()
        .iter()
        .map(|d| d.block_id.as_str())
        .collect();
    assert_eq!(visible.len(), 16);
    assert_eq!(
        &visible[..4],
        &["proj-01", "pre-02", "blk-message", "app-000"]
    );
    assert_eq!(visible[15], "app-096");
    state.apply(BlockAction::Expand);
    state.apply(BlockAction::Search("X".to_owned()));
    state.apply(BlockAction::Fullscreen);
    assert_eq!(state.apply(BlockAction::Copy).effect, BlockEffect::None);
    assert!(!state.is_expanded("blk-tool"));
    assert!(state.search().is_none());
    assert_eq!(state.fullscreen_block(), None);
    let pre05 = || {
        mk_upsert(
            "pre-05",
            BlockKind::Message,
            Some("R1"),
            5,
            "前插五e\u{301}",
        )
    };
    assert!(state.apply(pre05()).notices.is_empty());
    let snapshot = state.clone();
    assert!(state.apply(pre05()).notices.is_empty());
    assert_eq!(state, snapshot);
    assert_eq!(state.visible_descriptors().len(), 17);
    assert_eq!(state.anchor().cloned(), anchor_at("blk-tool", 2));
    assert!(state.apply(BlockAction::ClearFilter).notices.is_empty());
    assert!(!state.is_anchor_hidden());
    assert_eq!(state.visible_anchor().cloned(), anchor_at("blk-tool", 2));

    // Reclaimed object: explicit notice, nearest same-Run predecessor by seq (blk-task 20), never
    // the closer project-level proj-28 or Run R2 r2-25; replaying its events does not restore it.
    let out = state.apply(BlockAction::MarkUnrecoverable("blk-tool".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "blk-tool".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("blk-task".to_owned()),
        }]
    );
    assert_eq!(state.anchor().cloned(), anchor_at("blk-task", 0));
    for replayed in [
        seed_event("blk-tool", BlockKind::Tool, 30),
        mk_upsert("blk-tool", BlockKind::Tool, Some("R1"), 31, "工具e\u{301}"),
    ] {
        assert!(state.apply(replayed).notices.is_empty());
        assert_eq!(state.descriptor("blk-tool"), None);
        assert_eq!(state.anchor().cloned(), anchor_at("blk-task", 0));
    }

    // Selected block filtered AND reclaimed: the fallback comes from the full same-Run set and is a
    // hidden anchor under the filter; clearing the filter returns to it.
    state.apply(BlockAction::Select("blk-diff".to_owned()));
    state.apply(BlockAction::SetFilter(messages_only));
    assert!(state.is_anchor_hidden());
    let out = state.apply(BlockAction::MarkUnrecoverable("blk-diff".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "blk-diff".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("blk-task".to_owned()),
        }]
    );
    assert_eq!(state.anchor().cloned(), anchor_at("blk-task", 0));
    assert!(state.is_anchor_hidden());
    state.apply(BlockAction::ClearFilter);
    assert_eq!(state.visible_anchor().cloned(), anchor_at("blk-task", 0));

    // No same-Run predecessor (proj-01 at seq 1 is project-level): the successor pre-04, never
    // r2-03 at seq 3.
    state.apply(BlockAction::Select("pre-02".to_owned()));
    let out = state.apply(BlockAction::MarkUnrecoverable("pre-02".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "pre-02".to_owned(),
            lost_run_id: Some("R1".to_owned()),
            fallback_block_id: Some("pre-04".to_owned()),
        }]
    );
    assert_eq!(state.anchor().cloned(), anchor_at("pre-04", 0));

    // The Run has no other block: explicit notice, no selection, never app-099 (R1) or r2-301 (R2).
    state.apply(BlockAction::Select("r3-only".to_owned()));
    state.apply(BlockAction::Expand);
    let out = state.apply(BlockAction::MarkUnrecoverable("r3-only".to_owned()));
    assert_eq!(
        out.notices,
        vec![Notice::AnchorUnrecoverable {
            lost_block_id: "r3-only".to_owned(),
            lost_run_id: Some("R3".to_owned()),
            fallback_block_id: None,
        }]
    );
    assert_eq!(state.anchor(), None);
    assert_eq!(state.fullscreen_block(), None);
    assert_eq!(state.action_layers(), &[] as &[ActionLayer]);
    assert!(
        state
            .apply(other_event("r3-only", BlockKind::Handoff, Some("R3"), 300))
            .notices
            .is_empty()
    );
    assert_eq!(state.descriptor("r3-only"), None);
    assert_eq!(state.anchor(), None);

    // 118 + pre-05 - four reclaimed blocks.
    assert_eq!(state.descriptors().len(), 115);
    assert_invariants(&state);
}

#[test]
fn evict_descriptor_drops_a_non_anchored_block_without_tombstone_and_keeps_the_anchor() {
    let mut state = BlockState::new();
    state.apply(mk_upsert("a", BlockKind::Message, Some("R1"), 10, "甲"));
    state.apply(mk_upsert(
        "b",
        BlockKind::Tool,
        Some("R1"),
        20,
        "乙e\u{301}",
    ));
    state.apply(mk_upsert("c", BlockKind::Diff, Some("R1"), 30, "丙"));
    state.apply(BlockAction::Select("a".to_owned()));
    state.apply(BlockAction::Expand);
    state.apply(BlockAction::Select("b".to_owned()));
    state.apply(BlockAction::SetGraphemeOffset(1));
    state.apply(BlockAction::Expand);
    state.apply(BlockAction::Fullscreen);

    // The anchored block (also fullscreen and expanded) and an unknown id are left alone.
    let snapshot = state.clone();
    for id in ["b", "missing"] {
        let out = state.apply(BlockAction::EvictDescriptor(id.to_owned()));
        assert!(out.notices.is_empty());
        assert_eq!(state, snapshot, "{id}");
    }

    // A non-anchored block loses descriptor, body and expansion; the anchor stays.
    let out = state.apply(BlockAction::EvictDescriptor("a".to_owned()));
    assert!(out.notices.is_empty());
    assert_eq!(state.descriptor("a"), None);
    assert_eq!(state.body("a"), None);
    assert!(!state.is_expanded("a"));
    let ids: Vec<&str> = state
        .descriptors()
        .iter()
        .map(|d| d.block_id.as_str())
        .collect();
    assert_eq!(ids, vec!["b", "c"]);
    assert_eq!(
        state.anchor(),
        Some(&Anchor {
            block_id: "b".to_owned(),
            grapheme_offset: 1,
        })
    );
    assert_eq!(state.fullscreen_block(), Some("b"));
    assert!(state.tombstones.is_empty());

    // Not a tombstone: the same committed event inserts it again, collapsed.
    state.apply(mk_upsert("a", BlockKind::Message, Some("R1"), 10, "甲"));
    assert_eq!(state.descriptor("a").map(|d| d.seq), Some(10));
    assert_eq!(state.loaded_body("a"), Some("甲"));
    assert!(!state.is_expanded("a"));
    assert_invariants(&state);
}

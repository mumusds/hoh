use super::*;
use hoh_core::persistence::BlockRef;
use serde_json::json;

fn block(run: Option<&str>, refs: &[(&str, &str, Option<&str>)]) -> BlockDescriptor {
    BlockDescriptor {
        block_id: "event:P:6:0".into(),
        seq: 6,
        kind: "evidence.recorded".into(),
        run_id: run.map(str::to_owned),
        iteration_id: None,
        role: None,
        attempt_id: None,
        session_id: None,
        // The list row's own identity: a detail that copies it shows these, not the source's.
        spec_id: Some("ROW-SPEC".into()),
        candidate_id: Some("ROW-CANDIDATE".into()),
        role_epoch: None,
        summary: "PASS".into(),
        refs: refs
            .iter()
            .map(|(ref_type, id, sha256)| BlockRef {
                ref_type: (*ref_type).into(),
                id: (*id).into(),
                spec_id: Some("ROW-SPEC".into()),
                candidate_id: Some("ROW-CANDIDATE".into()),
                attempt_id: None,
                sha256: sha256.map(str::to_owned),
            })
            .collect(),
    }
}

fn sources() -> DetailSources {
    DetailSources {
        frontier: Default::default(),
        run: json!({"projection": {
            "ui": {"spec": {"id": "S", "revision": 2, "sha256": "SPEC-SHA"}},
            "trace": {"candidate_id": "C", "requirements": [{"requirement_id": "REQ-1"}],
                "acceptance": [{"ac_id": "AC-1-01", "requirement_id": "REQ-1"},
                    {"ac_id": "AC-2-01", "requirement_id": "REQ-2"}]},
        }}),
        evidence: vec![
            json!({"evidence_id": "E1", "candidate_id": "C", "spec_id": "S",
            "spec_revision": 2, "artifact": {"artifact_id": "A", "sha256": "ART-SHA"},
            "results": [{"ac_id": "AC-1-01"}]}),
        ],
        issues: vec![json!({"issue_id": "I-row", "state": "OPEN"})],
    }
}

fn entry(ref_type: &str, id: &str, fields: [Option<&str>; 3], source: &str) -> DetailEntry {
    let [spec, candidate, hash] = fields.map(|v| v.map(str::to_owned));
    DetailEntry {
        ref_type: ref_type.into(),
        id: id.into(),
        spec,
        candidate,
        hash,
        source: source.into(),
        extra: Vec::new(),
    }
}

#[test]
fn evidence_and_its_requirements_come_from_their_sources_not_the_list_row() {
    let row = block(
        Some("R1"),
        &[("evidence", "E1", None), ("artifact", "A", Some("ROW-SHA"))],
    );
    assert_eq!(
        entries(&row, Some(&sources()), &Facts::default()),
        vec![
            entry(
                "evidence",
                "E1",
                [Some("S@2"), Some("C"), Some("ART-SHA")],
                "GET /v1/runs/R1/evidence"
            ),
            entry(
                "requirement",
                "REQ-1",
                [Some("S@2"), Some("C"), Some("SPEC-SHA")],
                "GET /v1/runs/R1 trace + ui.spec"
            ),
        ],
        "REQ-2 is not one of E1's acceptance rows; artifacts are no detail kind"
    );
}

#[test]
fn issue_and_decision_details_come_from_their_committed_events() {
    let mut facts = Facts::default();
    for event in [
        json!({"seq": 7, "kind": "issue.opened", "payload": {"issue_id": "I1", "candidate_id": "C",
            "fingerprint": "FP"}}),
        json!({"seq": 9, "kind": "issue.opened", "payload": {"issue_id": "I1", "candidate_id": "LATER",
            "fingerprint": "LATER"}}),
        json!({"seq": 8, "kind": "decision.applied", "payload": {"decision_id": "D1"}}),
        json!({"seq": 10, "kind": "issue.resolved", "payload": {"issue_id": "I1"}}),
    ] {
        facts.record(&event);
    }
    let row = block(
        Some("R1"),
        &[
            ("issue", "I1", None),
            ("decision", "D1", None),
            ("issue", "I-row", None),
        ],
    );
    let mut issue = entry(
        "issue",
        "I1",
        [None, Some("C"), Some("FP")],
        "已提交事件 #7 issue.opened",
    );
    issue.extra.push("  issues 接口 无该行".into());
    // Its issues row is the source (S5 fix1, T06S5-R-002); that row names no candidate or fingerprint.
    let mut unseen = entry(
        "issue",
        "I-row",
        [None, None, None],
        "GET /v1/runs/R1/issues",
    );
    unseen.extra.push("  issues 接口 OPEN".into());
    assert_eq!(
        entries(&row, Some(&sources()), &facts),
        vec![
            issue,
            entry(
                "decision",
                "D1",
                [None, None, None],
                "已提交事件 #8 decision.applied"
            ),
            unseen,
        ]
    );
}

#[test]
fn unread_or_missing_sources_are_named_and_never_filled_from_the_row() {
    let row = block(
        Some("R1"),
        &[("evidence", "E9", Some("ROW-SHA")), ("commit", "B", None)],
    );
    assert_eq!(
        entries(&row, None, &Facts::default()),
        vec![
            entry(
                "evidence",
                "E9",
                [None, None, None],
                "GET /v1/runs/R1/evidence 读取中"
            ),
            entry(
                "commit",
                "B",
                [None, None, None],
                "只有 candidate.frozen 给出候选的 commit"
            ),
        ]
    );
    assert_eq!(
        entries(&row, Some(&sources()), &Facts::default())[0],
        entry(
            "evidence",
            "E9",
            [None, None, None],
            "GET /v1/runs/R1/evidence 无该记录"
        )
    );
    assert_eq!(
        lines(&entries(&row, None, &Facts::default())[..1]),
        [
            "evidence E9",
            "  spec unknown",
            "  candidate unknown",
            "  hash unknown",
            "  来源 GET /v1/runs/R1/evidence 读取中",
        ]
    );
}

/// A `candidate.frozen` block at `seq` with the list row's identity and `refs`.
fn frozen_block(seq: i64, refs: &[(&str, &str, Option<&str>)]) -> BlockDescriptor {
    BlockDescriptor {
        block_id: format!("event:P:{seq}:0"),
        seq,
        kind: "candidate.frozen".into(),
        ..block(Some("R1"), refs)
    }
}

fn frozen(seq: i64, payload: serde_json::Value) -> serde_json::Value {
    json!({"seq": seq, "kind": "candidate.frozen", "payload": payload})
}

#[test]
fn commit_detail_comes_from_the_blocks_own_committed_candidate_frozen_event() {
    let mut facts = Facts::default();
    for event in [
        frozen(
            5,
            json!({"candidate_id": "C", "superseded": [], "source_path": "/c", "git_commit": "COMMIT",
                "git_tree": "TREE", "spec_sha256": "SPEC-SHA"}),
        ),
        // Another candidate's later freeze: never the source of block 5's detail.
        frozen(
            9,
            json!({"candidate_id": "C2", "superseded": ["C"], "source_path": "/c2", "git_commit": "COMMIT-2",
                "git_tree": "TREE-2", "spec_sha256": "SPEC-SHA-2"}),
        ),
    ] {
        facts.record(&event);
    }
    let row = frozen_block(5, &[("commit", "COMMIT", None)]);
    assert_eq!(
        entries(&row, Some(&sources()), &facts),
        vec![entry(
            "commit",
            "COMMIT",
            [Some("unknown sha256 SPEC-SHA"), Some("C"), Some("TREE")],
            "已提交事件 #5 candidate.frozen"
        )],
        "the commit detail must equal its own committed candidate.frozen event, not the list row"
    );
    // Not received yet: named, the ref's id kept, nothing else filled.
    assert_eq!(
        entries(&row, Some(&sources()), &Facts::default()),
        vec![entry(
            "commit",
            "COMMIT",
            [None, None, None],
            "未收到该候选的已提交事件"
        )]
    );
}

#[test]
fn an_old_candidate_frozen_event_shows_its_commit_tree_and_spec_unknown() {
    let mut facts = Facts::default();
    for event in [
        // Frozen before the payload named its row's commit (S5D-001): no commit ref, nothing to show.
        frozen(
            5,
            json!({"candidate_id": "C-old", "superseded": [], "source_path": "/c"}),
        ),
        // A commit without tree or spec digest: only what the event names.
        frozen(
            7,
            json!({"candidate_id": "C-mid", "git_commit": "COMMIT-MID"}),
        ),
        frozen(
            9,
            json!({"candidate_id": "C-new", "superseded": ["C-old"], "source_path": "/c2",
                "git_commit": "COMMIT-NEW", "git_tree": "TREE-NEW", "spec_sha256": "SPEC-NEW"}),
        ),
    ] {
        facts.record(&event);
    }
    let old = entries(&frozen_block(5, &[]), Some(&sources()), &facts);
    assert_eq!(
        old,
        vec![entry(
            "commit",
            "unknown",
            [None, Some("C-old"), None],
            "已提交事件 #5 candidate.frozen"
        )],
        "an old event's commit must show unknown, never guessed or filled"
    );
    assert_eq!(
        lines(&old),
        [
            "commit unknown",
            "  spec unknown",
            "  candidate C-old",
            "  hash unknown",
            "  来源 已提交事件 #5 candidate.frozen",
        ]
    );
    assert_eq!(
        entries(
            &frozen_block(7, &[("commit", "COMMIT-MID", None)]),
            Some(&sources()),
            &facts
        ),
        vec![entry(
            "commit",
            "COMMIT-MID",
            [None, Some("C-mid"), None],
            "已提交事件 #7 candidate.frozen"
        )],
        "a field the event lacks must show unknown, never guessed or filled"
    );
}

/// T06S5-R-002: an issue with its `GET /v1/runs/{run}/issues` row takes candidate, fingerprint and
/// state from that row, also when no committed `issue.opened` arrived or when one says otherwise;
/// without a row it falls back to the committed event.
#[test]
fn an_issue_with_its_issues_row_comes_from_the_row_else_from_its_committed_event() {
    let mut with_rows = sources();
    with_rows.issues = vec![
        json!({"issue_id": "I-row", "candidate_id": "C-ROW", "fingerprint": "FP-ROW", "state": "REOPENED"}),
        json!({"issue_id": "I-both", "candidate_id": "C-BOTH", "fingerprint": "FP-BOTH", "state": "RESOLVED"}),
    ];
    let mut facts = Facts::default();
    for event in [
        json!({"seq": 7, "kind": "issue.opened", "payload": {"issue_id": "I-ev", "candidate_id": "C-EV",
            "fingerprint": "FP-EV"}}),
        json!({"seq": 8, "kind": "issue.opened", "payload": {"issue_id": "I-both", "candidate_id": "C-OLD",
            "fingerprint": "FP-OLD"}}),
    ] {
        facts.record(&event);
    }
    let row = block(
        Some("R1"),
        &[
            ("issue", "I-row", None),
            ("issue", "I-both", None),
            ("issue", "I-ev", None),
        ],
    );
    let with_extra = |mut entry: DetailEntry, state: &str| {
        entry.extra.push(format!("  issues 接口 {state}"));
        entry
    };
    assert_eq!(
        entries(&row, Some(&with_rows), &facts),
        vec![
            with_extra(
                entry(
                    "issue",
                    "I-row",
                    [None, Some("C-ROW"), Some("FP-ROW")],
                    "GET /v1/runs/R1/issues"
                ),
                "REOPENED"
            ),
            with_extra(
                entry(
                    "issue",
                    "I-both",
                    [None, Some("C-BOTH"), Some("FP-BOTH")],
                    "GET /v1/runs/R1/issues"
                ),
                "RESOLVED"
            ),
            with_extra(
                entry(
                    "issue",
                    "I-ev",
                    [None, Some("C-EV"), Some("FP-EV")],
                    "已提交事件 #7 issue.opened"
                ),
                "无该行"
            ),
        ],
        "an issue's detail must come from its issues row when the route has one, else from its committed event"
    );
}

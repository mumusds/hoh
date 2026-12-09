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
    let mut unseen = entry(
        "issue",
        "I-row",
        [None, None, None],
        "未收到该 Issue 的已提交事件",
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
                "现有接口不给出候选的 commit"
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

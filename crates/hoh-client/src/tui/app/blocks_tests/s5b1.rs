//! M4-T05 S5b-1: the diff and test blocks of CR-060 in the Workspace (REQ-012; plan section 5.2, slice S5b-1). A
//! frozen candidate is its diff block (`entity:diff:<candidate_id>`), one check execution's evidence gives its evidence
//! block and its test block (`entity:test:<evidence_id>`). The `s5b1_*` names carry no TEST id (lead NAMES ruling).
use super::*;
use crate::tui::app::blocks::{EXPANDED_LINES, Room};

mod fix2;

/// A check's stdout.log: an `X` first and last, Chinese between them.
const OUT: &str = "X 测试输出 stdout\n第二行 X\n";
/// A check's stderr.log.
const ERR: &str = "err X 错误输出\n";
/// The frozen candidate's patch: an `X` in its first and last hunk.
const DIFF: &str =
    "X diff --git a/src/lib.rs b/src/lib.rs\n+pub fn f() { 中 }\n-pub fn f() {}\n X\n";

/// One registered artifact row of an event (`ArtifactRow::json`), text by its registered classification.
fn artifact(id: &str, kind: &str, name: &str, bytes: usize) -> serde_json::Value {
    json!({"artifact_id": id, "sha256": format!("s-{id}"), "path": format!("objects/{id}"), "bytes": bytes,
        "mime": "application/octet-stream", "kind": kind, "name": name, "text_kind": "text"})
}

/// A check execution's `evidence.recorded` (CR-060 decision 1): execution.json, stdout.log, stderr.log and one declared
/// artifact (3 + 1 references).
fn check_evidence(app: &mut App, seq: i64, evidence: &str, out: (&str, usize), err: (&str, usize)) {
    event(
        app,
        seq,
        "evidence.recorded",
        json!({"evidence_id": evidence, "record_id": evidence, "attempt_id": "A-rev", "check_id": "unit",
        "candidate_id": "C1", "kind": "check", "outcome": "PASS",
        "observations": [{"test_id": "TEST-901-01", "status": "PASS"}],
        "artifacts": [
            artifact(&format!("{evidence}-exec"), "execution", "execution.json", 40),
            artifact(out.0, "stdout", "stdout.log", out.1),
            artifact(err.0, "stderr", "stderr.log", err.1),
            artifact(&format!("{evidence}-report"), "artifact", "report.txt", 7),
        ]}),
    );
}

fn room() -> Room {
    Room {
        width: 200,
        rows: EXPANDED_LINES,
    }
}

/// Select `id`, open it (Enter) and answer what it needs.
fn open_block(app: &mut App, id: &str) {
    let mut copied = Vec::new();
    select_by_keys(app, id);
    app.key(key(KeyCode::Enter));
    answer_jobs(app, &mut copied);
    app.poll_blocks();
}

#[test]
fn s5b1_test_block_picks_stdout_else_stderr_when_stdout_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    let before = kept(&app);
    fake.put("out-1", Ok(OUT.as_bytes().to_vec()));
    fake.put("err-1", Ok(ERR.as_bytes().to_vec()));
    fake.put("out-2", Ok(Vec::new()));
    fake.put("err-2", Ok(ERR.as_bytes().to_vec()));
    fake.put("out-3", Ok(Vec::new()));
    fake.put("err-3", Ok(Vec::new()));
    check_evidence(
        &mut app,
        5,
        "E1",
        ("out-1", OUT.len()),
        ("err-1", ERR.len()),
    );
    check_evidence(&mut app, 6, "E2", ("out-2", 0), ("err-2", ERR.len()));
    check_evidence(&mut app, 7, "E3", ("out-3", 0), ("err-3", 0));
    // Each check row gives its evidence block and, on its own line under it, its test block.
    assert_eq!(
        app.block_view_ids(),
        [
            "event:p1:5:0",
            "entity:test:E1",
            "event:p1:6:0",
            "entity:test:E2",
            "event:p1:7:0",
            "entity:test:E3"
        ]
        .map(str::to_owned)
        .to_vec(),
        "a check's evidence row gives an evidence and a test block"
    );
    assert_eq!(app.blocks.kind("entity:test:E1"), Some(BlockKind::Test));
    assert_eq!(app.blocks.kind("event:p1:5:0"), Some(BlockKind::Evidence));
    // stdout.log is the body while it has bytes: never stderr, never the two concatenated.
    open_block(&mut app, "entity:test:E1");
    assert_eq!(
        app.blocks.loaded_body("entity:test:E1"),
        Some(OUT),
        "the body is stdout.log alone"
    );
    let rows = app.blocks.rows("entity:test:E1", room());
    let shown = rows.join("\n");
    assert!(
        rows.iter().any(|r| r.contains("正文 stdout.log")),
        "the header names the body's file:\n{shown}"
    );
    assert!(
        !rows.iter().any(|r| r.contains("正文 stderr.log")),
        "{shown}"
    );
    // 3 + N references: execution.json, stdout.log, stderr.log and the one declared artifact, never a fixed count.
    let refs: Vec<&String> = rows.iter().filter(|r| r.contains("引用 ")).collect();
    assert_eq!(refs.len(), 4, "3 + N references:\n{shown}");
    for name in ["execution.json", "stdout.log", "stderr.log", "report.txt"] {
        assert!(
            refs.iter().any(|r| r.contains(name)),
            "{name} is referenced:\n{shown}"
        );
    }
    assert!(
        rows.iter()
            .any(|r| r.contains("evidence E1") && r.contains("candidate C1")),
        "the evidence and its candidate:\n{shown}"
    );
    assert!(shown.contains("TEST-901-01"), "the TEST id:\n{shown}");
    // A copy exports stdout.log's one object, never both.
    app.key(key(KeyCode::Char('y')));
    let mut copied = Vec::new();
    answer_jobs(&mut app, &mut copied);
    assert_eq!(
        copied,
        [("entity:test:E1".to_owned(), "out-1".to_owned())],
        "the copy is the body's one object"
    );
    // stdout.log is 0 bytes and stderr.log is not: stderr.log is the body, and the header says so.
    open_block(&mut app, "entity:test:E2");
    assert_eq!(app.blocks.loaded_body("entity:test:E2"), Some(ERR));
    let rows = app.blocks.rows("entity:test:E2", room());
    assert!(
        rows.iter().any(|r| r.contains("正文 stderr.log")),
        "the header names stderr.log:\n{}",
        rows.join("\n")
    );
    // Both empty: stdout.log stays the body, empty, never stderr's absence as a success of another file.
    open_block(&mut app, "entity:test:E3");
    assert_eq!(app.blocks.loaded_body("entity:test:E3"), Some(""));
    let rows = app.blocks.rows("entity:test:E3", room());
    assert!(
        rows.iter().any(|r| r.contains("正文 stdout.log")),
        "{}",
        rows.join("\n")
    );
    assert!(app.take_requests().is_empty(), "no command");
    assert_eq!(kept(&app), before, "the draft and the anchors stay");
}

#[test]
fn s5b1_diff_block_shows_reason_when_null_and_unrecorded_for_legacy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    let before = kept(&app);
    fake.put("a-diff", Ok(DIFF.as_bytes().to_vec()));
    let mut diff_row = artifact("a-diff", "candidate_diff", "candidate.diff", DIFF.len());
    diff_row["mime"] = json!("text/x-diff");
    event(
        &mut app,
        3,
        "candidate.frozen",
        json!({"candidate_id": "C1", "git_commit": "c1", "git_tree": "t1", "diff_base": "b0",
            "diff_stats": {"files_changed": 1, "insertions": 1, "deletions": 1}, "artifacts": [diff_row]}),
    );
    let reasons = ["no_base", "storage_low_space", "git_failed"];
    for (i, reason) in reasons.iter().enumerate() {
        event(
            &mut app,
            4 + i as i64,
            "candidate.frozen",
            json!({"candidate_id": format!("C-{reason}"), "git_commit": "c", "diff_base": null,
                "diff_stats": null, "artifacts": [], "diff": null, "diff_reason": reason}),
        );
    }
    // A historical event from before CR-060: no diff field at all.
    event(
        &mut app,
        9,
        "candidate.frozen",
        json!({"candidate_id": "C-old", "git_commit": "c0", "git_tree": "t0"}),
    );
    let ids = [
        "entity:diff:C1",
        "entity:diff:C-no_base",
        "entity:diff:C-storage_low_space",
        "entity:diff:C-git_failed",
        "entity:diff:C-old",
    ];
    assert_eq!(app.block_view_ids(), ids.map(str::to_owned).to_vec());
    for id in ids {
        assert_eq!(app.blocks.kind(id), Some(BlockKind::Diff), "{id}");
    }
    // The stored patch is the body, read by Range; its stats are named.
    open_block(&mut app, "entity:diff:C1");
    assert_eq!(app.blocks.loaded_body("entity:diff:C1"), Some(DIFF));
    let shown = app.blocks.rows("entity:diff:C1", room()).join("\n");
    assert!(shown.contains("+1") && shown.contains("-1"), "{shown}");
    // A diff that could not be stored states its reason in the block: never an empty body shown as the diff.
    for reason in reasons {
        let id = format!("entity:diff:C-{reason}");
        open_block(&mut app, &id);
        let shown = app.blocks.rows(&id, room()).join("\n");
        assert!(
            shown.contains(reason),
            "{id} names its diff_reason:\n{shown}"
        );
        assert!(!shown.contains("（正文为空）"), "{id}:\n{shown}");
        // Copy has nothing to export: refused in the block, no job.
        app.key(key(KeyCode::Char('y')));
        assert!(app.blocks.take_jobs().is_empty(), "{id}: no copy job");
        let shown = app.blocks.rows(&id, room()).join("\n");
        assert!(shown.contains("复制被拒绝"), "{id}:\n{shown}");
    }
    // The historical event says the diff was not recorded for this candidate.
    open_block(&mut app, "entity:diff:C-old");
    let shown = app.blocks.rows("entity:diff:C-old", room()).join("\n");
    assert!(shown.contains("未记录差异"), "{shown}");
    assert!(!shown.contains("（正文为空）"), "{shown}");
    assert!(app.take_requests().is_empty(), "no command");
    assert_eq!(kept(&app), before);
}

#[test]
fn s5b1_low7_r107_failed_diff_and_test_blocks_keep_their_error_view_when_not_selected() {
    // LOW7-R-107 (REQ-012 failure_modes): a block whose own read failed is shown in that block with its code and
    // retry/return, whether or not it is the selected one; it never vanishes silently.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put(
        "a-diff",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (missing_file)",
        )),
    );
    fake.put(
        "out-1",
        Err(failure(
            ReaderErrorKind::Unreadable,
            "HTTP 503 ARTIFACT_UNREADABLE (permission)",
        )),
    );
    let mut diff_row = artifact("a-diff", "candidate_diff", "candidate.diff", DIFF.len());
    diff_row["mime"] = json!("text/x-diff");
    event(
        &mut app,
        3,
        "candidate.frozen",
        json!({"candidate_id": "C1", "diff_base": "b0",
            "diff_stats": {"files_changed": 1, "insertions": 1, "deletions": 1}, "artifacts": [diff_row]}),
    );
    check_evidence(
        &mut app,
        4,
        "E1",
        ("out-1", OUT.len()),
        ("err-1", ERR.len()),
    );
    event(
        &mut app,
        5,
        "decision.applied",
        json!({"decision_id": "D1", "summary": "X 决定 X"}),
    );
    for id in ["entity:diff:C1", "entity:test:E1"] {
        open_block(&mut app, id);
        app.key(key(KeyCode::Char(' ')));
    }
    select_by_keys(&mut app, "event:p1:5:0");
    let shown = draw(&app, 160, 40).join("\n");
    for label in ["404 ARTIFACT_NOT_FOUND", "503 ARTIFACT_UNREADABLE"] {
        assert!(
            shown.contains(&format!("读取失败 {label}")),
            "{label}: the unselected failed block keeps its error marker:\n{shown}"
        );
    }
    assert!(app.blocks.knows("entity:diff:C1") && app.blocks.knows("entity:test:E1"));
    // Each is retried in place once its fault is gone.
    fake.put("a-diff", Ok(DIFF.as_bytes().to_vec()));
    fake.put("out-1", Ok(OUT.as_bytes().to_vec()));
    open_block(&mut app, "entity:diff:C1");
    assert_eq!(app.blocks.loaded_body("entity:diff:C1"), Some(DIFF));
    open_block(&mut app, "entity:test:E1");
    assert_eq!(app.blocks.loaded_body("entity:test:E1"), Some(OUT));
    assert!(app.take_requests().is_empty());
}

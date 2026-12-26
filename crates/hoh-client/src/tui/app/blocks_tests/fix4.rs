//! M4-T05 S5a fix round 4: S5AF3-R-100/101/201 and the isolated RV-M04-overlap negative.
//! Scripted hosts and product block/UI state; self-tests, not live acceptance.
use super::fix2::{Host, PART, ROOM, add, part, sha};
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use crate::tui::app::blocks::{Blocks, CopySource};
use crate::tui::app::{BodyBlock, Input};

const CANCELLED: &str = "复制已取消：块已更新，请重新复制";

fn task(seq: i64, id: &str) -> serde_json::Value {
    json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "task.moved", "payload": {"task_id": id}})
}

fn row(text: &str) -> Result<(Vec<Piece>, Vec<String>), ReaderError> {
    Ok((
        vec![Piece::Text {
            offset: 0,
            text: text.to_owned(),
        }],
        Vec::new(),
    ))
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("t05s5af4-")
        .tempdir()
        .expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    dir
}

fn export(dir: &std::path::Path, host: &dyn SegmentFetch, job: &Job) -> Vec<String> {
    let Job::Copy { source, .. } = job else {
        panic!("a copy job: {job:?}");
    };
    super::super::blocks::run_copy(dir, host, hoh_core::spawn::Direct::shared(), source)
}

fn exported(lines: &[String]) -> Option<Vec<u8>> {
    lines
        .iter()
        .find_map(|l| l.strip_prefix("copied to file "))
        .map(|path| std::fs::read(path).expect("the export file"))
}

#[test]
fn s5a_fix4_r100_expanded_task_at_full_budget_does_not_resolve_forever() {
    // Codex rv3_p01: T is expanded as well as copied; its resolved row is trimmed while A fills the bound.
    let host = Arc::new(Host::default());
    let text = "task T public row";
    host.row("T", text);
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &task(1, "T"));
    blocks.select("entity:task:T");
    blocks.open();
    blocks.copy();
    let mut jobs = blocks.take_jobs();
    assert!(matches!(&jobs[..], [Job::Resolve { .. }]));
    let body = "a".repeat(PART);
    for i in 0..256i64 {
        add(
            &mut blocks,
            &host,
            &part(i + 2, Some("R"), "A", (i as u64) * PART as u64, &body),
        );
    }
    blocks.select("A");
    blocks.open();
    blocks.poll();
    assert_eq!(
        blocks.loaded_body("A").map(str::len),
        Some(MAX_CACHED_BODY_BYTES)
    );
    let dir = project();
    let (mut resolutions, mut copies) = (0, 0);
    for _ in 0..32 {
        for job in std::mem::take(&mut jobs) {
            match &job {
                Job::Resolve { .. } => {
                    resolutions += 1;
                    blocks.done(job.resolved(row(text)));
                }
                Job::Copy { .. } => {
                    copies += 1;
                    let lines = export(dir.path(), host.as_ref(), &job);
                    assert_eq!(exported(&lines).as_deref(), Some(text.as_bytes()));
                    blocks.done(job.copied(lines));
                }
            }
        }
        blocks.poll();
        jobs = blocks.take_jobs();
        if jobs.is_empty() {
            break;
        }
    }
    assert_eq!(copies, 1, "the copy completes even while the display waits");
    assert!(
        resolutions <= 2,
        "one answer must not recursively resolve T at an unchanged full budget: {resolutions}"
    );
    assert!(
        jobs.is_empty(),
        "no resolution remains once the host has answered: {jobs:?}"
    );
    assert_eq!(blocks.copy_records(), 0);
    assert!(
        blocks
            .rows("entity:task:T", ROOM)
            .join("\n")
            .contains("没有空间读取正文")
    );
    for _ in 0..32 {
        blocks.poll();
        assert!(
            blocks.take_jobs().is_empty(),
            "polling does not retry a budget-blocked resolution"
        );
    }
    // Selection changes the eviction priority: the waiting, expanded task may now load.
    blocks.select("entity:task:T");
    blocks.poll();
    let resumed = blocks.take_jobs();
    assert!(matches!(&resumed[..], [Job::Resolve { tag, .. }] if tag.block_id == "entity:task:T"));
    blocks.done(resumed[0].resolved(row(text)));
    blocks.poll();
    assert_eq!(blocks.loaded_body("entity:task:T"), Some(text));
    assert!(blocks.take_jobs().is_empty());
    assert_eq!(blocks.copy_check(), Ok(()));
}

#[test]
fn s5a_fix4_r101_running_copy_update_ends_visibly_before_receipt() {
    // Codex rv3_p02, extended to prove both old-slot release and new-record/receipt isolation.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &part(1, Some("R"), "M", 0, "old"));
    blocks.select("M");
    blocks.copy();
    let old = blocks.take_jobs();
    assert!(matches!(&old[..], [Job::Copy { tag, .. }] if tag.seq == 1));
    add(&mut blocks, &host, &part(2, Some("R"), "M", 3, "new"));
    assert!(
        blocks.rows("M", ROOM).join("\n").contains(CANCELLED),
        "C2 ends the Running record visibly at the update"
    );
    assert_eq!(
        blocks.copy_records(),
        0,
        "the old job holds a slot, not the current copy record"
    );
    blocks.copy();
    let fresh = blocks.take_jobs();
    assert!(
        matches!(&fresh[..], [Job::Copy {tag, ..}] if tag.seq == 2),
        "new y uses the free second slot: {fresh:?}"
    );
    // A third job must wait while both old and fresh jobs are out.
    add(&mut blocks, &host, &part(3, Some("R"), "N", 0, "next"));
    blocks.select("N");
    blocks.copy();
    assert!(
        blocks.take_jobs().is_empty(),
        "the old Running job still owns its slot"
    );
    blocks.done(old[0].copied(vec!["old receipt".to_owned()]));
    assert_eq!(
        blocks.copy_records(),
        2,
        "old receipt must not remove the fresh M or queued N record"
    );
    assert!(!blocks.rows("M", ROOM).join("\n").contains("old receipt"));
    let next = blocks.take_jobs();
    assert!(
        matches!(&next[..], [Job::Copy {tag, ..}] if tag.block_id == "N"),
        "old receipt frees exactly its own slot: {next:?}"
    );
    let dir = project();
    let lines = export(dir.path(), host.as_ref(), &fresh[0]);
    assert_eq!(exported(&lines).as_deref(), Some(&b"oldnew"[..]));
    blocks.done(fresh[0].copied(lines));
    assert!(blocks.rows("M", ROOM).join("\n").contains("copied to file"));
    assert!(!blocks.rows("M", ROOM).join("\n").contains("old receipt"));
    blocks.done(next[0].copied(vec!["next receipt".to_owned()]));
    assert_eq!(blocks.copy_records(), 0);
    assert_eq!(blocks.copy_check(), Ok(()));
    assert!(blocks.take_jobs().is_empty());
}

#[test]
fn s5a_fix4_rv_m04_only_overlapping_offsets_refuse_an_otherwise_readable_copy() {
    // Both references re-read valid matching events. Length, hash and emitted byte count are valid; ONLY the
    // offset 2 (expected 3) is wrong. Removing the overlap guard would publish "abcdef" successfully.
    let host = Host::default();
    host.post(&part(1, Some("R"), "M", 0, "abc"));
    host.post(&part(2, Some("R"), "M", 2, "def"));
    let piece = |offset, text: &str, seq| {
        Piece::Inline(InlineRef {
            offset,
            len: text.len() as u64,
            sha256: sha(text),
            source: Source::Part {
                run_id: Some("R".to_owned()),
                seq,
            },
        })
    };
    let source = CopySource::new("M", vec![piece(0, "abc", 1), piece(2, "def", 2)], 6);
    let dir = project();
    let lines = super::super::blocks::run_copy(
        dir.path(),
        &host,
        hoh_core::spawn::Direct::shared(),
        &source,
    );
    assert!(
        exported(&lines).is_none(),
        "overlap cannot publish an export: {lines:?}"
    );
    assert!(
        lines
            .join("\n")
            .contains("not contiguous at offset 3 (got 2)"),
        "the refusal is specifically the overlap: {lines:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path().join(".hoh/exports"))
            .expect("exports")
            .count(),
        0
    );
}

fn missing_evidence(app: &mut App, fake: &Fake, seq: i64) {
    fake.put(
        "art-e1",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
        )),
    );
    event(
        app,
        seq,
        "evidence.recorded",
        json!({"evidence_id": "E1", "check_id": "unit", "outcome": "PASS",
        "artifacts": [{"artifact_id": "art-e1", "sha256": "s-e1", "path": "report.txt",
            "bytes": EVIDENCE.len(), "mime": "text/plain", "kind": "report", "name": "report.txt"}]}),
    );
}

fn reclaim(app: &mut App, seq: i64) {
    let _ = draw(app, 120, 50);
    select_by_keys(app, &format!("event:p1:{seq}:0"));
    let _ = draw(app, 120, 50);
    app.key(key(KeyCode::Enter));
    answer_jobs(app, &mut Vec::new());
    app.poll_blocks();
    assert_eq!(selected(app), None, "no fallback block");
}

fn pinned(app: &App) -> Vec<String> {
    app.body_blocks(false)
        .iter()
        .filter_map(|b| match b {
            BodyBlock::Pinned(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn s5a_fix4_r201_unplaced_notice_and_pinned_refusal_stay_visible_at_every_scroll() {
    // agy rv3_p05 Part A: neither pinned line can hide the other; the draft is untouched.
    let dir = project();
    let (mut app, fake) = workspace(dir.path());
    missing_evidence(&mut app, &fake, 5);
    for k in 0..80 {
        event(
            &mut app,
            100 + k,
            "attempt.moved",
            json!({"attempt_id": "A1", "to": "RUNNING"}),
        );
    }
    app.paste("hello");
    app.key(key(KeyCode::Enter));
    let reqs = app.take_held_requests();
    assert_eq!(reqs.len(), 1);
    app.settle(
        &reqs[0].0,
        super::super::Fact::Failed {
            line: "DB_FULL: submission refused".to_owned(),
        },
    );
    let refusal = app.refusal_line().expect("pinned refusal").to_owned();
    let draft = app.editor.text().to_owned();
    reclaim(&mut app, 5);
    for scroll in 0..=120 {
        app.body_scroll = scroll;
        let shown = draw(&app, 120, 50).join("\n");
        assert!(
            shown.contains(&refusal),
            "pinned refusal at scroll {scroll}"
        );
        assert!(
            shown.contains("已不可恢复") && shown.contains("已选 无"),
            "unplaced notice at scroll {scroll}:\n{shown}"
        );
    }
    assert_eq!(app.editor.text(), draft);
    let rows = pinned(&app);
    assert!(rows.iter().any(|r| r == &refusal));
    assert!(rows.iter().any(|r| r.contains("已不可恢复")));
    // A later unplaced notice replaces just this row, preserving the refusal.
    missing_evidence(&mut app, &fake, 201);
    reclaim(&mut app, 201);
    let rows = pinned(&app);
    assert_eq!(rows.iter().filter(|r| r.contains("已不可恢复")).count(), 1);
    assert!(rows.iter().any(|r| r.contains("event:p1:201:0")));
    assert!(rows.iter().any(|r| r == &refusal));
    // The next host-bound submit clears it; old transcript history is allowed to remain.
    app.submit_pending("next".to_owned());
    assert!(!pinned(&app).iter().any(|r| r.contains("已不可恢复")));
}

#[test]
fn s5a_fix4_r201_unplaced_notice_preserves_the_active_over_limit_hint() {
    // agy rv3_p05 Part B: a block notice is not a local input hint.
    for reset in ["attach", "reconnect"] {
        let dir = project();
        let (mut app, fake) = workspace(dir.path());
        missing_evidence(&mut app, &fake, 5);
        for k in 0..80 {
            event(
                &mut app,
                100 + k,
                "attempt.moved",
                json!({"attempt_id": "A1", "to": "RUNNING"}),
            );
        }
        app.dispatch(Input::PasteRefused(
            crate::input_model::multiline::InputTooLarge,
        ));
        let hint = crate::input_model::multiline::InputTooLarge.message();
        assert!(draw(&app, 120, 50).join("\n").contains(hint));
        reclaim(&mut app, 5);
        for scroll in [0, 40, 80, 120] {
            app.body_scroll = scroll;
            let shown = draw(&app, 120, 50).join("\n");
            assert!(
                shown.contains(hint),
                "active over-limit hint survived: {reset}, {scroll}\n{shown}"
            );
            assert!(shown.contains("已不可恢复"));
        }
        if reset == "attach" {
            app.attach("R2", "RUNNING");
        } else {
            app.reset_blocks();
        }
        assert!(
            !pinned(&app).iter().any(|r| r.contains("已不可恢复")),
            "{reset} clears the pinned block notice"
        );
    }
}

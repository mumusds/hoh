//! The readiness step and reads against a real database (REQ-031 behaviour 5 to 7, docs/adr/ADR-035.md decisions 1, 4
//! and 8). The approved revision, the plan and the specification review report are SQL fixtures here; the product
//! paths that write them are covered by `crates/hoh-app/tests/readiness.rs` and `spec_review.rs`.

use super::*;
use crate::persistence::completion::tests::{R, texts};
use crate::persistence::{Options, Store, selftest};
use std::path::{Path, PathBuf};

/// Project p1, revision 1 (s1): REQ-A with AC-A-01, REQ-B1 required without a criterion, REQ-D degradable without
/// one. Run R RUNNING on s1 with planned tasks TA (REQ-A) and TB (REQ-B1), both READY, and TC (REQ-A) PENDING on TA.
const WORLD: &str = "
INSERT INTO projects(project_id, repo_path, host_epoch, created_at) VALUES ('p1', '/repo', 1, '2026-11-22T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%.64c', '1'), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-22T00:00:00Z');
INSERT INTO requirements(requirement_id, spec_id, title, required_release, release_class) VALUES
  ('REQ-A', 's1', 'a', 1, 'required'), ('REQ-B1', 's1', 'b', 1, 'required'), ('REQ-D', 's1', 'd', 1, 'degradable');
INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES
  ('AC-A-01', 'REQ-A', 's1', json_object('id', 'AC-A-01', 'given', 'g', 'when', 'w', 'then', 't', 'test_id', 'TEST-A-01'), 'unit');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
  ('TA', 'R', 's1', 'READY', 0, 'developer', 1, 1), ('TB', 'R', 's1', 'READY', 0, 'developer', 1, 2),
  ('TC', 'R', 's1', 'PENDING', 0, 'developer', 1, 3);
INSERT INTO task_dependencies(task_id, depends_on) VALUES ('TC', 'TA');
INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES
  ('TA', 'REQ-A', 's1'), ('TB', 'REQ-B1', 's1'), ('TC', 'REQ-A', 's1');
INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
  ('p1', 'ev-plan', 'R', 'plan.imported', json_object('run_id', 'R', 'tasks', json_array(
     json_object('task_id', 'TA', 'paths', json_array('src/a')), json_object('task_id', 'TB', 'paths', json_array('src/b')),
     json_object('task_id', 'TC', 'paths', json_array()))), '2026-11-22T00:00:00Z');
";

/// A CURRENT PASS report of revision `spec` by HoH session `session` (not in `sessions`: no other identity).
fn pass(path: &Path, spec: &str, session: &str) -> R {
    rusqlite::Connection::open(path)?.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
         ('p1', 'ev-pass-' || ?1, 'R', 'spec_review.reported', json_object('review_id', 'rv-' || ?1, 'spec_id', ?1, \
          'spec_revision', 1, 'status', 'PASS', 'state', 'CURRENT', 'reasons', json_array(), 'session_id', ?2, \
          'findings', json_array()), '2026-11-22T00:00:00Z')",
        rusqlite::params![spec, session],
    )?;
    Ok(())
}

fn world(dir: &Path) -> R<(Store, PathBuf)> {
    let path = dir.join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    let store = Store::open(&path, options)?;
    rusqlite::Connection::open(&path)?.execute_batch(WORLD)?;
    Ok((store, path))
}

fn states(path: &Path) -> R<Vec<String>> {
    texts(
        path,
        "SELECT task_id || ' ' || state || ' ' || coalesce(blocked_reason, '-') FROM tasks ORDER BY task_id",
    )
}

/// TEST-031-02's store half: only the task of the requirement without a criterion is BLOCKED(READINESS_NOT_MET), with
/// its reasons and path scope; the run is untouched; a second step writes nothing; once the revision's REQ-B1 has a
/// criterion, the task goes back to READY with task.unblocked.
#[tokio::test]
async fn test_031_02_settle_blocks_only_the_unready_task_and_releases_it() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = world(dir.path())?;
    pass(&path, "s1", "sv")?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(
        states(&path)?,
        ["TA READY -", "TB BLOCKED READINESS_NOT_MET", "TC PENDING -"]
    );
    let blocked: Vec<Value> = texts(
        &path,
        "SELECT payload_json FROM events WHERE kind = 'task.blocked' ORDER BY seq",
    )?
    .iter()
    .map(|t| serde_json::from_str(t))
    .collect::<Result<_, _>>()?;
    assert_eq!(
        blocked,
        [
            json!({"task_id": "TB", "reason": "READINESS_NOT_MET", "spec_revision": 1,
                "details": {"reasons": [{"reason": "missing_ac", "ids": ["REQ-B1"]}], "paths": ["src/b"]}})
        ]
    );
    assert_eq!(
        texts(
            &path,
            "SELECT state || ' ' || blocked_reasons_json FROM runs"
        )?,
        ["RUNNING []"]
    );
    assert!(!store.settle_readiness("R").await?, "nothing more to write");
    rusqlite::Connection::open(&path)?.execute_batch(
        "INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES \
         ('AC-B1-01', 'REQ-B1', 's1', 'then', 'unit');",
    )?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(states(&path)?, ["TA READY -", "TB READY -", "TC PENDING -"]);
    assert_eq!(
        texts(
            &path,
            "SELECT json_extract(payload_json, '$.task_id') || ' ' || json_extract(payload_json, '$.to') \
             FROM events WHERE kind = 'task.unblocked'"
        )?,
        ["TB READY"]
    );
    Ok(())
}

/// Without a usable specification review every planned task is BLOCKED for `spec_review` (decision 8), dependent ones
/// included; the review's PASS releases each to READY or, while it waits for a dependency, PENDING.
#[tokio::test]
async fn a_missing_review_blocks_the_plan_until_its_pass() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = world(dir.path())?;
    rusqlite::Connection::open(&path)?
        .execute_batch("DELETE FROM task_requirements WHERE task_id = 'TB';")?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(
        states(&path)?,
        [
            "TA BLOCKED READINESS_NOT_MET",
            "TB BLOCKED READINESS_NOT_MET",
            "TC BLOCKED READINESS_NOT_MET"
        ]
    );
    let reasons = texts(
        &path,
        "SELECT json_extract(payload_json, '$.details.reasons') FROM events WHERE kind = 'task.blocked' \
         AND json_extract(payload_json, '$.task_id') = 'TA'",
    )?;
    assert_eq!(
        serde_json::from_str::<Value>(&reasons[0])?,
        json!([{"reason": "spec_review", "ids": [], "detail": "missing"}])
    );
    pass(&path, "s1", "sv")?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(states(&path)?, ["TA READY -", "TB READY -", "TC PENDING -"]);
    Ok(())
}

/// REQ-031 behaviour 7 (decision 4): a SPECIFYING run moves to READY with readiness.passed once its readiness passes,
/// not before; runs out of the working states are not looked at.
#[tokio::test]
async fn a_specifying_run_is_ready_only_when_its_readiness_passes() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = world(dir.path())?;
    let conn = rusqlite::Connection::open(&path)?;
    conn.execute_batch(
        "UPDATE runs SET state = 'SPECIFYING'; DELETE FROM task_dependencies; DELETE FROM task_requirements; \
         DELETE FROM tasks; DELETE FROM events WHERE kind = 'plan.imported';",
    )?;
    pass(&path, "s1", "sv")?;
    assert!(!store.settle_readiness("R").await?, "REQ-B1 has no AC");
    assert_eq!(texts(&path, "SELECT state FROM runs")?, ["SPECIFYING"]);
    conn.execute_batch(
        "INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES \
         ('AC-B1-01', 'REQ-B1', 's1', 'then', 'unit');",
    )?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(texts(&path, "SELECT state FROM runs")?, ["READY"]);
    assert_eq!(
        texts(
            &path,
            "SELECT payload_json FROM events WHERE kind = 'readiness.passed'"
        )?
        .iter()
        .map(|t| serde_json::from_str::<Value>(t))
        .collect::<Result<Vec<_>, _>>()?,
        [json!({"run_id": "R", "spec_id": "s1", "spec_revision": 1})]
    );
    assert!(!store.settle_readiness("R").await?);
    conn.execute_batch("UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING';")?;
    assert!(
        !store.settle_readiness("R").await?,
        "a paused run is not looked at"
    );
    Ok(())
}

/// READY-01 (decision 8): a run parked BLOCKED (for TD's question) is looked at by the state it resumes to, and there
/// the step only releases. Without the review nothing changes and no write begins; once the review passes, TA goes back to READY and
/// TC, which waits for TA, to PENDING, while TB (REQ-B1 has no criterion) is not newly BLOCKED and the run is not moved
/// (its pace takes it back). A BLOCKED run that resumes to a state the step does not look at stays out of it.
#[tokio::test]
async fn a_parked_run_has_only_its_ready_tasks_released() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = world(dir.path())?;
    let conn = rusqlite::Connection::open(&path)?;
    // Parked for TD's question (its need_decision anchor), TA and TC held for the missing review.
    conn.execute_batch(
        "UPDATE runs SET state = 'BLOCKED', resume_state = 'RUNNING', blocked_reason = 'NEED_DECISION', \
         blocked_reasons_json = '[\"NEED_DECISION\"]', revision = 4; \
         UPDATE tasks SET state = 'BLOCKED', blocked_reason = 'READINESS_NOT_MET' WHERE task_id IN ('TA', 'TC'); \
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, blocked_reason) \
           VALUES ('TD', 'R', 's1', 'BLOCKED', 0, 'developer', 1, 4, 'NEED_DECISION'); \
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES ('p1', 'ev-q-TD', \
           'R', 'need_decision', json_object('task_id', 'TD', 'reason', 'retries_exhausted'), '2026-11-22T00:00:00Z');",
    )?;
    assert!(
        !store.settle_readiness("R").await?,
        "nothing is ready without the review"
    );
    pass(&path, "s1", "sv")?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(
        states(&path)?,
        [
            "TA READY -",
            "TB READY -",
            "TC PENDING -",
            "TD BLOCKED NEED_DECISION"
        ]
    );
    assert_eq!(
        texts(
            &path,
            "SELECT json_extract(payload_json, '$.task_id') || ' ' || json_extract(payload_json, '$.to') \
             FROM events WHERE kind = 'task.unblocked' ORDER BY seq"
        )?,
        ["TA READY", "TC PENDING"]
    );
    assert_eq!(
        texts(
            &path,
            "SELECT CAST(count(*) AS TEXT) FROM events WHERE kind = 'task.blocked'"
        )?,
        ["0"]
    );
    assert_eq!(
        texts(
            &path,
            "SELECT state || ' ' || resume_state || ' ' || revision || ' ' || blocked_reasons_json FROM runs"
        )?,
        ["BLOCKED RUNNING 4 [\"NEED_DECISION\"]"]
    );
    assert!(!store.settle_readiness("R").await?, "nothing more to write");
    conn.execute_batch(
        "UPDATE runs SET resume_state = 'DISCOVERING'; \
         UPDATE tasks SET state = 'BLOCKED', blocked_reason = 'READINESS_NOT_MET' WHERE task_id = 'TA';",
    )?;
    assert!(
        !store.settle_readiness("R").await?,
        "a run that resumes to DISCOVERING is not looked at"
    );
    assert_eq!(states(&path)?[0], "TA BLOCKED READINESS_NOT_MET");
    Ok(())
}

/// TEST-031-03's store half: a non-blocking open question does not hold readiness and is listed, with its id, text,
/// mark and revision, in the run's projection read.
#[tokio::test]
async fn test_031_03_nonblocking_question_listed_in_the_projection() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = world(dir.path())?;
    rusqlite::Connection::open(&path)?.execute_batch(
        "INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES \
         ('AC-B1-01', 'REQ-B1', 's1', 'then', 'unit');
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
          ('p1', 's1/open_questions', 'R', 'spec.open_questions', json_object('spec_id', 's1', 'spec_revision', 1, 'questions',
            json_array(json_object('id', 'Q-color', 'text', '颜色', 'blocking', json('false'), 'path', 'docs/spec/a.md',
             'line', 13))), '2026-11-22T00:00:00Z');",
    )?;
    pass(&path, "s1", "sv")?;
    let reader = store.reader()?;
    let conn = rusqlite::Connection::open(&path)?;
    assert_eq!(run_readiness(&conn, "R")?, Some(Readiness::Ready));
    assert!(!store.settle_readiness("R").await?, "nothing to block");
    let projection = reader.run_projection("R")?.ok_or("no run")?;
    assert_eq!(
        projection
            .8
            .iter()
            .map(SpecQuestion::json)
            .collect::<Vec<_>>(),
        [json!({"id": "Q-color", "text": "颜色", "blocking": false, "spec_revision": 1})]
    );
    // The same question marked blocking holds every planned task (undecided).
    conn.execute_batch(
        "UPDATE events SET payload_json = json_set(payload_json, '$.questions[0].blocking', json('true')) \
         WHERE kind = 'spec.open_questions';",
    )?;
    assert!(!run_readiness(&conn, "R")?.is_some_and(|r| r.is_ready()));
    assert!(store.settle_readiness("R").await?);
    assert_eq!(
        states(&path)?,
        [
            "TA BLOCKED READINESS_NOT_MET",
            "TB BLOCKED READINESS_NOT_MET",
            "TC BLOCKED READINESS_NOT_MET"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn test_009_02_s7_build_preserves_readiness_block_and_asks_for_mode() -> R {
    let dir = tempfile::Builder::new().prefix("m3t04-build-").tempdir()?;
    let (store, path) = world(dir.path())?;
    let db = Connection::open(&path)?;
    db.execute("UPDATE runs SET mode='BUILD'", [])?;
    // AC-009-02 has no ready product work. Mixed ready/unready work is covered separately by AC-031-02.
    db.execute(
        "UPDATE tasks SET state='ACCEPTED' WHERE task_id IN ('TA','TC')",
        [],
    )?;
    pass(&path, "s1", "independent")?;
    store.settle_readiness("R").await?;
    assert!(states(&path)?.contains(&"TB BLOCKED READINESS_NOT_MET".to_owned()));
    let questions = super::super::questions::open(&db, "R")?;
    assert_eq!(questions.len(), 1);
    assert!(questions[0].text.contains("AUTO") && questions[0].text.contains("PLAN"));
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM tasks WHERE kind='spec_draft'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn test_031_02_s8_content_gap_does_not_stop_ready_or_running_product_work() -> R {
    for mode in ["AUTO", "BUILD"] {
        let dir = tempfile::tempdir()?;
        let (store, path) = world(dir.path())?;
        let db = Connection::open(&path)?;
        db.execute("UPDATE runs SET mode=?1", [mode])?;
        pass(&path, "s1", "independent")?;
        assert!(
            !store.draft_step("R", false).await?,
            "{mode}: ready work must continue"
        );
        store.settle_readiness("R").await?;
        assert!(
            super::super::questions::open(&db, "R")?.is_empty(),
            "{mode}"
        );
        assert_eq!(
            states(&path)?,
            ["TA READY -", "TB BLOCKED READINESS_NOT_MET", "TC PENDING -"]
        );
        db.execute("UPDATE tasks SET state='RUNNING' WHERE task_id='TA'", [])?;
        assert!(
            !store.draft_step("R", false).await?,
            "{mode}: running work must continue"
        );
        assert!(!store.settle_readiness("R").await?);
        assert_eq!(
            texts(
                &path,
                "SELECT state || ' ' || blocked_reasons_json FROM runs"
            )?,
            ["RUNNING []"]
        );
        // Once that work ends, the already-blocked task still triggers the appropriate mode's decision.
        db.execute(
            "UPDATE tasks SET state='ACCEPTED' WHERE task_id IN ('TA','TC')",
            [],
        )?;
        if mode == "AUTO" {
            assert!(store.draft_step("R", false).await?);
        } else {
            assert!(store.settle_readiness("R").await?);
            let questions = super::super::questions::open(&db, "R")?;
            assert_eq!(questions.len(), 1);
            assert_eq!(questions[0].reason.as_deref(), Some("build_readiness"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn low10_ready01_m5_shared_spec_does_not_cross_run_task_boundaries() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = world(dir.path())?;
    let conn = rusqlite::Connection::open(&path)?;
    conn.execute_batch(
        "INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES \
         ('R2', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-22T00:00:00Z'); \
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES \
         ('OTHER', 'R2', 's1', 'PENDING', 0, 'developer', 1, 4); \
         INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES ('OTHER', 'REQ-B1', 's1'); \
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
         ('p1', 'ev-plan-other', 'R2', 'plan.imported', json_object('run_id','R2','tasks',json_array( \
         json_object('task_id','OTHER','paths',json_array('src/other')))), '2026-11-22T00:00:00Z');"
    )?;
    pass(&path, "s1", "sv")?;
    assert!(store.settle_readiness("R").await?);
    assert_eq!(
        states(&path)?,
        [
            "OTHER PENDING -",
            "TA READY -",
            "TB BLOCKED READINESS_NOT_MET",
            "TC PENDING -"
        ]
    );
    assert_eq!(
        texts(
            &path,
            "SELECT CAST(count(*) AS TEXT) FROM events WHERE kind = 'task.blocked' AND run_id = 'R2'"
        )?,
        ["0"]
    );
    // The sibling is genuinely unready; its own readiness step, and only that step, blocks it.
    assert!(store.settle_readiness("R2").await?);
    assert_eq!(states(&path)?[0], "OTHER BLOCKED READINESS_NOT_MET");
    assert_eq!(
        texts(
            &path,
            "SELECT run_id FROM events WHERE kind = 'task.blocked' AND json_extract(payload_json, '$.task_id') = 'OTHER'"
        )?,
        ["R2"]
    );
    Ok(())
}

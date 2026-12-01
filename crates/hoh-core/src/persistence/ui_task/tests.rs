use super::*;
use rusqlite::params;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn cr044_ui_task_phase_does_not_read_future_work_or_rework() -> R {
    let conn = db()?;
    add_task(&conn, "T/phase/noncanonical", "RUNNING", "developer", 1, 0)?;
    add_attempt(&conn, "A-phase", "T/phase/noncanonical", "RUNNING", None)?;
    let rework = add_event(
        &conn,
        "task.rework",
        serde_json::json!({"task_id":"T/phase/noncanonical"}),
    )?;
    let review = add_event(
        &conn,
        "spec_review.opened",
        serde_json::json!({"task_id":"T/phase/noncanonical","review_id":"review",
            "spec_revision":1,"spec_sha256":"sha","git_commit":"commit"}),
    )?;
    for (h, expected) in [(0, "implement"), (rework, "repair"), (review, "readiness")] {
        assert_eq!(
            ui_task(&conn, "r1", h)?.and_then(|task| task.phase),
            Some(expected.to_owned()),
            "phase uses only this task's facts at H={h}"
        );
    }
    Ok(())
}

#[test]
fn cr044_task_phase_uses_serving_generation_and_refuses_missing_work_fields() -> R {
    let conn = db()?;
    let task = TaskMeta {
        task_id: "task/phase".to_owned(),
        state: "RUNNING".to_owned(),
        role: "developer".to_owned(),
        writer: true,
        kind: "work".to_owned(),
    };
    let h = add_event(
        &conn,
        "task.rework",
        serde_json::json!({"task_id":task.task_id}),
    )?;
    conn.execute_batch("INSERT INTO ui_index_generations(generation,target_watermark,access_version) VALUES(2,1,4)")?;
    assert_eq!(task_phase(&conn, &task, h)?, Some("repair".to_owned()));
    conn.execute(
        "UPDATE ui_index_generations SET active=0 WHERE generation=1",
        [],
    )?;
    assert!(matches!(
        task_phase(&conn, &task, h),
        Err(PersistError::Busy(_))
    ));
    conn.execute(
        "UPDATE ui_index_generations SET active=1 WHERE generation=1",
        [],
    )?;
    let damaged = add_event(
        &conn,
        "spec_review.opened",
        serde_json::json!({"task_id":task.task_id}),
    )?;
    assert!(
        matches!(
            task_phase(&conn, &task, damaged),
            Err(PersistError::IntegrityViolation(_))
        ),
        "missing authority work fields must not become a readiness phase"
    );
    assert_eq!(task_phase(&conn, &task, h)?, Some("repair".to_owned()));
    Ok(())
}

#[test]
fn cr044_task_phase_seeks_stay_bounded_at_n_and_16n() -> R {
    let mut scales = Vec::new();
    for n in [1000, 16000] {
        let conn = db()?;
        // Query-cost fixture: consistent raw events and identity rows, unrelated Task ids.
        conn.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1)
            INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
            SELECT 'p','unrelated/'||x,'r1',CASE WHEN x%2=0 THEN 'task.rework' ELSE 'spec_review.opened' END,
            json_object('task_id','unrelated/'||x),'now' FROM n", [n])?;
        conn.execute_batch("INSERT INTO ui_event_index(generation,seq,run_id,task_id,kind)
            SELECT 1,seq,run_id,json_extract(payload_json,'$.task_id'),kind FROM events;
            UPDATE ui_index_generations SET indexed_through=(SELECT max(seq) FROM events),target_watermark=(SELECT max(seq) FROM events) WHERE generation=1")?;
        let task = TaskMeta {
            task_id: "noncanonical/phase".to_owned(),
            state: "RUNNING".to_owned(),
            role: "developer".to_owned(),
            writer: true,
            kind: "work".to_owned(),
        };
        let rework = add_event(
            &conn,
            "task.rework",
            serde_json::json!({"task_id":task.task_id}),
        )?;
        let review = add_event(
            &conn,
            "spec_review.opened",
            serde_json::json!({"task_id":task.task_id,
            "review_id":"review","spec_revision":1,"spec_sha256":"sha","git_commit":"commit"}),
        )?;
        let mut observations = Vec::new();
        conn.execute_batch("BEGIN")?;
        for (h, expected) in [(0, "implement"), (rework, "repair"), (review, "readiness")] {
            let mut stats = QueryStats::default();
            assert_eq!(
                task_phase_counted(&conn, &task, h, &mut stats)?,
                Some(expected.to_owned())
            );
            assert_eq!(stats.fullscan_steps, 0, "{stats:?}");
            assert!(
                stats.vm_steps > 0 && stats.statements <= 3 && stats.rows_read <= 1,
                "{stats:?}"
            );
            observations.push(stats);
        }
        conn.execute_batch("COMMIT")?;
        scales.push(observations);
    }
    for (small, big) in scales[0].iter().zip(&scales[1]) {
        for (metric, n, n16) in [
            ("vm_steps", small.vm_steps, big.vm_steps),
            ("statements", small.statements, big.statements),
            (
                "compilations",
                small.compiled_statements,
                big.compiled_statements,
            ),
            (
                "payloads",
                small.payloads_decoded as u64,
                big.payloads_decoded as u64,
            ),
        ] {
            assert!(n16 * 2 <= n * 3, "{metric}: N={small:?},16N={big:?}");
        }
        eprintln!("CR044_TASK_PHASE_BUDGET N={small:?} 16N={big:?}");
    }
    Ok(())
}

fn db() -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO events(seq,project_id,event_id,kind,payload_json,created_at) VALUES(0,'p','query-fixture','runner.diagnostic','{}','now');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');",
    )?;
    Ok(conn)
}

fn add_task(conn: &Connection, task_id: &str, state: &str, role: &str, writer: i64, seq: i64) -> R {
    conn.execute(
        "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES(?1,'r1','s1',?2,?3,?4,?5)",
        params![task_id, state, role, writer, seq],
    )?;
    super::super::ui::audit::query_fixture(conn, task_id, false)?;
    Ok(())
}

fn add_attempt(
    conn: &Connection,
    attempt_id: &str,
    task_id: &str,
    state: &str,
    started_at: Option<&str>,
) -> R {
    conn.execute(
        "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at) VALUES(?1,?2,?3,1,1,1,?4)",
        params![attempt_id, task_id, state, started_at],
    )?;
    if crate::persistence::commands::max_seq(conn)? == 0 {
        super::super::ui::audit::query_fixture(conn, attempt_id, true)?;
    }
    Ok(())
}

fn add_event(conn: &Connection, kind: &str, mut payload: serde_json::Value) -> R<i64> {
    if kind == "attempt.created" {
        payload["state"] = serde_json::json!("PREPARED");
    }
    let seq: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1',?2,?3,'2026-11-26T00:00:00Z')",
        params![format!("ev/{seq}"), kind, payload.to_string()],
    )?;
    if matches!(kind, "task.rework" | "spec_review.opened") {
        // This fixture changes phase metadata only. Genuine Store task transitions are covered
        // independently by the per-commit full-authority oracle.
        super::super::ui::index_event(conn, 1, seq, Some("r1"), kind, &payload)?;
        conn.execute("UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",[seq])?;
    } else {
        super::super::ui::inserted(conn, seq, Some("r1"), kind, &payload)?;
    }
    Ok(seq)
}

#[test]
fn ui_task_returns_none_without_running_tasks() -> R {
    let conn = db()?;
    add_task(&conn, "T-ready", "READY", "developer", 1, 0)?;
    add_task(&conn, "T-done", "ACCEPTED", "developer", 1, 0)?;
    assert_eq!(ui_task(&conn, "r1", 0)?, None);
    Ok(())
}

#[test]
fn ui_task_orders_by_current_running_attempt_started_at_retry_tie_and_unknowns() -> R {
    let conn = db()?;
    // T1 has an older failed attempt and a newer RUNNING retry attempt.
    add_task(&conn, "T1", "RUNNING", "developer", 1, 0)?;
    add_attempt(
        &conn,
        "A1-old",
        "T1",
        "FAILED",
        Some("2026-11-26T10:00:00Z"),
    )?;
    add_attempt(
        &conn,
        "A1-new",
        "T1",
        "RUNNING",
        Some("2026-11-26T12:00:00Z"),
    )?;

    // T2 has a FAILED attempt with a VERY recent started_at (must be ignored!) and an older RUNNING attempt.
    add_task(&conn, "T2", "RUNNING", "qa", 0, 0)?;
    add_attempt(
        &conn,
        "A2-old",
        "T2",
        "FAILED",
        Some("2026-11-26T23:00:00Z"),
    )?;
    add_attempt(
        &conn,
        "A2-run",
        "T2",
        "RUNNING",
        Some("2026-11-26T11:00:00Z"),
    )?;

    assert_eq!(
        ui_task(&conn, "r1", 0)?,
        Some(UiTask {
            task_id: "T1".to_owned(),
            phase: Some("implement".to_owned()),
        })
    );

    // Same UTC instant via different timezone offset: tie-break by task_id ascending ("T0" < "T1").
    add_task(&conn, "T0", "RUNNING", "reviewer", 0, 0)?;
    add_attempt(
        &conn,
        "A0-run",
        "T0",
        "RUNNING",
        Some("2026-11-26T07:00:00-05:00"),
    )?;
    assert_eq!(
        ui_task(&conn, "r1", 0)?,
        Some(UiTask {
            task_id: "T0".to_owned(),
            phase: Some("review".to_owned()),
        })
    );
    Ok(())
}

#[test]
fn ui_task_sorts_unknown_started_at_and_non_unique_attempts_after_known() -> R {
    let conn = db()?;
    // Missing started_at
    add_task(&conn, "T-a-missing", "RUNNING", "developer", 1, 0)?;
    add_attempt(&conn, "A-miss", "T-a-missing", "RUNNING", None)?;
    // Unparseable started_at
    add_task(&conn, "T-b-bad", "RUNNING", "developer", 1, 0)?;
    add_attempt(
        &conn,
        "A-bad",
        "T-b-bad",
        "RUNNING",
        Some("not-a-timestamp"),
    )?;
    // Non-unique RUNNING attempts (2 RUNNING) -> unknown
    add_task(&conn, "T-c-dup", "RUNNING", "developer", 1, 0)?;
    add_attempt(
        &conn,
        "A-dup1",
        "T-c-dup",
        "RUNNING",
        Some("2026-11-26T20:00:00Z"),
    )?;
    add_attempt(
        &conn,
        "A-dup2",
        "T-c-dup",
        "RUNNING",
        Some("2026-11-26T21:00:00Z"),
    )?;
    // Zero RUNNING attempts -> unknown
    add_task(&conn, "T-d-none", "RUNNING", "developer", 1, 0)?;

    // All unknown: task_id ascending -> "T-a-missing"
    assert_eq!(
        ui_task(&conn, "r1", 0)?.map(|t| t.task_id),
        Some("T-a-missing".to_owned())
    );

    // Add one known started_at with lexicographically larger task_id -> beats all unknowns.
    add_task(&conn, "T-z-known", "RUNNING", "qa", 0, 0)?;
    add_attempt(
        &conn,
        "A-known",
        "T-z-known",
        "RUNNING",
        Some("2026-11-26T01:00:00Z"),
    )?;
    assert_eq!(
        ui_task(&conn, "r1", 0)?,
        Some(UiTask {
            task_id: "T-z-known".to_owned(),
            phase: Some("verify".to_owned()),
        })
    );
    Ok(())
}

#[test]
fn ui_task_reconstructs_state_at_historical_watermark_h() -> R {
    let conn = db()?;
    add_task(&conn, "T1", "RUNNING", "developer", 1, 1)?;
    add_task(&conn, "T2", "RUNNING", "qa", 0, 1)?;
    add_attempt(&conn, "A1", "T1", "RUNNING", Some("2026-11-26T10:00:00Z"))?;
    let h1 = add_event(
        &conn,
        "attempt.moved",
        serde_json::json!({"attempt_id":"A1","task_id":"T1","from":"STARTING","to":"RUNNING"}),
    )?;
    add_attempt(&conn, "A2", "T2", "RUNNING", Some("2026-11-26T11:00:00Z"))?;
    add_event(
        &conn,
        "attempt.created",
        serde_json::json!({"attempt_id":"A2","task_id":"T2"}),
    )?;
    let h2 = add_event(
        &conn,
        "attempt.moved",
        serde_json::json!({"attempt_id":"A2","task_id":"T2","from":"STARTING","to":"RUNNING"}),
    )?;
    conn.execute(
        "UPDATE attempts SET state='FAILED' WHERE attempt_id='A1'",
        [],
    )?;
    add_event(
        &conn,
        "attempt.moved",
        serde_json::json!({"attempt_id":"A1","task_id":"T1","from":"RUNNING","to":"FAILED"}),
    )?;
    add_attempt(
        &conn,
        "A1-retry",
        "T1",
        "RUNNING",
        Some("2026-11-26T12:00:00Z"),
    )?;
    add_event(
        &conn,
        "attempt.created",
        serde_json::json!({"attempt_id":"A1-retry","task_id":"T1"}),
    )?;
    let h3 = add_event(
        &conn,
        "attempt.moved",
        serde_json::json!({"attempt_id":"A1-retry","task_id":"T1","from":"STARTING","to":"RUNNING"}),
    )?;

    assert_eq!(
        ui_task(&conn, "r1", h1)?.map(|t| t.task_id),
        Some("T1".to_owned())
    );
    assert_eq!(
        ui_task(&conn, "r1", h2)?.map(|t| t.task_id),
        Some("T2".to_owned())
    );
    assert_eq!(
        ui_task(&conn, "r1", h3)?.map(|t| t.task_id),
        Some("T1".to_owned())
    );
    assert!(ui_task(&conn, "r1", h3 + 1).is_err());
    Ok(())
}

#[test]
fn ui_task_excludes_blocked_task_with_stray_running_attempt() -> R {
    let conn = db()?;
    add_task(&conn, "T-blocked", "BLOCKED", "developer", 1, 0)?;
    add_attempt(
        &conn,
        "A-stray",
        "T-blocked",
        "RUNNING",
        Some("2026-11-26T22:00:00Z"),
    )?;
    assert_eq!(
        ui_task(&conn, "r1", 0)?,
        None,
        "BLOCKED task with stray RUNNING attempt must not be selected"
    );

    // Non-RUNNING task (READY) with stray RUNNING attempt is also excluded.
    add_task(&conn, "T-ready", "READY", "qa", 0, 0)?;
    add_attempt(
        &conn,
        "A-stray-ready",
        "T-ready",
        "RUNNING",
        Some("2026-11-26T23:00:00Z"),
    )?;
    assert_eq!(ui_task(&conn, "r1", 0)?, None);

    // Add a genuinely RUNNING task with an older started_at -> it must be selected over T-blocked.
    add_task(&conn, "T-run", "RUNNING", "reviewer", 0, 0)?;
    add_attempt(
        &conn,
        "A-run",
        "T-run",
        "RUNNING",
        Some("2026-11-26T10:00:00Z"),
    )?;
    assert_eq!(
        ui_task(&conn, "r1", 0)?,
        Some(UiTask {
            task_id: "T-run".to_owned(),
            phase: Some("review".to_owned()),
        })
    );

    // At historical H < current_max, T-blocked with stray RUNNING attempt stays excluded.
    let h1 = add_event(&conn, "run.control", serde_json::json!({"note": "h1"}))?;
    let _h2 = add_event(&conn, "run.control", serde_json::json!({"note": "h2"}))?;
    assert_eq!(
        ui_task(&conn, "r1", h1)?.map(|t| t.task_id),
        Some("T-run".to_owned())
    );
    Ok(())
}

#[test]
fn ui_task_in_runs_inside_caller_read_transaction_and_matches_wrapper() -> R {
    let conn = db()?;
    add_task(&conn, "T1", "RUNNING", "developer", 1, 0)?;
    add_attempt(&conn, "A1", "T1", "RUNNING", Some("2026-11-26T10:00:00Z"))?;
    add_task(&conn, "T2", "RUNNING", "qa", 0, 0)?;
    add_attempt(&conn, "A2", "T2", "RUNNING", Some("2026-11-26T12:00:00Z"))?;
    let h = add_event(&conn, "run.control", serde_json::json!({"note": "snap"}))?;

    let via_wrapper = ui_task(&conn, "r1", h)?;
    conn.execute_batch("BEGIN")?;
    let inside_tx = ui_task_in(&conn, "r1", h)?;
    conn.execute_batch("COMMIT")?;
    assert_eq!(inside_tx, via_wrapper);
    assert_eq!(
        inside_tx,
        Some(UiTask {
            task_id: "T2".to_owned(),
            phase: Some("verify".to_owned()),
        })
    );

    // Also exercise Reader::ui_task vs Reader::ui_task_in_tx inside a caller read transaction.
    let reader = crate::persistence::Reader {
        conn,
        resource_version: String::new(),
        #[cfg(debug_assertions)]
        trace: Default::default(),
    };
    let via_reader = reader.ui_task("r1", h)?;
    reader.with(|c| c.execute_batch("BEGIN"))?;
    let via_reader_in_tx = reader.ui_task_in_tx("r1", h)?;
    reader.with(|c| c.execute_batch("COMMIT"))?;
    assert_eq!(via_reader_in_tx, via_reader);
    assert_eq!(via_reader_in_tx, inside_tx);
    Ok(())
}

#[test]
fn ui_task_in_refuses_to_run_outside_read_transaction() -> R {
    let conn = db()?;
    add_task(&conn, "T1", "RUNNING", "developer", 1, 0)?;
    add_attempt(&conn, "A1", "T1", "RUNNING", Some("2026-11-26T10:00:00Z"))?;
    let h = add_event(&conn, "run.control", serde_json::json!({"note": "snap"}))?;

    assert!(conn.is_autocommit(), "connection must start in autocommit");
    assert!(
        ui_task_in(&conn, "r1", h).is_err(),
        "M4T03S5-402: ui_task_in must refuse to run outside an active read transaction"
    );

    let reader = crate::persistence::Reader {
        conn,
        resource_version: String::new(),
        #[cfg(debug_assertions)]
        trace: Default::default(),
    };
    assert!(
        reader.ui_task_in_tx("r1", h).is_err(),
        "M4T03S5-402: Reader::ui_task_in_tx must refuse to run outside an active read transaction"
    );
    Ok(())
}

#[test]
fn cr044_entire_ui_task_query_cost_is_bounded_at_old_deep_and_current_h() -> R {
    let mut measurements = Vec::new();
    for n in [1000, 16000] {
        let conn = db()?;
        add_task(&conn, "target", "RUNNING", "developer", 1, 0)?;
        add_attempt(
            &conn,
            "target-attempt",
            "target",
            "RUNNING",
            Some("2026-11-28T00:00:00Z"),
        )?;
        // Query-cost fixture: many unrelated Tasks/Attempts in the same Run, and a deep
        // immutable history for the winner. No Store-producer claim is made for this setup.
        conn.execute(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1)
            INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
            SELECT 'p','cost-'||x,'r1','runner.diagnostic','{}','now' FROM n",
            [n],
        )?;
        conn.execute_batch("INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
            SELECT 'irrelevant-'||seq,'r1','s1','READY','qa',seq FROM events WHERE seq>0;
            INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
            SELECT 'attempt-'||seq,'irrelevant-'||seq,'SETTLED',1,1,1 FROM events WHERE seq>0;
            INSERT INTO ui_event_index(generation,seq,run_id,kind) SELECT 1,seq,run_id,kind FROM events;
            INSERT INTO ui_task_facts SELECT 1,seq,'target','r1',0,'RUNNING',1,'target-attempt',1,1795824000,0 FROM events WHERE seq>0;
            INSERT INTO ui_run_winner_facts SELECT 1,'r1',seq,'target' FROM events WHERE seq>0;
            UPDATE ui_index_generations SET indexed_through=(SELECT max(seq) FROM events),target_watermark=(SELECT max(seq) FROM events) WHERE generation=1;")?;
        conn.execute_batch("BEGIN")?;
        let mut values = Vec::new();
        for h in [0, n / 2, n] {
            let mut stats = QueryStats::default();
            assert_eq!(
                ui_task_in_counted(&conn, "r1", h, &mut stats)?.map(|t| t.task_id),
                Some("target".into())
            );
            assert_eq!(stats.fullscan_steps, 0, "{stats:?}");
            assert!(
                stats.vm_steps > 0 && stats.statements <= 8 && stats.rows_read <= 6,
                "{stats:?}"
            );
            values.push(stats);
        }
        conn.execute_batch("COMMIT")?;
        conn.execute(
            "UPDATE tasks SET state='BLOCKED' WHERE task_id='target'",
            [],
        )?;
        let later = add_event(
            &conn,
            "task.blocked",
            serde_json::json!({"task_id":"target"}),
        )?;
        assert_eq!(
            ui_task(&conn, "r1", later)?,
            None,
            "explicit NULL winner replaces an old nonempty winner"
        );
        for h in [0, n / 2, n] {
            assert_eq!(
                ui_task(&conn, "r1", h)?.map(|t| t.task_id),
                Some("target".into())
            );
        }
        measurements.push(values);
    }
    for (small, big) in measurements[0].iter().zip(&measurements[1]) {
        assert!(
            big.vm_steps * 2 <= small.vm_steps * 3,
            "N={small:?} 16N={big:?}"
        );
        assert!(big.statements * 2 <= small.statements * 3);
        assert!(big.compiled_statements * 2 <= small.compiled_statements * 3);
        assert!(big.payloads_decoded * 2 <= small.payloads_decoded * 3);
        eprintln!("CR044_ENTIRE_UI_TASK N={small:?} 16N={big:?}");
    }
    Ok(())
}

mod cache;

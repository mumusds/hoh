use super::*;
use serde_json::json;
type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn s5_impl5_h13_session_start_member_uses_the_raw_session_identity() {
    // session.start is not a persistent producer today (CR-028); exercise only
    // the shared extractor, without fabricating such an authoritative event.
    let payload = json!({"role":"developer","role_epoch":7,"session_id":"unregistered"});
    assert_eq!(
        h13_members("session.start", &payload),
        H13Members {
            session: Some("unregistered"),
            from_session: None,
            to_session: None,
            from_epoch: None,
            to_epoch: None,
        }
    );
    assert_eq!(h13_members("public.message", &payload).session, None);
}

#[test]
fn s5_impl5_h13_live_and_backfill_member_facts_are_equal() -> R {
    let mut conn = db()?;
    append(
        &conn,
        "handoff.prepared",
        json!({"role":"developer","role_epoch":9,
        "from":{"role_epoch":7,"session_id":"raw-from"},
        "to":{"role_epoch":9,"session_id":"raw-to"}}),
    )?;
    let mut h = 0;
    for kind in [
        "handoff.delivered",
        "handoff.undelivered",
        "handoff.superseded",
    ] {
        h = append(
            &conn,
            kind,
            json!({"role":"developer","role_epoch":9,"session_id":"raw-to"}),
        )?;
    }
    let facts = |conn: &Connection, g| -> R<Vec<String>> {
        Ok(conn.prepare("SELECT json_array(seq,h13_session_id,h13_from_session_id,h13_to_session_id,h13_from_role_epoch,h13_to_role_epoch) FROM ui_event_index WHERE generation=?1 ORDER BY seq")?
            .query_map([g], |r| r.get(0))?.collect::<Result<_,_>>()?)
    };
    let live = facts(&conn, 1)?;
    assert_eq!(live.len(), 4);
    assert_eq!(live[0], "[1,null,\"raw-from\",\"raw-to\",7,9]");
    for (i, row) in live.iter().enumerate().skip(1) {
        assert_eq!(row, &format!("[{},\"raw-to\",null,null,null,null]", i + 1));
    }
    let registered: i64 = conn.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))?;
    assert_eq!(
        registered, 0,
        "H13 identity facts need no fabricated session row"
    );
    begin_new_generation(&conn, 1, h)?;
    let mut rebuilt = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    while !rebuilt.index_ready {
        rebuilt = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    }
    assert_eq!(facts(&conn, rebuilt.generation)?, live);
    Ok(())
}

pub(super) fn db() -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');")?;
    Ok(conn)
}

#[tokio::test]
async fn test_064_01_cr044_live_plan_fanout_has_all_births_and_one_null_winner() -> R {
    use crate::persistence::{Options, Store, selftest};
    let dir = tempfile::Builder::new()
        .prefix("m4t03-live-plan-")
        .tempdir()?;
    let path = dir.path().join("state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
        INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
        INSERT INTO requirements VALUES('REQ-X','s','fixture',1,'required');
        INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');")?;
    let tasks:Vec<_> = (0..601).map(|n|json!({"task_id":format!("t{n:04}"),"title":"fixture","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-X"]})).collect();
    let imported = store.import_plan("r", json!({"tasks":tasks})).await?;
    assert_eq!(imported.task_ids.len(), 601);
    let n:i64 = conn.query_row("SELECT count(*) FROM ui_task_facts WHERE generation=1 AND seq=?1 AND birth=1 AND state='READY'", [imported.event_seq], |r|r.get(0))?;
    assert_eq!(
        n, 601,
        "one atomic live event must project its complete fanout"
    );
    assert_eq!(conn.query_row("SELECT count(*) FROM ui_run_winner_facts WHERE generation=1 AND run_id='r' AND seq=?1 AND task_id IS NULL", [imported.event_seq], |r|r.get::<_,i64>(0))?,1);
    assert_eq!(conn.query_row("SELECT indexed_through,pending_seq,pending_key FROM ui_index_generations WHERE generation=1", [], |r|Ok((r.get::<_,i64>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,Option<String>>(2)?)))?, (imported.event_seq,None,None));
    Ok(())
}

#[test]
fn test_064_01_cr044_last_batch_diagnostic_is_consumed_before_ready() -> R {
    let mut conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, &crate::persistence::MIGRATIONS[..2])?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
        INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');
        INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','bad','r','run.incomplete','{}','now');")?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    crate::persistence::hold::install(&conn)?;
    let first = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(!first.index_ready);
    assert_eq!(
        first.indexed_through, 1,
        "a malformed event has an empty change set and a base identity"
    );
    let second = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(
        second.index_ready,
        "consume the diagnostic on the same generation"
    );
    assert_eq!(second.generation, first.generation);
    assert_eq!(
        second.indexed_through,
        crate::persistence::commands::max_seq(&conn)?
    );
    assert_eq!(conn.query_row("SELECT count(*) FROM events e LEFT JOIN ui_event_index i ON i.seq=e.seq AND i.generation=?1 WHERE i.seq IS NULL",[first.generation],|r|r.get::<_,i64>(0))?,0);
    Ok(())
}
fn append(conn: &Connection, kind: &str, payload: Value) -> R<i64> {
    let seq: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r',?2,?3,'now')",params![format!("event/{seq}"),kind,payload.to_string()])?;
    inserted(conn, seq, Some("r"), kind, &payload)?;
    Ok(seq)
}
#[test]
fn test_013_05_terminal_paused_and_incomplete_resume_snapshot_boundaries() -> R {
    for state in [
        "COMPLETED",
        "FAILED",
        "CANCELLED",
        "INCOMPLETE",
        "PAUSED",
        "BLOCKED",
    ] {
        let conn = db()?;
        append(&conn, "task.started", json!({"task_id":"same"}))?;
        let close = append(&conn, "iteration.completed", json!({"iteration":1}))?;
        let tail = append(&conn, "task.started", json!({"task_id":"same"}))?;
        let h1 = append(&conn, "run.result", json!({"state":state}))?;
        let before = at(&conn, "r", h1)?;
        let hidden = matches!(state, "COMPLETED" | "FAILED" | "CANCELLED" | "INCOMPLETE");
        assert_eq!(before[1].seq, close);
        assert_eq!(before[1].iteration_key, Some(child_id("r", "iteration/1")));
        assert_eq!(before[2].seq, tail);
        assert_eq!(
            before[2].iteration_key,
            (!hidden).then(|| child_id("r", "iteration/2")),
            "{state}"
        );
        if state == "INCOMPLETE" {
            append(
                &conn,
                "reconcile.run",
                json!({"from":"INCOMPLETE","command_id":"resume"}),
            )?;
            let h2 = append(
                &conn,
                "run.resumed",
                json!({"command_id":"resume","reason":"continue"}),
            )?;
            assert_eq!(
                at(&conn, "r", h2)?[2].iteration_key,
                Some(child_id("r", "iteration/2"))
            );
            assert_eq!(
                at(&conn, "r", h1)?,
                before,
                "historical H remains byte-for-byte stable"
            );
            assert_eq!(
                conn.query_row(
                    "SELECT count(*) FROM ui_iteration_ranges WHERE close_seq IS NOT NULL",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
        }
    }
    Ok(())
}

#[test]
fn test_013_05_backfill_checkpoints_are_bounded_and_restart_keeps_generation() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("old.db");
    let mut conn = Connection::open(&path)?;
    crate::persistence::migrate(&conn, &crate::persistence::MIGRATIONS[..2])?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');")?;
    for n in 1..=1001 {
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r','task.updated','{}','now')",[format!("e{n}")])?;
    }
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    crate::persistence::hold::install(&conn)?;
    let first = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(first.indexed_through > 0 && first.indexed_through < 500);
    assert!(backfill::stats().rows <= 500);
    assert!(!first.index_ready);
    assert!(
        matches!(at(&conn, "r", 1001), Err(PersistError::Busy(_))),
        "never return a partial page as complete"
    );
    drop(conn);
    let mut conn = Connection::open(&path)?;
    crate::persistence::hold::install(&conn)?;
    let second = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert_eq!(second.generation, first.generation);
    assert!(second.indexed_through > first.indexed_through && second.indexed_through < 1000);
    assert!(backfill::stats().rows <= 500);
    // CR044-401 bounds derived writes, including CR044-105 diagnostics and checkpoint,
    // rather than 500 source events. Ready must consume all appended diagnostics.
    let mut final_state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(!final_state.index_ready);
    for _ in 0..100 {
        if final_state.index_ready {
            break;
        }
        final_state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    }
    assert!(final_state.index_ready);
    assert_eq!(final_state.indexed_through, 2002);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM events WHERE kind='runner.diagnostic'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1001
    );
    assert_eq!(at(&conn, "r", 1001)?.len(), 1001);
    assert_eq!(
        backfill(&mut conn, &super::super::writer::Ctx::quiet())?,
        final_state
    );
    Ok(())
}

#[test]
fn test_013_05_missing_resume_state_has_empty_changes_and_a_diagnostic() -> R {
    let conn = db()?;
    append(&conn, "task.started", json!({}))?;
    let malformed = append(&conn, "run.resumed", json!({}))?;
    assert_eq!(conn.query_row("SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.source_seq')=?1",[malformed],|r|r.get::<_,i64>(0))?,1);
    assert!(
        status(&conn)?.index_ready,
        "CR044-105: missing resume fields cause a diagnostic, not generation invalidation"
    );
    Ok(())
}

#[test]
fn test_013_05_missing_close_event_refuses_complete_backfill() -> R {
    let mut conn = db()?;
    conn.execute_batch("INSERT INTO iterations VALUES('closed-but-event-missing','r',1)")?;
    append(&conn, "task.started", json!({}))?;
    let result = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(
        !result.index_ready,
        "a persisted closed engineering round needs its actual close event"
    );
    let diagnosed:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='ui_missing_close')",[],|r|r.get(0))?;
    assert!(diagnosed);
    Ok(())
}

#[test]
fn test_013_05_incomplete_missing_state_payload_is_not_guessed() -> R {
    let conn = db()?;
    let malformed = append(&conn, "run.incomplete", json!({}))?;
    assert_eq!(conn.query_row("SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.source_seq')=?1",[malformed],|r|r.get::<_,i64>(0))?,1);
    assert!(
        status(&conn)?.index_ready,
        "CR044-105: run.incomplete missing stop/from/remaining has no semantic change"
    );
    Ok(())
}

#[test]
fn test_013_05_ready_index_integrity_check_is_read_only() -> R {
    let mut conn = db()?;
    append(&conn, "task.started", json!({}))?;
    let before = status(&conn)?;
    assert!(before.index_ready);
    conn.execute_batch("PRAGMA query_only=ON")?;
    assert_eq!(
        backfill(&mut conn, &super::super::writer::Ctx::quiet())?,
        before
    );
    Ok(())
}

#[test]
fn test_013_05_damaged_backfill_retry_is_idempotent_without_duplicate_diagnostic() -> R {
    for missing_close in [true, false] {
        let mut conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, &crate::persistence::MIGRATIONS[..2])?;
        conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');")?;
        if missing_close {
            conn.execute_batch("INSERT INTO iterations VALUES('lost','r',1); INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e1','r','task.started','{}','now');")?;
        } else {
            conn.execute_batch("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e1','r','run.incomplete','{}','now');")?;
        }
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        crate::persistence::hold::install(&conn)?;
        let first = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        assert!(!first.index_ready);
        let second = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        assert_eq!(
            second.index_ready, !missing_close,
            "CR044-105 distinguishes missing authoritative close from malformed source fields"
        );
        assert_eq!(second.generation, first.generation);
        let third = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        assert_eq!(third, second);
        let diagnostics: i64 = conn.query_row(
            "SELECT count(*) FROM events WHERE kind='runner.diagnostic'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(diagnostics, if missing_close { 2 } else { 1 });
    }
    Ok(())
}

#[tokio::test]
async fn test_013_05_production_closing_iteration_and_budget_incomplete_paths() -> R {
    use crate::persistence::{
        CommandOutcome, Intent, NewEvent, Options, RunTarget, Store, SubmitCommand, selftest,
    };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let options = || Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    let store = Store::open(&path, options())?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-07T00:00:00Z');
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','2026-11-07T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','READY','developer',1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) VALUES('c1','r',printf('%040d',1),printf('%040d',2),printf('%064d',1),printf('%064d',2),printf('%064d',3),'c1.json','VERIFYING','2026-11-07T00:00:00Z');
         INSERT INTO budgets(scope_kind,scope_id,kind,limit_value,used_value) VALUES('run','r','iterations',1,0);",
    )?;
    store
        .commit(crate::persistence::Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                run_id: Some("r".into()),
                event_id: "before-close".into(),
                kind: crate::kinds::ProducedEventKind::TaskAccepted,
                payload: json!({"task_id":"t"}),
            }],
            ..Default::default()
        })
        .await?;
    // Drive the iteration close through the production closing.rs path (writes iterations row,
    // updates budgets.used_value to 1, and appends iteration.completed).
    {
        let mut conn = Connection::open(&path)?;
        crate::persistence::hold::install(&conn)?;
        let ctx = super::super::writer::Ctx::quiet();
        let tx = super::super::writer::begin(&mut conn, &ctx)?;
        crate::persistence::closing::iteration(&tx, ("p", "r"), "c1", "repair", &ctx)?;
        super::super::writer::commit(tx, &ctx)?;
    }
    store
        .commit(crate::persistence::Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                run_id: Some("r".into()),
                event_id: "tail-event".into(),
                kind: crate::kinds::ProducedEventKind::TaskAccepted,
                payload: json!({"task_id":"t"}),
            }],
            ..Default::default()
        })
        .await?;
    // Drive INCOMPLETE through the real budget pace path (writes run.incomplete + run.result).
    let paced = store
        .pace_run("r", crate::decision::Context::default())
        .await?;
    assert_eq!(paced.incomplete, Some("max_iterations"));
    let h1 = store.reader()?.max_seq()?;
    let events = store.reader()?.events("r")?;
    assert!(
        events.iter().any(|(k, p)| k == "iteration.completed"
            && p["iteration"] == 1
            && p["candidate_id"] == "c1"),
        "closing.rs must produce real iteration.completed"
    );
    assert!(
        events
            .iter()
            .any(|(k, p)| k == "run.incomplete" && p["stop"] == "max_iterations"),
        "pace_run must produce real run.incomplete"
    );
    let at_h1 = store.reader()?.ui_identities("r", h1)?;
    assert_eq!(at_h1[0].iteration_key, Some(child_id("r", "iteration/1")));
    assert_eq!(at_h1[1].iteration_key, Some(child_id("r", "iteration/1")));
    assert_eq!(
        at_h1[2].iteration_key, None,
        "tail event after close must be hidden in INCOMPLETE snapshot H1"
    );

    // Lift the iteration budget and resume through the real ResumeRun command path.
    Connection::open(&path)?.execute(
        "UPDATE budgets SET limit_value=2 WHERE scope_id='r' AND kind='iterations'",
        [],
    )?;
    let rev: i64 = Connection::open(&path)?.query_row(
        "SELECT revision FROM runs WHERE run_id='r'",
        [],
        |r| r.get(0),
    )?;
    let outcome = store
        .submit_command(SubmitCommand {
            command_id: "resume-real".into(),
            idempotency_key: "resume-real".into(),
            kind: "ResumeRun".into(),
            run_id: "r".into(),
            expected_revision: rev,
            payload: json!({"reason":"budget increased"}),
            payload_sha256: "b".repeat(64),
            target: RunTarget::Resume,
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                run_id: Some("r".into()),
                event_id: "resume-real".into(),
                kind: crate::kinds::ProducedEventKind::RunResumed,
                payload: json!({"command_id":"resume-real","reason":"budget increased"}),
            },
            outbox: None,
        })
        .await?;
    assert!(matches!(outcome, CommandOutcome::Accepted { .. }));
    let h2 = store.reader()?.max_seq()?;
    let at_h2 = store.reader()?.ui_identities("r", h2)?;
    assert_eq!(
        at_h2[2].iteration_key,
        Some(child_id("r", "iteration/2")),
        "tail event must reopen into iteration/2 at H2"
    );
    assert_eq!(
        store.reader()?.ui_identities("r", h1)?,
        at_h1,
        "H1 snapshot must remain unchanged after ResumeRun"
    );
    let end = store.writer_ended();
    drop(store);
    assert!(end.await);
    // Forced rebuild matches online field by field at both H1 and H2.
    Connection::open(&path)?.execute(
        "DELETE FROM ui_event_index WHERE seq=(SELECT min(seq) FROM ui_event_index)",
        [],
    )?;
    let store = Store::open(&path, options())?;
    let mut ready = false;
    for _ in 0..10 {
        if store.ui_backfill().await?.index_ready {
            ready = true;
            break;
        }
    }
    assert!(ready);
    assert_eq!(store.reader()?.ui_identities("r", h1)?, at_h1);
    assert_eq!(store.reader()?.ui_identities("r", h2)?, at_h2);
    Ok(())
}

// Reference replay retained from 4ca8bd64 for DC-M4T03S5b rule 6 equivalence.
fn old_per_event_tail_replay(conn: &Connection, run: &str, h: i64) -> Result<bool, PersistError> {
    let mut hidden = false;
    let mut terminal = false;
    let mut resume = None;
    let mut stmt=conn.prepare("SELECT kind,payload_json FROM events WHERE run_id=?1 AND seq<=?2 AND kind IN ('run.result','run.cancelled','run.incomplete','reconcile.run','run.resumed') ORDER BY seq").map_err(sqlite_error)?;
    let mut rows = stmt.query(params![run, h]).map_err(sqlite_error)?;
    while let Some(row) = rows.next().map_err(sqlite_error)? {
        let kind: String = row.get(0).map_err(sqlite_error)?;
        let raw: String = row.get(1).map_err(sqlite_error)?;
        let p: Value = serde_json::from_str(&raw)
            .map_err(|_| PersistError::Busy("index_rebuilding: invalid lifecycle".into()))?;
        validate(&kind, &p)
            .map_err(|_| PersistError::Busy("index_rebuilding: invalid lifecycle".into()))?;
        match kind.as_str() {
            "run.result" => {
                let state = p["state"].as_str().unwrap_or("");
                terminal |= matches!(state, "COMPLETED" | "FAILED" | "CANCELLED");
                hidden = terminal || state == "INCOMPLETE";
            }
            "run.cancelled" => {
                terminal = true;
                hidden = true;
            }
            "run.incomplete" => hidden = true,
            "reconcile.run" if p["from"] == "INCOMPLETE" => {
                resume = p["command_id"].as_str().map(str::to_owned)
            }
            "run.resumed"
                if !terminal
                    && ((resume.is_some() && p["command_id"].as_str() == resume.as_deref())
                        || (p["from"] == "INCOMPLETE"
                            && matches!(
                                p["to"].as_str(),
                                Some(
                                    "RUNNING"
                                        | "DISCOVERING"
                                        | "SPECIFYING"
                                        | "READY"
                                        | "WAITING_EXTERNAL"
                                        | "BLOCKED"
                                )
                            ))) =>
            {
                hidden = false;
                resume = None;
            }
            _ => {}
        }
    }
    Ok(hidden)
}

#[test]
fn s5_fix3_602_bounded_tail_matches_old_replay_on_generated_lifecycles() -> R {
    for seed in 0..32_u32 {
        let conn = db()?;
        let mut prng = seed + 1;
        for cycle in 0..8 {
            prng = prng.wrapping_mul(1664525).wrapping_add(1013904223);
            let command = format!("resume-{seed}-{cycle}");
            append(
                &conn,
                "run.incomplete",
                json!({"from":"RUNNING","stop":"budget","remaining":[]}),
            )?;
            append(&conn, "run.result", json!({"state":"INCOMPLETE"}))?;
            if prng & 1 == 0 {
                append(
                    &conn,
                    "reconcile.run",
                    json!({"from":"INCOMPLETE","command_id":command}),
                )?;
                append(
                    &conn,
                    "run.resumed",
                    json!({"command_id":command,"reason":"continue"}),
                )?;
            } else {
                append(
                    &conn,
                    "run.resumed",
                    json!({"from":"INCOMPLETE","to":"RUNNING","due":"user"}),
                )?;
            }
            if prng & 2 != 0 {
                append(&conn, "run.result", json!({"state":"PAUSED"}))?;
                append(
                    &conn,
                    "run.resumed",
                    json!({"from":"PAUSED","to":"RUNNING","due":"user"}),
                )?;
            }
            if prng & 4 != 0 {
                append(&conn, "run.result", json!({"state":"BLOCKED"}))?;
            }
        }
        let terminal = ["COMPLETED", "FAILED", "CANCELLED", "INCOMPLETE"][(seed % 4) as usize];
        if terminal == "CANCELLED" {
            append(&conn, "run.cancelled", json!({"state":"CANCELLED"}))?;
        }
        let end = append(&conn, "run.result", json!({"state":terminal}))?;
        for h in 0..=end {
            assert_eq!(
                tail_hidden_counted(&conn, "r", h, None)?,
                old_per_event_tail_replay(&conn, "r", h)?,
                "seed={seed}, H={h}"
            );
        }
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_build_status_and_serving_generation_are_separate() -> R {
    let conn = db()?;
    let h = append(
        &conn,
        "public.message",
        json!({"block_id":"b","text":"visible"}),
    )?;
    begin_new_generation(&conn, 1, h)?;
    let serving = status_counted(&conn, &mut crate::persistence::pages::QueryStats::default())?;
    assert_eq!(
        serving.generation, 1,
        "a healthy active v4 generation serves while v4 rebuilds"
    );
    assert!(serving.index_ready);
    assert_eq!(serving.indexed_through, h);
    let key = r#"{"version":1,"phase":"tasks","after":null}"#;
    conn.execute(
        "UPDATE ui_index_generations SET pending_seq=?1,pending_key=?2 WHERE generation=2",
        params![h, key],
    )?;
    let build = serde_json::to_value(status(&conn)?)?;
    assert_eq!(build["generation"], 2);
    assert_eq!(build["pending_seq"], h);
    assert_eq!(
        build["pending_key"], key,
        "Host progress retains the exact persisted sub-key bytes"
    );
    Ok(())
}

#[test]
fn test_064_01_cr044_event_between_batches_matches_clean_rebuild() -> R {
    let mut conn = db()?;
    for n in 0..1001 {
        append(
            &conn,
            "public.message",
            json!({"block_id":format!("b{n}"),"input_id":format!("i{n}"),"text":"visible"}),
        )?;
    }
    begin_new_generation(&conn, 1, 1001)?;
    let first = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(!first.index_ready);
    let late = append(
        &conn,
        "public.message",
        json!({"block_id":"late","input_id":"late","text":"between batches"}),
    )?;
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM ui_event_index WHERE generation=?1 AND seq=?2",
            params![first.generation, late],
            |r| r.get::<_, i64>(0)
        )?,
        0,
        "building generation accepts only ordered backfill"
    );
    while !backfill(&mut conn, &super::super::writer::Ctx::quiet())?.index_ready {}
    let rebuilt = status(&conn)?.generation;
    let columns = "seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind";
    let missing:i64=conn.query_row(&format!("SELECT count(*) FROM (SELECT {columns} FROM ui_event_index WHERE generation=1 EXCEPT SELECT {columns} FROM ui_event_index WHERE generation=?1)"),[rebuilt],|r|r.get(0))?;
    let extra:i64=conn.query_row(&format!("SELECT count(*) FROM (SELECT {columns} FROM ui_event_index WHERE generation=?1 EXCEPT SELECT {columns} FROM ui_event_index WHERE generation=1)"),[rebuilt],|r|r.get(0))?;
    assert_eq!((missing, extra), (0, 0));
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM ui_index_generations WHERE active=1",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(status(&conn)?.indexed_through, late);
    Ok(())
}

/// CR-044-105 requires malformed source events to have no semantic effect. This isolates
/// the existing tail reader from generation readiness and exercises the previous valid fact.
#[test]
fn test_064_01_cr044_malformed_tail_has_no_effect_on_the_previous_valid_lifecycle() -> R {
    for terminal in [false, true] {
        let conn = db()?;
        if terminal {
            append(&conn, "run.cancelled", json!({"state":"CANCELLED"}))?;
        }
        let h = append(&conn, "run.cancelled", json!({}))?;
        assert_eq!(tail_hidden_counted(&conn, "r", h, None)?, terminal);
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_no_serving_generation_is_explicit_even_at_empty_h() -> R {
    let conn = db()?;
    conn.execute("UPDATE ui_index_generations SET active=0,index_ready=0", [])?;
    assert!(matches!(
        super::super::input_page::query(&conn, "r", None, 1, None),
        Err(super::super::QueryError::IndexRebuilding)
    ));
    let filter = super::super::TimelineFilter {
        run_id: Some("r".into()),
        limit: 1,
        ..Default::default()
    };
    assert!(matches!(
        super::super::timeline::query(&conn, "timeline", &filter),
        Err(super::super::QueryError::IndexRebuilding)
    ));
    let tx = conn.unchecked_transaction()?;
    let serving = serving_at(&tx, 0)?;
    assert!(!serving.index_ready);
    assert_eq!(serving.generation, 0);
    Ok(())
}

#[test]
fn test_064_01_cr044_ready_zero_rows_rolls_back_the_real_activation_helper() -> R {
    let conn = db()?;
    let h = append(
        &conn,
        "public.message",
        json!({"block_id":"b","text":"visible"}),
    )?;
    begin_new_generation(&conn, 1, h)?;
    for (generation, watermark) in [(2, 0), (3, h)] {
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE ui_index_generations SET indexed_through=?1 WHERE generation=2",
            [h],
        )?;
        tx.execute("INSERT INTO ui_event_index(generation,seq,run_id,kind) VALUES(2,?1,'r','public.message')",[h])?;
        assert!(activate(&tx, generation, watermark).is_err());
        drop(tx);
        assert_eq!(
            status_counted(&conn, &mut super::super::pages::QueryStats::default())?.generation,
            1
        );
        assert_eq!(status(&conn)?.indexed_through, 0);
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM ui_event_index WHERE generation=2",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE ui_index_generations SET indexed_through=?1 WHERE generation=2",
        [h],
    )?;
    activate(&tx, 2, h)?;
    tx.commit()?;
    let tx = conn.unchecked_transaction()?;
    assert!(
        activate(&tx, 2, h).is_err(),
        "repeated Ready is not a successful activation"
    );
    drop(tx);
    let serving = status_counted(&conn, &mut super::super::pages::QueryStats::default())?;
    assert!(serving.index_ready);
    assert_eq!(serving.generation, 2);
    Ok(())
}

/// Synthetic adapter corpus; production Store migration/backfill cost, not live-agent acceptance.
#[tokio::test]
#[ignore = "CR-044 100k cost item; run explicitly in release mode under the shared test slot"]
async fn cr044_cost_100k_events_through_the_production_store() -> R {
    use crate::persistence::{Options, Store, selftest};
    let dir = tempfile::Builder::new()
        .prefix("m4t03-s5-cost100k-")
        .tempdir()?;
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path)?;
    crate::persistence::migrate(&conn, &crate::persistence::MIGRATIONS[..2])?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now'); BEGIN")?;
    let payload = json!({"text":"synthetic adapter output ".repeat(8)}).to_string();
    {
        let mut insert=conn.prepare("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r','adapter.item',?2,'now')")?;
        for n in 0..100_000 {
            insert.execute(params![format!("cost-{n}"), payload])?;
        }
    }
    conn.execute_batch("COMMIT")?;
    drop(conn);
    let written = || -> Option<u64> {
        std::fs::read_to_string("/proc/self/io")
            .ok()?
            .lines()
            .find_map(|line| {
                line.strip_prefix("write_bytes: ")
                    .and_then(|s| s.trim().parse().ok())
            })
    };
    let before_io = written();
    let opened = std::time::Instant::now();
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let open_ms = opened.elapsed().as_secs_f64() * 1000.;
    let start = std::time::Instant::now();
    let mut batches = Vec::new();
    let mut previous = None;
    let final_state = loop {
        let started = std::time::Instant::now();
        let state = store.ui_backfill().await?;
        batches.push(started.elapsed().as_secs_f64() * 1000.);
        if state.index_ready {
            break state;
        }
        let key = state.progress_key();
        assert_ne!(previous.as_ref(), Some(&key), "100k backfill stalled");
        previous = Some(key);
    };
    let backfill_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!(final_state.indexed_through, 100_000);
    let conn = Connection::open(&path)?;
    let rows: i64 = conn.query_row(
        "SELECT count(*) FROM ui_event_index WHERE generation=?1",
        [final_state.generation],
        |r| r.get(0),
    )?;
    assert_eq!(rows, 100_000);
    let physical_write_bytes = written()
        .zip(before_io)
        .map(|(after, before)| after.saturating_sub(before));
    let mut sorted = batches.clone();
    sorted.sort_by(f64::total_cmp);
    let p95 = sorted[(sorted.len() * 95).div_ceil(100) - 1];
    eprintln!(
        "CR044_COST_100K {}",
        json!({"corpus":"100000 synthetic adapter.item events; production Store open/backfill", "events":rows,"payload_bytes_each":payload.len(),"open_ms":open_ms,"backfill_ms":backfill_ms,"microseconds_per_event":backfill_ms*1000./100_000.,"batches":batches.len(),"batch_p95_ms":p95,"batch_max_ms":sorted.last(),"batch_ms":batches,"process_physical_write_bytes":physical_write_bytes,"scope":"identity-only workload; Task/publication fanout and Host delay are not measured; self-test, not acceptance"})
    );
    drop(conn);
    drop(store);
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_01_cr044_live_sql_failure_rolls_back_source_and_arms_one_rebuild() -> R {
    use crate::persistence::{Commit, Intent, NewEvent, Options, Store, selftest};
    for already_building in [false, true] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-live-index-failure-")
            .tempdir()?;
        let path = dir.path().join("state.db");
        let store = Store::open(
            &path,
            Options {
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        store.ensure_project("p", "/repo").await?;
        let before = store.reader()?.ui_index_status()?;
        assert!(before.index_ready);
        if already_building {
            assert!(!store.debug_rebuild_ui_index(false).await?.index_ready);
        }
        let db = Connection::open(&path)?;
        db.execute_batch("CREATE TRIGGER test_cr044_live_projection_failure BEFORE INSERT ON ui_event_index WHEN EXISTS(SELECT 1 FROM events WHERE seq=NEW.seq AND event_id='projection-fails') BEGIN SELECT RAISE(ABORT,'injected projection write failure'); END;")?;
        let result = store
            .commit(Commit {
                events: vec![NewEvent {
                    project_id: "p".into(),
                    event_id: "projection-fails".into(),
                    run_id: None,
                    kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                    payload: json!({"reason":"fixture"}),
                    intent: Intent::Record,
                }],
                ..Commit::default()
            })
            .await;
        assert!(
            result.is_err(),
            "a genuine SQL write error must reach the caller"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM events WHERE event_id='projection-fails'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        let damaged = store.reader()?.ui_index_status()?;
        assert!(
            !damaged.index_ready,
            "the failure must durably arm the supervisor after rolling back the source"
        );
        assert_eq!(damaged.generation, before.generation + 1);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM ui_index_generations WHERE active=1",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        let ended = store.writer_ended();
        drop(store);
        assert!(ended.await);
        let store = Store::open(
            &path,
            Options {
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        assert_eq!(
            store.reader()?.ui_index_status()?.generation,
            damaged.generation,
            "reopen reuses the durable build"
        );
        let recovered = store.ui_backfill().await?;
        assert!(recovered.index_ready);
        assert_eq!(recovered.generation, damaged.generation);
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_01_cr044_store_commit_between_batches_equals_clean_generation() -> R {
    use crate::persistence::{Commit, Intent, NewEvent, Options, Store, selftest};
    let dir = tempfile::Builder::new()
        .prefix("m4t03-store-interleave-")
        .tempdir()?;
    let path = dir.path().join("state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("INSERT INTO projects VALUES('p','/repo',0,'now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');")?;
    // Metadata is a fixture; every source event and the interleaved append use the real single writer.
    let events=(0..1001).map(|n| {
        let (kind,payload)=match n {
            100=>(crate::kinds::ProducedEventKind::IterationCompleted,json!({"iteration":1})),
            700=>(crate::kinds::ProducedEventKind::IterationCompleted,json!({"iteration":2})),
            _=>(crate::kinds::ProducedEventKind::RunnerDiagnostic,json!({"reason":"fixture","input_id":format!("i{n}"),"candidate_id":format!("c{n}")})),
        };
        NewEvent { project_id:"p".into(), event_id:format!("source-{n}"),run_id:Some("r".into()),kind,payload,intent: Intent::Progress }
    }).collect();
    store
        .commit(Commit {
            events,
            ..Commit::default()
        })
        .await?;
    let building = store.debug_rebuild_ui_index(false).await?;
    let first = store.ui_backfill().await?;
    assert!(!first.index_ready);
    let appended=store.commit(Commit {events:vec![NewEvent { project_id:"p".into(),event_id:"interleaved".into(),run_id:Some("r".into()),kind:crate::kinds::ProducedEventKind::RunnerDiagnostic,payload:json!({"reason":"fixture","input_id":"late","candidate_id":"late-candidate","task_id":"late-task"}),intent: Intent::Progress }],..Commit::default() }).await?;
    let late = appended.event_seqs[0];
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM ui_event_index WHERE generation=?1 AND seq=?2",
            params![building.generation, late],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    let mut finished = first;
    for _ in 0..8 {
        if finished.index_ready {
            break;
        }
        finished = store.ui_backfill().await?;
    }
    assert!(finished.index_ready);
    assert_eq!(finished.indexed_through, late);
    assert_eq!(
        conn.query_row(
            "SELECT iteration_key FROM ui_event_index WHERE generation=?1 AND seq=?2",
            params![finished.generation, late],
            |r| r.get::<_, String>(0)
        )?,
        child_id("r", "iteration/3")
    );
    let clean = store.debug_rebuild_ui_index(true).await?;
    assert!(clean.index_ready);
    for sql in [
        "SELECT json_array(seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind) FROM ui_event_index WHERE generation=?1 ORDER BY seq",
        "SELECT json_array(run_id,number,iteration_key,start_seq,close_seq) FROM ui_iteration_ranges WHERE generation=?1 ORDER BY run_id,number",
    ] {
        let read = |g| -> R<Vec<String>> {
            Ok(conn
                .prepare(sql)?
                .query_map([g], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?)
        };
        assert_eq!(read(finished.generation)?, read(clean.generation)?);
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_live_nested_diagnostic_is_atomic_and_watermark_never_rewinds() -> R {
    for kind in ["run.incomplete", "legacy.unclassified"] {
        let conn = db()?;
        let source = append(&conn, kind, json!({}))?;
        let w = crate::persistence::commands::max_seq(&conn)?;
        assert!(w > source);
        let before = status(&conn)?;
        assert!(before.index_ready);
        assert_eq!(before.indexed_through, w);
        assert_eq!(
            conn.query_row(
                "SELECT kind FROM ui_event_index WHERE generation=?1 AND seq=?2",
                params![before.generation, source],
                |r| r.get::<_, String>(0)
            )?,
            kind
        );
        assert_eq!(conn.query_row("SELECT count(*) FROM events e LEFT JOIN ui_event_index i ON i.seq=e.seq AND i.generation=?1 WHERE i.seq IS NULL",[before.generation],|r|r.get::<_,i64>(0))?,0);
        assert_eq!(
            stmt(&conn, StmtId::LiveGenerationAdvance)?
                .execute(params![before.generation, source])?,
            1
        );
        assert_eq!(
            status(&conn)?,
            before,
            "an outer older seq must not undo nested diagnostic progress"
        );
        let later = append(&conn, "run.control", json!({"reason":"valid followup"}))?;
        assert_eq!(status(&conn)?.indexed_through, later);
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM events WHERE kind='runner.diagnostic'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1,
            "a diagnostic never recursively diagnoses itself"
        );
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_effective_history_matches_backfill_and_legacy_is_diagnosed() -> R {
    let mut conn = db()?;
    crate::persistence::hold::install(&conn)?;
    append(
        &conn,
        "run.incomplete",
        json!({"from":"RUNNING","stop":"budget","remaining":[]}),
    )?;
    append(
        &conn,
        "run.resumed",
        json!({"from":"INCOMPLETE","to":"RUNNING","due":"user"}),
    )?;
    for _ in 0..40 {
        append(&conn, "run.resumed", json!({}))?;
    }
    let legacy = append(
        &conn,
        "need_decision",
        json!({"reason":"local_repairs_exhausted","task_id":"missing"}),
    )?;
    let h = crate::persistence::commands::max_seq(&conn)?;
    assert!(!tail_hidden(&conn, "r", h)?);
    assert_eq!(
        conn.query_row(
            "SELECT effective FROM ui_event_index WHERE generation=1 AND seq=?1",
            [legacy],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(conn.query_row("SELECT count(*) FROM events WHERE json_extract(payload_json,'$.source_seq')=?1 AND json_extract(payload_json,'$.detail') LIKE '%ambiguous legacy repair%'",[legacy],|r|r.get::<_,i64>(0))?,1);
    begin_new_generation(&conn, 1, h)?;
    let mut state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    while !state.index_ready {
        let old = state.progress_key();
        state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        assert_ne!(old, state.progress_key());
    }
    let rows = |g| -> R<Vec<(i64, String, i64)>> {
        Ok(conn.prepare("SELECT seq,kind,effective FROM ui_event_index WHERE generation=?1 AND seq<=?2 ORDER BY seq")?.query_map(params![g,h], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<_,_>>()?)
    };
    assert_eq!(rows(1)?, rows(state.generation)?);
    assert!(!tail_hidden(&conn, "r", h)?);
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_01_cr044_live_cancel_uses_all_immutable_birth_sequences_and_replays() -> R {
    use crate::persistence::{
        Finished, Intent, NewEvent, Options, RunTarget, Store, SubmitCommand, selftest,
    };
    use crate::protocol::RunState;
    let dir = tempfile::Builder::new()
        .prefix("m4t03-live-cancel-")
        .tempdir()?;
    let path = dir.path().join("state.db");
    let store = Store::open(
        &path,
        Options {
            faults: std::sync::Arc::new(super::audit::Enabled),
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
        INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
        INSERT INTO requirements VALUES('REQ-X','s','fixture',1,'required');
        INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');")?;
    for (start, end) in [(0, 300), (300, 601)] {
        let tasks:Vec<_>=(start..end).map(|i|json!({"task_id":format!("t{i:04}"),"title":"fixture","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-X"]})).collect();
        store.import_plan("r", json!({"tasks":tasks})).await?;
    }
    // A healthy generation continues to receive all live writes while a replacement is building.
    let building = store.debug_rebuild_ui_index(false).await?;
    let revision = conn.query_row("SELECT revision FROM runs WHERE run_id='r'", [], |r| {
        r.get(0)
    })?;
    store
        .submit_command(SubmitCommand {
            command_id: "cancel".into(),
            idempotency_key: "cancel".into(),
            kind: "CancelRun".into(),
            run_id: "r".into(),
            expected_revision: revision,
            payload: json!({"reason":"test"}),
            payload_sha256: "1".repeat(64),
            target: RunTarget::To(RunState::CancelRequested),
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                event_id: "cancel".into(),
                run_id: Some("r".into()),
                kind: crate::kinds::ProducedEventKind::RunCancelRequested,
                payload: json!({"command_id":"cancel","state":"CANCEL_REQUESTED"}),
            },
            outbox: None,
        })
        .await?;
    assert_eq!(
        store
            .finish_cancel(
                "r",
                json!({"workspace":"fixture"}),
                Default::default(),
                std::time::SystemTime::now()
            )
            .await?,
        Finished::Cancelled
    );
    let seq: i64 = conn.query_row(
        "SELECT seq FROM events WHERE kind='run.cancelled'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(conn.query_row("SELECT count(*) FROM ui_task_facts WHERE generation=1 AND seq=?1 AND state='CANCELLED'",[seq],|r|r.get::<_,i64>(0))?,601);
    assert_eq!(conn.query_row("SELECT count(*) FROM ui_run_winner_facts WHERE generation=1 AND seq=?1 AND task_id IS NULL",[seq],|r|r.get::<_,i64>(0))?,1);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM ui_task_facts WHERE generation=?1",
            [building.generation],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    let mut state = store.ui_backfill().await?;
    while !state.index_ready {
        let old = state.progress_key();
        state = store.ui_backfill().await?;
        assert_ne!(old, state.progress_key());
    }
    assert_eq!(state.generation, building.generation);
    for (table, columns, order) in [
        (
            "ui_task_facts",
            "seq,task_id,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns",
            "task_id,seq",
        ),
        (
            "ui_task_heads",
            "task_id,run_id,state,known,started_sec,started_ns",
            "task_id",
        ),
        ("ui_run_winner_facts", "run_id,seq,task_id", "run_id,seq"),
    ] {
        let read = |g| -> R<Vec<Vec<rusqlite::types::Value>>> {
            let mut q = conn.prepare(&format!(
                "SELECT {columns} FROM {table} WHERE generation=?1 ORDER BY {order}"
            ))?;
            let n = q.column_count();
            Ok(q.query_map([g], |r| (0..n).map(|i| r.get(i)).collect())?
                .collect::<Result<_, _>>()?)
        };
        assert_eq!(read(1)?, read(state.generation)?, "{table}");
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_backfill_budget_counts_fanout_rows_and_restarts_at_keys() -> R {
    let mut conn = db()?;
    conn.execute_batch("INSERT INTO specs VALUES('s','p',printf('%064d',1),1); UPDATE runs SET spec_id='s' WHERE run_id='r';")?;
    let mut tasks = Vec::new();
    for n in 0..601 {
        let id = format!("task-{n:04}");
        conn.execute("INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES(?1,'r','s','PENDING','qa',?2)",params![id,n])?;
        tasks.push(json!({"task_id":id,"state":"PENDING","ignored":"x".repeat(4096)}));
    }
    let seq = append(&conn, "plan.imported", json!({"tasks":tasks}))?;
    begin_new_generation(&conn, 1, seq)?;
    let mut previous = None;
    let mut commits = 0;
    loop {
        let before = conn.total_changes();
        let state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        let delta = conn.total_changes() - before;
        let stats = super::backfill::stats();
        assert_eq!(stats.rows, delta);
        assert!(stats.input + stats.carried <= 1 << 20, "{stats:?}");
        assert!(
            delta <= 500,
            "one backfill commit wrote {delta} derived rows"
        );
        commits += 1;
        if state.index_ready {
            break;
        }
        assert_eq!(state.indexed_through, 0, "incomplete source became visible");
        assert_eq!(state.pending_seq, Some(seq));
        assert_ne!(previous, Some(state.progress_key()));
        previous = Some(state.progress_key());
        assert!(commits < 200, "sub-key did not converge");
    }
    assert!(
        commits > 3,
        "large event must yield at sub-batch boundaries"
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM ui_task_facts WHERE birth=1 AND generation=2",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        601
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM ui_run_winner_facts WHERE generation=2",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[test]
fn test_064_01_cr044_large_source_late_error_never_publishes_partial_facts() -> R {
    for semantic in [false, true] {
        let mut conn = db()?;
        conn.execute_batch("INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
            INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('good','r','s','READY','qa',0,1)")?;
        let payload = if semantic {
            json!({"tasks":[{"task_id":"good","state":"READY","text":"x".repeat(2 << 20)},{"task_id":"absent","state":"READY"}]}).to_string()
        } else {
            format!(
                "{{\"tasks\":[{{\"task_id\":\"good\",\"state\":\"READY\",\"text\":\"{}\"}}],\"bad\": [1,]}}",
                "x".repeat(2 << 20)
            )
        };
        // Deliberate on-disk corruption fixture: the normal writer rejects malformed JSON.
        conn.execute_batch("PRAGMA ignore_check_constraints=ON")?;
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','bad-source','r','plan.imported',?1,'now')", [payload])?;
        conn.execute_batch("PRAGMA ignore_check_constraints=OFF")?;
        begin_new_generation(&conn, 1, 1)?;
        let generation = 2;
        let mut batches = 0;
        loop {
            let state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
            batches += 1;
            assert_eq!(
                conn.query_row(
                    "SELECT count(*) FROM ui_task_facts WHERE generation=?1",
                    [generation],
                    |r| r.get::<_, i64>(0)
                )?,
                0,
                "even valid early members remain unpublished when the complete source is invalid"
            );
            let stats = backfill::stats();
            assert!(
                stats.rows <= 500 && stats.input + stats.carried <= 1 << 20,
                "{stats:?}"
            );
            if state.index_ready {
                break;
            }
            assert!(batches < 100);
        }
        assert!(batches > 2);
        assert_eq!(
            conn.query_row(
                "SELECT effective FROM ui_event_index WHERE generation=?1 AND seq=1",
                [generation],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM events WHERE kind='runner.diagnostic'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_checkpoint_refuses_contradictory_parser_and_phase() -> R {
    for field in ["kind", "phase", "birth"] {
        let mut conn = db()?;
        let raw = json!({"text":"x".repeat(2 << 20)}).to_string();
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','large','r','adapter.item',?1,'now')", [raw])?;
        begin_new_generation(&conn, 1, 1)?;
        let state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        assert!(!state.index_ready);
        let mut key: Value =
            serde_json::from_str(state.pending_key.as_deref().ok_or("no checkpoint")?)?;
        match field {
            "kind" => key["parser"]["kind"] = json!("run.cancelled"),
            "phase" => key["phase"] = json!("winners"),
            _ => key["birth"] = json!(["wrong-run", -1, "skipped"]),
        }
        conn.execute(
            "UPDATE ui_index_generations SET pending_key=?1 WHERE generation=2",
            [key.to_string()],
        )?;
        assert!(
            matches!(
                backfill(&mut conn, &super::super::writer::Ctx::quiet()),
                Err(PersistError::IntegrityViolation(_))
            ),
            "invalid {field} cursor was accepted"
        );
        assert_eq!(status(&conn)?.indexed_through, 0);
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_birth_cursor_refuses_unbounded_limit() -> R {
    let conn = db()?;
    for limit in [-1, 0, 501] {
        assert!(
            reducer::birth_page(&conn, 1, "r", 0, &(0, String::new()), limit).is_err(),
            "invalid limit {limit}"
        );
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_all_legacy_repair_payloads_are_ambiguous() -> R {
    for reason in [
        "local_repairs_exhausted",
        "protocol_repairs_exhausted",
        "reverify_exhausted",
    ] {
        let payload = json!({"task_id":"D","reason":reason,"count":0,"limit":0,"attempt_id":"A","round_root":"round","fingerprint":"f"});
        assert!(
            reducer::classify("need_decision", &payload, Some("r")).is_err(),
            "legacy {reason} must not guess hold=false"
        );
    }
    Ok(())
}

#[test]
fn test_064_01_m4t03s5_956_version_1_checkpoint_carrying_handoff_tuple_is_refused() -> R {
    let mut conn = db()?;
    // One handoff.prepared source whose `from` tuple is larger than the 1 MiB input budget of a batch: the
    // batch stops inside the tuple, so the persisted checkpoint carries Shape::HandoffTuple.
    let payload = json!({"role":"developer","role_epoch":9,
        "from":{"role_epoch":7,"session_id":"raw-from","zz_pad":"x".repeat(2 << 20)},
        "to":{"role_epoch":9,"session_id":"raw-to"}});
    let seq: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r','handoff.prepared',?2,'now')",
        params![format!("event/{seq}"), payload.to_string()],
    )?;
    inserted(&conn, seq, Some("r"), "handoff.prepared", &payload)?;
    begin_new_generation(&conn, 1, seq)?;
    let state = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(!state.index_ready);
    assert_eq!(state.pending_seq, Some(seq));
    let mut key: Value =
        serde_json::from_str(state.pending_key.as_deref().ok_or("no checkpoint")?)?;
    let shapes: Vec<&str> = key["parser"]["frames"]
        .as_array()
        .ok_or("parser frames")?
        .iter()
        .map(|f| f["shape"].as_str().unwrap_or_default())
        .collect();
    assert!(
        shapes.contains(&"HandoffTuple"),
        "the fixture must stop inside the handoff tuple: {shapes:?}"
    );
    // A checkpoint written by a build whose Shape had no HandoffTuple variant says version 1; a version-1
    // checkpoint that carries the new shape is refused by the typed check, never resumed.
    key["version"] = json!(1);
    conn.execute(
        "UPDATE ui_index_generations SET pending_key=?1 WHERE generation=?2",
        params![key.to_string(), state.generation],
    )?;
    match backfill(&mut conn, &super::super::writer::Ctx::quiet()) {
        Err(PersistError::IntegrityViolation(m)) => {
            assert_eq!(m, "invalid UI source sub-checkpoint")
        }
        other => {
            return Err(format!(
                "a version-1 checkpoint carrying Shape::HandoffTuple was accepted: {other:?}"
            )
            .into());
        }
    }
    assert_eq!(status(&conn)?.indexed_through, 0);
    // The checkpoint this build writes for the same shape is version 2.
    conn.execute(
        "UPDATE ui_index_generations SET pending_key=?1 WHERE generation=?2",
        params![state.pending_key, state.generation],
    )?;
    let fresh: Value = serde_json::from_str(state.pending_key.as_deref().ok_or("no checkpoint")?)?;
    assert_eq!(fresh["version"], json!(2));
    let mut resumed = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    let mut batches = 1;
    while !resumed.index_ready {
        resumed = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        batches += 1;
        assert!(
            batches < 10,
            "the version-2 checkpoint must resume: {resumed:?}"
        );
    }
    assert_eq!(resumed.indexed_through, seq);
    assert_eq!(resumed.pending_key, None);
    Ok(())
}

fn append_as(conn: &Connection, event_id: &str, kind: &str, payload: Value) -> R<i64> {
    let seq: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r',?2,?3,'now')",
        params![event_id, kind, payload.to_string()],
    )?;
    inserted(conn, seq, Some("r"), kind, &payload)?;
    Ok(seq)
}

fn indexed(conn: &Connection, seq: i64) -> R<(i64, Option<String>)> {
    Ok(conn.query_row(
        "SELECT effective,(SELECT payload_json->>'detail' FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.source_seq')=?1) FROM ui_event_index WHERE generation=1 AND seq=?1",
        [seq],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

#[test]
fn test_064_01_cr044_legacy_round_closed_closes_verifiers_by_opened_identity() -> R {
    // M4T03S5-803 (Pi's probe): a `verification.round_closed` without the additive `tasks` object closes the
    // round's verifiers through the identity of its `verification.round_opened` event.
    let conn = db()?;
    conn.execute_batch("INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('rnd/task/qa','r','s','READY','qa',0,1);
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('rnd/task/reviewer','r','s','READY','reviewer',0,1);")?;
    let opened = append_as(
        &conn,
        "rnd/opened",
        "verification.round_opened",
        json!({"round_id":"rnd","tasks":{"qa":"rnd/task/qa","reviewer":"rnd/task/reviewer"}}),
    )?;
    let births: Vec<String> = conn
        .prepare("SELECT task_id FROM ui_task_facts WHERE generation=1 AND seq=?1 AND birth=1 ORDER BY task_id")?
        .query_map([opened], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(births, ["rnd/task/qa", "rnd/task/reviewer"]);
    for verifier in ["rnd/task/qa", "rnd/task/reviewer"] {
        append(
            &conn,
            "task.implemented",
            json!({"task_id":verifier,"task_transition":{"from":"READY","to":"IMPLEMENTED"}}),
        )?;
    }
    let head = |id: &str| -> R<String> {
        Ok(conn.query_row(
            "SELECT state FROM ui_task_heads WHERE generation=1 AND task_id=?1",
            [id],
            |r| r.get(0),
        )?)
    };
    assert_eq!(head("rnd/task/qa")?, "IMPLEMENTED");
    let closed = append(
        &conn,
        "verification.round_closed",
        json!({"round_id":"rnd","published":[]}),
    )?;
    assert_eq!(
        indexed(&conn, closed)?,
        (1, None),
        "the legacy close is projected"
    );
    assert_eq!(head("rnd/task/qa")?, "ACCEPTED");
    assert_eq!(head("rnd/task/reviewer")?, "ACCEPTED");
    // Negative: a legacy close whose round was never opened is diagnosed, never a guessed acceptance.
    let before: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic'",
        [],
        |r| r.get(0),
    )?;
    let unknown = append(
        &conn,
        "verification.round_closed",
        json!({"round_id":"no-such-round","published":[]}),
    )?;
    assert_eq!(
        indexed(&conn, unknown)?.0,
        0,
        "an unresolvable close is ineffective"
    );
    assert_eq!(
        indexed(&conn, unknown)?.1.as_deref(),
        Some("verification.round_closed: missing round no-such-round")
    );
    let after: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(after, before + 1);
    assert_eq!(
        head("rnd/task/qa")?,
        "ACCEPTED",
        "the failed close changes nothing"
    );
    // The same source replayed by backfill into a new generation agrees with the live projection.
    let mut conn = conn;
    begin_new_generation(&conn, 1, unknown)?;
    let mut rebuilt = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    let mut batches = 1;
    while !rebuilt.index_ready {
        rebuilt = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        batches += 1;
        assert!(batches < 10);
    }
    assert!(rebuilt.indexed_through >= unknown);
    let facts = |c: &Connection, g: i64| -> R<Vec<String>> {
        Ok(c.prepare("SELECT json_array(seq,task_id,birth,state) FROM ui_task_facts WHERE generation=?1 ORDER BY seq,task_id")?
            .query_map([g], |r| r.get(0))?.collect::<Result<_, _>>()?)
    };
    assert_eq!(facts(&conn, rebuilt.generation)?, facts(&conn, 1)?);
    let replayed: i64 = conn.query_row(
        "SELECT effective FROM ui_event_index WHERE generation=?1 AND seq=?2",
        params![rebuilt.generation, closed],
        |r| r.get(0),
    )?;
    assert_eq!(replayed, 1, "backfill projects the legacy close too");
    Ok(())
}

#[tokio::test]
async fn m4t03s5_801_backfill_error_is_published_to_index_progress() -> R {
    use crate::persistence::{Commit, FaultHooks, Intent, NewEvent, Options, Store, selftest};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[derive(Debug)]
    struct FailBackfill {
        in_backfill: AtomicBool,
        fail: AtomicBool,
    }
    impl FaultHooks for FailBackfill {
        fn before_job(&self, job: &'static str) {
            self.in_backfill
                .store(job == "UiBackfill", Ordering::SeqCst);
        }
        fn before_commit(&self) -> Result<(), PersistError> {
            if self.in_backfill.load(Ordering::SeqCst) && self.fail.load(Ordering::SeqCst) {
                return Err(PersistError::Storage(
                    "injected backfill failure 801".into(),
                ));
            }
            Ok(())
        }
    }

    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    std::fs::create_dir_all(path.parent().unwrap())?;
    let hooks = Arc::new(FailBackfill {
        in_backfill: AtomicBool::new(false),
        fail: AtomicBool::new(false),
    });
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: hooks.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    store.ensure_project("p", "/repo").await?;
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Record,
                project_id: "p".into(),
                run_id: None,
                event_id: "m4t03s5-801/seed".into(),
                kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                payload: json!({"reason": "seed"}),
            }],
            ..Commit::default()
        })
        .await?;
    let ended = store.writer_ended();
    drop(store);
    assert!(ended.await);

    // Put the store in a building (not-ready) generation so the next ui_backfill runs a real write tx.
    {
        let conn = Connection::open(&path)?;
        conn.execute(
            "UPDATE ui_index_generations SET active = 0, index_ready = 0 WHERE generation = 1",
            [],
        )?;
        conn.execute(
            "INSERT INTO ui_index_generations(generation, indexed_through, target_watermark, index_ready, active, access_version) VALUES(2, 0, 1, 0, 0, 5)",
            [],
        )?;
    }

    hooks.fail.store(true, Ordering::SeqCst);
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: hooks.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let progress = store.ui_index_changes();
    let err = store
        .ui_backfill()
        .await
        .expect_err("injected backfill error");
    assert!(err.to_string().contains("injected backfill failure 801"));

    let observed = progress.borrow().clone();
    assert!(
        matches!(&observed, Err(msg) if msg.contains("backfill") && msg.contains("injected backfill failure 801")),
        "M4T03S5-801: index_progress must carry ui_backfill()'s Err, got: {observed:?}"
    );

    // An unrelated commit while still not-ready must not erase the observed backfill error.
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Record,
                project_id: "p".into(),
                run_id: None,
                event_id: "m4t03s5-801/unrelated".into(),
                kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                payload: json!({"reason": "unrelated"}),
            }],
            ..Commit::default()
        })
        .await?;
    let after_commit = progress.borrow().clone();
    assert!(
        matches!(&after_commit, Err(msg) if msg.contains("injected backfill failure 801")),
        "M4T03S5-801: unrelated commit while not ready must preserve backfill error, got: {after_commit:?}"
    );

    // Clearing the fault lets backfill succeed and restores Ok(ready) in index_progress.
    hooks.fail.store(false, Ordering::SeqCst);
    let mut state = store.ui_backfill().await?;
    while !state.index_ready {
        state = store.ui_backfill().await?;
    }
    let final_observed = progress.borrow().clone();
    assert_eq!(final_observed, Ok(state));
    let ended = store.writer_ended();
    drop(store);
    assert!(ended.await);
    Ok(())
}

#[test]
fn m4t03s5_804_missing_boundary_on_ready_caught_up_generation_does_not_rebuild() -> R {
    let mut conn = db()?;
    conn.execute_batch("INSERT INTO iterations VALUES('missing-close-804','r',1)")?;
    for n in 1..=3 {
        append(&conn, "task.started", json!({"seq_hint": n}))?;
    }
    let before = status(&conn)?;
    assert!(before.index_ready);
    assert_eq!(before.generation, 1);

    let first = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(
        !first.index_ready,
        "missing authoritative close must refuse a ready index"
    );
    assert_eq!(
        first.generation, before.generation,
        "M4T03S5-804: ready, hole-free, caught-up generation missing only a boundary must take complete_boundaries, not rebuild into a new generation"
    );
    let gen_count: i64 = conn.query_row("SELECT count(*) FROM ui_index_generations", [], |r| {
        r.get(0)
    })?;
    assert_eq!(gen_count, 1, "must not create a replacement generation");
    let diag_count: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='ui_missing_close'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(diag_count, 1, "one ui_missing_close diagnostic recorded");

    // Retrying backfill indexes the diagnostic into the same generation without creating a new generation or duplicating the diagnostic.
    let second = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(!second.index_ready);
    assert_eq!(second.generation, before.generation);
    let third = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert_eq!(third, second);
    let diag_after: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='ui_missing_close'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(diag_after, 1);
    Ok(())
}

#[tokio::test]
async fn low20_r102_failed_hole_repair_on_ready_generation_keeps_error_in_watch() -> R {
    use super::super::FaultHooks;
    use super::super::selftest;
    use super::super::{Commit, Intent, NewEvent, Options, Store};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Debug)]
    struct FailBackfill {
        in_backfill: AtomicBool,
        fail: AtomicBool,
    }
    impl FaultHooks for FailBackfill {
        fn before_job(&self, job: &'static str) {
            self.in_backfill
                .store(job == "UiBackfill", Ordering::SeqCst);
        }
        fn before_commit(&self) -> Result<(), PersistError> {
            if self.in_backfill.load(Ordering::SeqCst) && self.fail.load(Ordering::SeqCst) {
                return Err(PersistError::Storage(
                    "injected backfill failure 801".into(),
                ));
            }
            Ok(())
        }
    }

    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    std::fs::create_dir_all(path.parent().unwrap())?;
    let hooks = Arc::new(FailBackfill {
        in_backfill: AtomicBool::new(false),
        fail: AtomicBool::new(false),
    });
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: hooks.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    store.ensure_project("p", "/repo").await?;
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Record,
                project_id: "p".into(),
                run_id: None,
                event_id: "low20-r102/seed".into(),
                kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                payload: json!({"reason": "seed"}),
            }],
            ..Commit::default()
        })
        .await?;
    let ready = store.ui_backfill().await?;
    assert!(ready.index_ready);
    assert_eq!(ready.generation, 1);

    // Introduce a hole in the ready generation so the next backfill must repair it.
    {
        let raw = Connection::open(&path)?;
        let deleted = raw.execute(
            "DELETE FROM ui_event_index WHERE generation = ?1 AND seq = ?2",
            params![ready.generation, ready.indexed_through],
        )?;
        assert_eq!(deleted, 1);
        assert!(has_holes(&raw, ready.generation, ready.indexed_through)?);
    }

    hooks.fail.store(true, Ordering::SeqCst);
    let err = store
        .ui_backfill()
        .await
        .expect_err("injected backfill failure must return Err");
    assert!(err.to_string().contains("injected backfill failure 801"));

    let watched = store.ui_index_changes().borrow().clone();
    assert!(
        watched.is_err(),
        "LOW20-R-102: failed hole-repair commit on an already ready generation must keep its error in ui_index_changes(), got {watched:?}"
    );
    // Host supervisor next-round condition: Err(_) means needs_work is true.
    let needs_work = match &watched {
        Ok(s) => !s.index_ready || s.indexed_through < s.target_watermark,
        Err(_) => true,
    };
    assert!(
        needs_work,
        "LOW20-R-102: Host supervisor must still see needs_work=true after failed repair"
    );

    // Clearing the fault and retrying backfill repairs into generation 2 and publishes Ok(ready).
    hooks.fail.store(false, Ordering::SeqCst);
    let mut repaired = store.ui_backfill().await?;
    for _ in 0..4 {
        if repaired.index_ready {
            break;
        }
        repaired = store.ui_backfill().await?;
    }
    assert!(repaired.index_ready);
    assert!(repaired.generation > ready.generation);
    assert_eq!(store.ui_index_changes().borrow().clone(), Ok(repaired));

    let ended = store.writer_ended();
    drop(store);
    assert!(ended.await);
    Ok(())
}

#[test]
fn low20_r104_damaged_derived_close_seq_with_authoritative_close_rebuilds() -> R {
    let mut conn = db()?;
    conn.execute_batch("INSERT INTO iterations VALUES('round-1','r',1)")?;
    append(&conn, "task.started", json!({"task_id": "p"}))?;
    let close = append(&conn, "iteration.completed", json!({"iteration": 1}))?;
    let prev = status(&conn)?;
    assert!(prev.index_ready);
    assert_eq!(prev.indexed_through, close);
    assert!(missing_boundary(&conn, prev.generation)?.is_none());

    // Simulate a damaged derived close_seq while the authoritative iteration.completed event
    // remains intact and there are no index holes.
    assert_eq!(
        conn.execute(
            "UPDATE ui_iteration_ranges SET close_seq = NULL WHERE generation = ?1 AND run_id = 'r' AND number = 1 AND close_seq = ?2",
            params![prev.generation, close],
        )?,
        1
    );
    assert!(missing_boundary(&conn, prev.generation)?.is_some());
    assert!(!has_holes(&conn, prev.generation, prev.indexed_through)?);

    let mut s = prev.clone();
    for _ in 1..=5 {
        s = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        if s.index_ready {
            break;
        }
    }
    assert!(
        s.index_ready,
        "LOW20-R-104: damaged derived close_seq with intact authoritative iteration.completed must be rebuilt, got {s:?}"
    );
    assert!(s.generation > prev.generation);
    assert!(missing_boundary(&conn, s.generation)?.is_none());
    let diag: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='ui_missing_close'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        diag, 0,
        "rebuilt derived boundary must not emit ui_missing_close"
    );
    Ok(())
}

#[test]
fn low20_r206_iteration_1_closed_iteration_2_missing_close_takes_804_path() -> R {
    let mut conn = db()?;
    conn.execute_batch(
        "INSERT INTO iterations VALUES('round-1','r',1);\
         INSERT INTO iterations VALUES('round-2','r',2);",
    )?;
    append(&conn, "task.started", json!({"task_id": "p"}))?;
    append(&conn, "iteration.completed", json!({"iteration": 1}))?;
    let prev = status(&conn)?;
    assert!(prev.index_ready);
    assert!(missing_boundary(&conn, prev.generation)?.is_some());
    assert!(!has_holes(&conn, prev.generation, prev.indexed_through)?);

    // Iteration 1 has an authoritative close, iteration 2 does not: backfill must take the
    // M4T03S5-804 path (no rebuild, invalidate + ui_missing_close diagnostic for iteration 2).
    let after = backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    assert!(
        !after.index_ready,
        "LOW20-R-206: missing authoritative close for iteration 2 must not stay ready"
    );
    assert_eq!(
        after.generation, prev.generation,
        "LOW20-R-206: must take 804 path without rebuilding a new generation"
    );
    let diag: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='ui_missing_close' AND json_extract(payload_json,'$.iteration')=2",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        diag, 1,
        "LOW20-R-206: must emit one ui_missing_close diagnostic for iteration 2"
    );
    Ok(())
}

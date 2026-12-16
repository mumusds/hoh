//! The activity projection read against a superseded or retried attempt's history (P2 ctxhist).
use super::*;
use crate::persistence::{Options, Store, selftest};
use rusqlite::Connection;
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

// Seed the writer's order, including the attempt id in the serving index.
// Read through getRun's transaction so the identity lookup is exercised too.
fn projection(prepared_epoch: Option<i64>, facts: &[(&str, Value)]) -> R<ActivityView> {
    projection_with(prepared_epoch, facts, |_| Ok(()))
}

fn projection_with(
    prepared_epoch: Option<i64>,
    facts: &[(&str, Value)],
    after_index: impl FnOnce(&Connection) -> R,
) -> R<ActivityView> {
    let session = prepared_epoch.map(|_| "sd");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let db = Connection::open(path)?;
    db.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES ('p','/repo','2026-12-03T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES ('s','p','{}',1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at)
           VALUES ('r','p','s','RUNNING','BUILD','2026-12-03T00:00:00Z');
         INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json)
           VALUES ('sd','claude','developer','1','{{}}');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
           VALUES ('t','r','s','ACCEPTED','developer',1);",
        "a".repeat(64)
    ))?;
    db.execute(
        "INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at)
           VALUES ('r','developer','claude',?1,1,1,'2026-12-03T00:00:00Z')",
        [session],
    )?;
    db.execute(
        "INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision)
           VALUES ('old','t',?1,'SETTLED',1,1,1),('a','t',?1,'SETTLED',1,1,1)",
        [session],
    )?;
    for (i, (kind, payload)) in facts.iter().enumerate() {
        db.execute(
            "INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at)
               VALUES ('p','r',?1,?2,?3,'2026-12-03T00:30:00Z')",
            params![format!("e{i}"), kind, payload.to_string()],
        )?;
        let seq = db.last_insert_rowid();
        db.execute(
            "INSERT INTO ui_event_index(generation,seq,run_id,attempt_id,role,role_epoch,kind)
               SELECT generation,?1,'r',?3,'developer',1,?2 FROM ui_index_generations WHERE active=1",
            params![seq, kind, payload["attempt_id"].as_str()],
        )?;
    }
    db.execute(
        "UPDATE ui_index_generations SET indexed_through=(SELECT max(seq) FROM events),
         target_watermark=(SELECT max(seq) FROM events) WHERE active=1",
        [],
    )?;
    if let Some(epoch) = prepared_epoch {
        // This committed row is ahead of the indexed facts. No in-flight
        // model can mask a missing lookup: the task is still READY.
        db.execute(
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
               VALUES ('next','r','s','READY','developer',2)",
            [],
        )?;
        db.execute(
            "INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision)
               VALUES ('b','next','sd','PREPARED',?1,1,1)",
            [epoch],
        )?;
    }
    after_index(&db)?;
    Ok(store.reader()?.run_projection("r")?.ok_or("run")?.15)
}

fn usage(current: bool, used: u64, cost: f64) -> (&'static str, Value) {
    (
        "public.activity",
        json!({
            "attempt_id":"a", "activity":"usage", "current":current, "model":"model-a",
            "usage":{"input_tokens":used,"context_used":used,"context_limit":100,"cost_usd":cost}
        }),
    )
}

fn developer(view: &ActivityView) -> R<&crate::verification::activity_view::RoleActivity> {
    view.bindings
        .iter()
        .find(|b| b.role == "developer" && b.role_epoch == 1)
        .ok_or_else(|| "missing developer epoch 1".into())
}

fn measurement(view: &ActivityView) -> R<(u64, u64, u64, f64)> {
    let ctx = developer(view)?.context.as_ref().ok_or("missing context")?;
    let cost = view
        .cost
        .known
        .iter()
        .find(|c| c.role == "developer" && c.role_epoch == 1)
        .ok_or("missing developer cost")?;
    Ok((ctx.used, ctx.limit, ctx.percent, cost.cost_usd))
}

// AC-014-01/04, ST4. The end transaction leaves RUNNING before writing the final 30/100.
#[test]
fn no_session_keeps_the_latest_attempts_final_usage() -> R {
    let view = projection(
        None,
        &[
            ("attempt.moved", json!({"attempt_id":"a","to":"RUNNING"})),
            usage(true, 25, 1.25),
            usage(false, 30, 2.0),
            ("attempt.moved", json!({"attempt_id":"a","to":"SETTLED"})),
        ],
    )?;
    assert_eq!(measurement(&view)?, (30, 100, 30, 2.0));
    assert_eq!(developer(&view)?.state.as_deref(), Some("idle"));
    Ok(())
}

// AC-014-03/04. Neither start is visible. The last event is from the older
// attempt, even though both samples were written after leaving RUNNING.
#[test]
fn no_session_full_window_uses_creation_order() -> R {
    let mut facts = vec![usage(true, 25, 1.25); WINDOW - 2];
    facts.push(usage(false, 30, 2.0));
    let mut late = usage(false, 90, 1.7);
    late.1["attempt_id"] = json!("old");
    facts.push(late);
    let view = projection(None, &facts)?;
    assert_eq!(measurement(&view)?, (30, 100, 30, 2.0));
    Ok(())
}

// AC-014-04, ST5. A shared session id cannot make epoch 2 the owner
// of the epoch-1 binding. The epoch-1 measurement must remain visible.
#[test]
fn newest_session_row_of_another_epoch_is_excluded() -> R {
    let view = projection(Some(2), &[usage(true, 25, 1.25)])?;
    let row = developer(&view)?;
    assert_eq!(row.resolved_model.as_deref(), Some("model-a"));
    assert_eq!(measurement(&view)?, (25, 100, 25, 1.25));
    Ok(())
}

// AC-014-01/03. Same epoch, same session, no facts from B yet. B's
// PREPARED row must supersede the visible sample even with a null model.
#[test]
fn prepared_attempt_owns_the_binding_before_its_first_event() -> R {
    let view = projection(Some(1), &[usage(true, 25, 1.25)])?;
    let row = developer(&view)?;
    assert_eq!(row.resolved_model, None);
    assert!(row.context.is_none());
    assert_eq!(row.context_unknown_reason.as_deref(), Some("no_usage"));
    assert_eq!(row.last_activity_at, "unknown");
    assert!(view.cost.known.is_empty());
    assert!(
        view.cost
            .missing
            .iter()
            .any(|c| { c.role == "developer" && c.role_epoch == 1 && c.reason == "no_usage" })
    );
    Ok(())
}

// AC-014-01/03/04, CTXHIST-R-200. No session, no in-flight read (task
// ACCEPTED), and exactly 256 indexed samples of A. B has no events at H.
#[test]
fn no_session_newer_attempt_outside_the_window_owns_the_binding() -> R {
    let facts = vec![usage(true, 25, 1.25); 256];
    let view = projection_with(None, &facts, |db| {
        db.execute(
            "INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision,resolved_model)
             VALUES ('b','t',NULL,'RUNNING',1,1,1,'model-b')",
            [],
        )?;
        let newer: bool = db.query_row(
            "SELECT b.rowid > a.rowid FROM attempts a, attempts b WHERE a.attempt_id='a' AND b.attempt_id='b'",
            [],
            |r| r.get(0),
        )?;
        assert!(newer);
        Ok(())
    })?;
    let row = developer(&view)?;
    eprintln!("developer={row:?} cost={:?}", view.cost);
    assert_eq!(row.resolved_model.as_deref(), Some("model-b"));
    assert!(row.context.is_none());
    assert_eq!(row.context_unknown_reason.as_deref(), Some("no_usage"));
    assert!(view.cost.known.is_empty());
    assert!(
        view.cost
            .missing
            .iter()
            .any(|c| { c.role == "developer" && c.role_epoch == 1 && c.reason == "no_usage" })
    );
    assert_eq!(row.last_activity_at, "unknown");
    assert_eq!(row.state, None);
    Ok(())
}

// AC-014-04. A concurrent reader can keep running after a newer attempt
// takes ownership. The old pid does not prove that the new attempt is alive.
#[test]
fn a_new_owner_without_a_pid_does_not_inherit_process_alive() -> R {
    let view = projection_with(None, &[usage(true, 25, 1.25)], |db| {
        db.execute_batch(
            "UPDATE tasks SET state='RUNNING' WHERE task_id='t';
             UPDATE attempts SET state='RUNNING',pid=42 WHERE attempt_id='a';
             INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
               VALUES ('b','t','PREPARED',1,1,1);",
        )?;
        Ok(())
    })?;
    let row = developer(&view)?;
    assert_eq!((row.state.as_deref(), row.reason.as_deref()), (None, None));
    assert_eq!(row.last_activity_at, "unknown");
    Ok(())
}

// Session ownership has priority even when its model is still NULL.
#[test]
fn matching_session_wins_over_a_newer_unbound_attempt() -> R {
    let view = projection_with(Some(1), &[usage(true, 25, 1.25)], |db| {
        db.execute(
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,resolved_model)
               VALUES ('c','t','RUNNING',1,1,1,'model-c')",
            [],
        )?;
        Ok(())
    })?;
    let row = developer(&view)?;
    assert_eq!(row.resolved_model, None);
    assert_eq!(row.context_unknown_reason.as_deref(), Some("no_usage"));
    assert_eq!(row.last_activity_at, "unknown");
    Ok(())
}

// AC-014-04 / CTXHIST-R-300. A still runs when the round waits a third
// task. B owns the binding, so its terminal move is the last activity.
#[test]
fn test_014_04_running_peer_excludes_the_queue_and_its_time() -> R {
    let start = (
        "attempt.moved",
        json!({"attempt_id":"a","from":"STARTING","to":"RUNNING"}),
    );
    let view = projection_with(None, &[start], |db| {
        db.execute_batch(
            r#"UPDATE tasks SET state='RUNNING' WHERE task_id='t';
               UPDATE attempts SET state='RUNNING',pid=42,resolved_model='row-a' WHERE attempt_id='a';
               UPDATE events SET created_at='2026-12-03T00:40:00Z' WHERE event_id='e0';
               INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
                 VALUES ('t2','r','s','ACCEPTED','developer',2),('t3','r','s','READY','developer',3);
               INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,resolved_model)
                 VALUES ('b','t2','SETTLED',1,1,1,'row-b');
               INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at)
                 VALUES ('p','r','end-b','attempt.moved','{"attempt_id":"b","from":"RUNNING","to":"SETTLED"}','2026-12-03T00:50:00Z'),
                        ('p','r','round','schedule.round','{"waited":["t3"]}','2026-12-03T00:55:00Z');
               INSERT INTO ui_event_index(generation,seq,run_id,attempt_id,role,role_epoch,kind)
                 SELECT generation,seq,'r','b','developer',1,kind FROM ui_index_generations,events
                   WHERE active=1 AND event_id='end-b';
               INSERT INTO ui_event_index(generation,seq,run_id,kind)
                 SELECT generation,seq,'r',kind FROM ui_index_generations,events
                   WHERE active=1 AND event_id='round';
               UPDATE ui_index_generations SET indexed_through=(SELECT max(seq) FROM events),
                 target_watermark=(SELECT max(seq) FROM events) WHERE active=1;"#,
        )?;
        Ok(())
    })?;
    let row = developer(&view)?;
    assert_eq!(row.resolved_model.as_deref(), Some("row-b"));
    assert_eq!(
        (row.state.as_deref(), row.last_activity_at.as_str()),
        (Some("idle"), "2026-12-03T00:50:00Z")
    );
    Ok(())
}

// AC-014-01/03 / CTXHIST-R-301. The newest session row belongs to X.
// The fallback must still find A's own model and 25/100 measurement.
fn foreign_session(run: &str, role: &str) -> R {
    let view = projection_with(None, &vec![usage(true, 25, 1.25); 256], |db| {
        db.execute_batch(
            "UPDATE role_bindings SET session_id='sd' WHERE run_id='r' AND role='developer';
             UPDATE attempts SET session_id='sd' WHERE attempt_id='a';
             INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at)
               VALUES ('r2','p','s','RUNNING','BUILD','2026-12-03T00:00:00Z');",
        )?;
        db.execute(
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
               VALUES ('tx',?1,'s','ACCEPTED',?2,2)",
            params![run, role],
        )?;
        db.execute(
            "INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision,resolved_model)
               VALUES ('x','tx','sd','RUNNING',1,1,1,'model-x')",
            [],
        )?;
        Ok(())
    })?;
    let row = developer(&view)?;
    assert_eq!(row.resolved_model.as_deref(), Some("model-a"));
    assert_eq!(measurement(&view)?, (25, 100, 25, 1.25));
    assert_eq!(row.last_activity_at, "2026-12-03T00:30:00Z");
    Ok(())
}

#[test]
fn test_014_03_session_of_another_run_is_excluded() -> R {
    foreign_session("r2", "developer")
}

#[test]
fn test_014_03_session_of_another_role_is_excluded() -> R {
    foreign_session("r", "qa")
}

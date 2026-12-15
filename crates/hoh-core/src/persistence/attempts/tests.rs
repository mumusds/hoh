//! Sessions and attempts through the store: the attempt machine, its events, and the typed reads.

use super::*;
use crate::persistence::{Change, Options, StateCas, Store, selftest};
use std::path::{Path, PathBuf};

type R = Result<(), Box<dyn std::error::Error>>;

fn open(dir: &tempfile::TempDir) -> Result<(Store, PathBuf), PersistError> {
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    Ok((Store::open(&path, options)?, path))
}

fn seed(path: &Path) -> R {
    Connection::open(path)?.execute_batch(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-04T00:00:00Z');
         INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES ('R', 'p1', 's1', 'RUNNING', 'AUTO', '2026-11-04T00:00:00Z');
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES ('T1', 'R', 's1', 'LEASED', 'developer', 1);",
    )?;
    Ok(())
}

fn session(native: Option<&str>) -> Session {
    Session {
        session_id: "S1".to_owned(),
        agent: "claude".to_owned(),
        role: "developer".to_owned(),
        native_id: native.map(str::to_owned),
        native_path: None,
        agent_version: "2.1.318".to_owned(),
        capabilities: json!({"structured_events": true, "resume": true}),
    }
}

fn attempt() -> NewAttempt {
    NewAttempt {
        attempt_id: "A1".to_owned(),
        task_id: "T1".to_owned(),
        session_id: Some("S1".to_owned()),
        role_epoch: 1,
        host_epoch: 1,
        config_revision: 0,
        agent: Some("claude".to_owned()),
    }
}

fn step(from: AttemptState, to: AttemptState, facts: AttemptFacts) -> AttemptMove {
    AttemptMove {
        attempt_id: "A1".to_owned(),
        from,
        to,
        facts,
    }
}

#[test]
fn test_064_01_cr044_started_at_update_backstop() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    // Install the very same writer-connection guards as Store::open_checked.
    crate::persistence::guard_append_only(&conn)?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
        INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');
        INSERT INTO tasks(task_id,run_id,state,role,writer,kind,created_seq) VALUES('t','r','READY','cto',1,'spec_draft',1);
        INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','PREPARED',1,1,1);
        UPDATE attempts SET started_at='2026-11-28T00:00:00Z' WHERE attempt_id='a';")?;
    conn.execute(
        "UPDATE attempts SET started_at='2026-11-28T00:00:00Z' WHERE attempt_id='a'",
        [],
    )?;
    for value in [None, Some("2026-11-28T00:00:01Z")] {
        let error = conn
            .execute(
                "UPDATE attempts SET state='STARTING', started_at=?1 WHERE attempt_id='a'",
                [value],
            )
            .expect_err("raw update must preserve start");
        assert!(matches!(
            crate::persistence::sqlite_error(error),
            PersistError::IntegrityViolation(_)
        ));
        assert_eq!(
            conn.query_row(
                "SELECT state,started_at FROM attempts WHERE attempt_id='a'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            )?,
            ("PREPARED".into(), "2026-11-28T00:00:00Z".into())
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_attempt_moves_along_the_table_with_its_facts_and_events() -> R {
    use AttemptState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.upsert_session(session(None)).await?;
    store.create_attempt(attempt()).await?;
    let reader = store.reader()?;
    assert_eq!(reader.attempt("A1")?.map(|a| a.state), Some(Prepared));
    store
        .move_attempt(step(
            Prepared,
            Starting,
            AttemptFacts {
                started_at: Some("2026-11-04T00:00:01Z".to_owned()),
                ..AttemptFacts::default()
            },
        ))
        .await?;
    store
        .move_attempt(step(
            Starting,
            Running,
            AttemptFacts {
                pid: Some(4242),
                ..AttemptFacts::default()
            },
        ))
        .await?;
    // A resumed session writes its row again; there is still one row, now with the native id.
    store.upsert_session(session(Some("native-1"))).await?;
    store
        .move_attempt(step(
            Running,
            Settled,
            AttemptFacts {
                ended_at: Some("2026-11-04T00:00:09Z".to_owned()),
                resolved_model: Some("claude-x".to_owned()),
                usage: Some(json!({"input_tokens": 3})),
                cost_usd: Some(0.01),
                raw_log_path: Some("/logs/A1".to_owned()),
                ..AttemptFacts::default()
            },
        ))
        .await?;
    let row = reader.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(
        (
            row.state,
            row.pid,
            row.started_at.as_deref(),
            row.resolved_model.as_deref()
        ),
        (
            Settled,
            Some(4242),
            Some("2026-11-04T00:00:01Z"),
            Some("claude-x")
        )
    );
    assert_eq!(row.usage, Some(json!({"input_tokens": 3})));
    assert_eq!(
        (row.cost_usd, row.raw_log_path.as_deref()),
        (Some(0.01), Some("/logs/A1"))
    );
    let s = reader.session("S1")?.ok_or("no session")?;
    assert_eq!(s.native_id.as_deref(), Some("native-1"));
    let sessions: i64 =
        Connection::open(&path)?.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))?;
    assert_eq!(sessions, 1);
    let kinds: Vec<(String, Value)> = reader.events("R")?;
    assert_eq!(
        kinds
            .iter()
            .map(|(k, p)| format!("{k}:{}", p["to"].as_str().unwrap_or("PREPARED")))
            .collect::<Vec<_>>(),
        [
            "attempt.created:PREPARED",
            "attempt.moved:STARTING",
            "attempt.moved:RUNNING",
            "attempt.moved:SETTLED",
            // The shared rule of completion (docs/adr/ADR-025.md decision 3); it names no state.
            "task.implemented:PREPARED"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn moves_outside_the_table_or_from_another_state_write_nothing() -> R {
    use AttemptState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.upsert_session(session(None)).await?;
    store.create_attempt(attempt()).await?;
    let events = || store.reader().and_then(|r| r.events("R")).map(|e| e.len());
    // PREPARED never becomes UNKNOWN_EFFECT: nothing external has happened yet.
    match store
        .move_attempt(step(Prepared, UnknownEffect, AttemptFacts::default()))
        .await
    {
        Err(PersistError::IllegalTransition {
            entity: Entity::Attempt,
            ..
        }) => {}
        other => return Err(format!("PREPARED -> UNKNOWN_EFFECT: {other:?}").into()),
    }
    match store
        .move_attempt(step(Running, Settled, AttemptFacts::default()))
        .await
    {
        Err(e @ PersistError::StaleState { .. }) => {
            assert!(e.to_string().contains("PREPARED"), "{e}")
        }
        other => return Err(format!("stale move: {other:?}").into()),
    }
    // A move from another state is stale even when its pair is outside the table too: the caller's view is old.
    match store
        .move_attempt(step(Settled, Starting, AttemptFacts::default()))
        .await
    {
        Err(PersistError::StaleState { actual, .. }) => {
            assert_eq!(actual.as_deref(), Some("PREPARED"))
        }
        other => return Err(format!("stale and illegal move: {other:?}").into()),
    }
    let mut unknown = step(Prepared, Starting, AttemptFacts::default());
    unknown.attempt_id = "nope".to_owned();
    assert!(matches!(
        store.move_attempt(unknown).await,
        Err(PersistError::StaleState { actual: None, .. })
    ));
    // An attempt event is recorded once under its name.
    store
        .attempt_event(
            "A1",
            "diag-1",
            crate::kinds::ProducedEventKind::AdapterDiagnostic,
            json!({"line": "not json"}),
        )
        .await?;
    assert!(matches!(
        store
            .attempt_event(
                "A1",
                "diag-1",
                crate::kinds::ProducedEventKind::AdapterDiagnostic,
                json!({})
            )
            .await,
        Err(PersistError::IntegrityViolation(_))
    ));
    assert!(matches!(
        store
            .attempt_event(
                "A9",
                "diag-1",
                crate::kinds::ProducedEventKind::AdapterDiagnostic,
                json!({})
            )
            .await,
        Err(PersistError::IntegrityViolation(_))
    ));
    // A long event name gives a bounded id and leaves the writer working (M1T03R-06).
    store
        .attempt_event(
            "A1",
            &"n".repeat(400),
            crate::kinds::ProducedEventKind::AdapterDiagnostic,
            json!({}),
        )
        .await?;
    let before = events()?;
    // A terminal attempt stays terminal; a retry is a new attempt.
    store
        .move_attempt(step(Prepared, Failed, AttemptFacts::default()))
        .await?;
    let after_fail = events()?;
    assert!(matches!(
        store
            .move_attempt(step(Failed, Starting, AttemptFacts::default()))
            .await,
        Err(PersistError::IllegalTransition { .. })
    ));
    assert_eq!(events()?, after_fail);
    assert_eq!(after_fail, before + 1);
    // Attempts have no revision, so the generic compare-and-set refuses them.
    let touch = Commit {
        cas: vec![StateCas {
            id: "A1".to_owned(),
            expected_revision: 0,
            change: Change::Touch(Entity::Attempt),
        }],
        ..Commit::default()
    };
    assert!(matches!(
        store.commit(touch).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    // An attempt of an unknown task is refused whole.
    let mut orphan = attempt();
    orphan.attempt_id = "A2".to_owned();
    orphan.task_id = "T9".to_owned();
    assert!(matches!(
        store.create_attempt(orphan).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    assert_eq!(store.reader()?.attempt("A2")?, None);
    assert_eq!(events()?, after_fail);
    Ok(())
}

#[tokio::test]
async fn a_cancel_and_the_end_are_decided_under_one_latch() -> R {
    use AttemptState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.upsert_session(session(None)).await?;
    let to_running = |id: &str| -> [AttemptMove; 2] {
        let mut a = step(Prepared, Starting, AttemptFacts::default());
        let mut b = step(Starting, Running, AttemptFacts::default());
        a.attempt_id = id.to_owned();
        b.attempt_id = id.to_owned();
        [a, b]
    };
    let settle = |id: &str| {
        let mut m = step(
            Running,
            Settled,
            AttemptFacts {
                failure_reason: Some("ignored when cancelled".to_owned()),
                resolved_model: Some("m".to_owned()),
                ..AttemptFacts::default()
            },
        );
        m.attempt_id = id.to_owned();
        m
    };
    // A cancel requested before the end makes the end CANCELLED, keeping its other facts.
    store.create_attempt(attempt()).await?;
    for m in to_running("A1") {
        store.move_attempt(m).await?;
    }
    let latch = CancelLatch::new();
    assert_eq!(latch.request(), CancelReceipt::Accepted);
    assert!(latch.is_requested());
    assert_eq!(store.end_attempt(settle("A1"), &latch).await?, Cancelled);
    let row = store.reader()?.attempt("A1")?.ok_or("no A1")?;
    assert_eq!(
        (
            row.state,
            row.cancel_requested,
            row.failure_reason.as_deref(),
            row.resolved_model.as_deref()
        ),
        (Cancelled, true, None, Some("m"))
    );
    // After the end a cancel is refused.
    assert_eq!(latch.request(), CancelReceipt::AlreadyEnded);
    // Without a cancel the end is the one asked for; a failed end leaves the latch open.
    let mut second = attempt();
    second.attempt_id = "A2".to_owned();
    store.create_attempt(second).await?;
    let latch = CancelLatch::new();
    let mut stale = settle("A2");
    stale.from = Starting;
    assert!(matches!(
        store.end_attempt(stale, &latch).await,
        Err(PersistError::StaleState { .. })
    ));
    for m in to_running("A2") {
        store.move_attempt(m).await?;
    }
    assert_eq!(store.end_attempt(settle("A2"), &latch).await?, Settled);
    assert_eq!(latch.request(), CancelReceipt::AlreadyEnded);
    assert!(!latch.is_requested());
    let row = store.reader()?.attempt("A2")?.ok_or("no A2")?;
    assert_eq!((row.state, row.cancel_requested), (Settled, false));
    // Only an end goes through the latch.
    let mut third = attempt();
    third.attempt_id = "A3".to_owned();
    store.create_attempt(third).await?;
    let mut not_an_end = step(Prepared, Starting, AttemptFacts::default());
    not_an_end.attempt_id = "A3".to_owned();
    assert!(matches!(
        store.end_attempt(not_an_end, &CancelLatch::new()).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    // A waiter wakes on the request.
    let latch = CancelLatch::new();
    let waiter = latch.clone();
    let woke = tokio::spawn(async move { waiter.requested().await });
    latch.request();
    tokio::time::timeout(std::time::Duration::from_secs(5), woke).await??;
    Ok(())
}

/// A cancelled end clears a failure reason stored by an earlier move, in the row as in its event (M1T03R-16).
#[tokio::test]
async fn a_cancelled_end_clears_an_earlier_failure_reason() -> R {
    use AttemptState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.upsert_session(session(None)).await?;
    store.create_attempt(attempt()).await?;
    store
        .move_attempt(step(Prepared, Starting, AttemptFacts::default()))
        .await?;
    store
        .move_attempt(step(
            Starting,
            UnknownEffect,
            AttemptFacts {
                failure_reason: Some("lost the agent".to_owned()),
                ..AttemptFacts::default()
            },
        ))
        .await?;
    let latch = CancelLatch::new();
    assert_eq!(latch.request(), CancelReceipt::Accepted);
    let end = step(
        UnknownEffect,
        Failed,
        AttemptFacts {
            failure_reason: Some("diagnosed".to_owned()),
            ..AttemptFacts::default()
        },
    );
    assert_eq!(store.end_attempt(end, &latch).await?, Cancelled);
    let row = store.reader()?.attempt("A1")?.ok_or("no A1")?;
    assert_eq!(
        (row.state, row.cancel_requested, row.failure_reason),
        (Cancelled, true, None)
    );
    let events = store.reader()?.events("R")?;
    let (_, last) = events.last().ok_or("no events")?;
    assert_eq!(
        (&last["to"], &last["failure_reason"]),
        (&json!("CANCELLED"), &Value::Null)
    );
    Ok(())
}

/// UNKNOWN_EFFECT ends a turn too (the reconciler settles it later): the latch closes, and an accepted cancel still
/// wins (M1T04R-07).
#[tokio::test]
async fn a_turn_can_end_with_an_unknown_effect() -> R {
    use AttemptState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.upsert_session(session(None)).await?;
    for id in ["A1", "A2"] {
        let mut a = attempt();
        a.attempt_id = id.to_owned();
        store.create_attempt(a).await?;
        for (from, to) in [(Prepared, Starting), (Starting, Running)] {
            let mut m = step(from, to, AttemptFacts::default());
            m.attempt_id = id.to_owned();
            store.move_attempt(m).await?;
        }
    }
    let unknown = |id: &str| {
        let mut m = step(
            Running,
            UnknownEffect,
            AttemptFacts {
                ended_at: Some("2026-11-04T00:00:09Z".to_owned()),
                failure_reason: Some("PROTOCOL_INCOMPLETE".to_owned()),
                ..AttemptFacts::default()
            },
        );
        m.attempt_id = id.to_owned();
        m
    };
    let latch = CancelLatch::new();
    assert_eq!(
        store.end_attempt(unknown("A1"), &latch).await?,
        UnknownEffect
    );
    let row = store.reader()?.attempt("A1")?.ok_or("no A1")?;
    assert_eq!(
        (
            row.state,
            row.failure_reason.as_deref(),
            row.ended_at.is_some()
        ),
        (UnknownEffect, Some("PROTOCOL_INCOMPLETE"), true)
    );
    assert_eq!(latch.request(), CancelReceipt::AlreadyEnded);
    let latch = CancelLatch::new();
    latch.request();
    assert_eq!(store.end_attempt(unknown("A2"), &latch).await?, Cancelled);
    Ok(())
}

/// M4T06S2-102 (CR-028 F13 row 2): attempt.created carries the session the attempt is created bound to, so the UI
/// index, which reads identities only from immutable event facts (M4T09R-002), files the event under that session.
/// The role and role_epoch stay the immutable task/attempt facts the index joins.
#[tokio::test]
async fn s2_fix1_attempt_created_names_its_creation_session() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES ('T2', 'R', 's1', 'LEASED', 'developer', 2);",
    )?;
    store.upsert_session(session(None)).await?;
    store.create_attempt(attempt()).await?;
    store
        .create_attempt(NewAttempt {
            attempt_id: "A2".to_owned(),
            task_id: "T2".to_owned(),
            session_id: None,
            ..attempt()
        })
        .await?;
    let reader = store.reader()?;
    let created: Vec<_> = reader
        .events_after(0, 100)?
        .into_iter()
        .filter(|e| e.kind.as_str() == "attempt.created")
        .collect();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0].payload["attempt_id"], "A1");
    assert_eq!(created[0].payload["session_id"], "S1");
    assert_eq!(created[1].payload["attempt_id"], "A2");
    assert!(
        created[1].payload.get("session_id").is_none(),
        "no session at creation: none is named"
    );
    let watermark = reader.max_seq()?;
    let ids = reader.ui_identities("R", watermark)?;
    let a1 = ids
        .iter()
        .find(|i| i.seq == created[0].seq)
        .ok_or("A1 index row")?;
    assert_eq!(a1.session_id.as_deref(), Some("S1"));
    assert_eq!(a1.attempt_id.as_deref(), Some("A1"));
    assert_eq!(a1.role.as_deref(), Some("developer"));
    assert_eq!(a1.role_epoch, Some(1));
    let a2 = ids
        .iter()
        .find(|i| i.seq == created[1].seq)
        .ok_or("A2 index row")?;
    assert_eq!(a2.session_id, None);
    Ok(())
}

fn settle(id: &str, usage: Value) -> AttemptMove {
    AttemptMove {
        attempt_id: id.to_owned(),
        from: AttemptState::Running,
        to: AttemptState::Settled,
        facts: AttemptFacts {
            ended_at: Some("2026-11-04T00:00:09Z".to_owned()),
            usage: Some(usage),
            ..AttemptFacts::default()
        },
    }
}

async fn running(store: &Store, id: &str, task: &str) -> R {
    store
        .create_attempt(NewAttempt {
            attempt_id: id.to_owned(),
            task_id: task.to_owned(),
            session_id: Some("S1".to_owned()),
            role_epoch: 1,
            host_epoch: 1,
            config_revision: 0,
            agent: Some("claude".to_owned()),
        })
        .await?;
    store
        .move_attempt(AttemptMove {
            attempt_id: id.to_owned(),
            from: AttemptState::Prepared,
            to: AttemptState::Starting,
            facts: AttemptFacts {
                started_at: Some("2026-11-04T00:00:01Z".to_owned()),
                ..AttemptFacts::default()
            },
        })
        .await?;
    store
        .move_attempt(AttemptMove {
            attempt_id: id.to_owned(),
            from: AttemptState::Starting,
            to: AttemptState::Running,
            facts: AttemptFacts {
                pid: Some(7),
                ..AttemptFacts::default()
            },
        })
        .await?;
    Ok(())
}

fn claude_tokens(usage: &Value) -> f64 {
    [
        "input_tokens",
        "output_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .map(|key| usage.get(*key).and_then(Value::as_f64).unwrap_or(0.0))
    .sum()
}

/// T3 / T5 / BNTK-R-100 resume and R-105. Run 5 masked frames, session a262a7.
/// A1 modelUsage is 2+20+12001+10023 = 22046, total_cost_usd 0.0829922 (a fresh attempt, so that
/// is its consumption). A2 modelUsage is 6+40+34025+10070 = 44141 and total_cost_usd 0.088189,
/// both including A1. This attempt is 44141-22046 = 22095 tokens and
/// 0.088189-0.0829922 = 0.0051968 usd. A2 is a different task on the same native session: the
/// baseline is not this task's own rows.
#[tokio::test]
async fn a_resumed_claude_session_stores_only_this_attempts_tokens_and_cost() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    Connection::open(&path)?.execute(
        "INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES ('T2', 'R', 's1', 'LEASED', 'developer', 2)",
        [],
    )?;
    store.upsert_session(session(Some("a262a7"))).await?;
    running(&store, "A1", "T1").await?;
    store
        .move_attempt(settle(
            "A1",
            json!({
                "input_tokens": 22046,
                "output_tokens": 0,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 0,
                "reported_cost_usd": 0.0829922
            }),
        ))
        .await?;
    running(&store, "A2", "T2").await?;
    store
        .move_attempt(settle(
            "A2",
            json!({
                "hoh_attempt_account": {
                    "kind": "claude",
                    "cumulative_tokens": 44141,
                    "cumulative_cost_usd": 0.088189,
                    "native_session": "a262a7"
                }
            }),
        ))
        .await?;
    let row = store.reader()?.attempt("A2")?.ok_or("no attempt")?;
    let usage = row
        .usage
        .ok_or("resumed session cumulative was stored whole or dropped")?;
    assert!(
        usage.get("hoh_attempt_account").is_none(),
        "the session cumulative marker was persisted: {usage}"
    );
    assert_eq!(
        claude_tokens(&usage),
        22095.0,
        "44141 - 22046 = 22095; stored {usage}"
    );
    let cost = usage["reported_cost_usd"].as_f64().unwrap_or(-1.0);
    let expected_cost = 0.088189 - 0.0829922;
    assert!(
        (cost - expected_cost).abs() < 1e-12,
        "0.088189 - 0.0829922 = 0.0051968; stored {cost}"
    );
    Ok(())
}

/// T2. A resumed Codex exec thread reports no earlier total inside the process. The previous
/// attempt on the same native thread persisted 324744 (the live pair's first total). This
/// attempt's thread total is 713484, so its own work is 713484 - 324744 = 388740. The previous
/// attempt is another task. No previous row: unknown, not the whole total.
#[tokio::test]
async fn a_resumed_exec_thread_stores_only_its_own_delta() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    Connection::open(&path)?.execute(
        "INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES ('T2', 'R', 's1', 'LEASED', 'developer', 2)",
        [],
    )?;
    store.upsert_session(session(Some("thread-live"))).await?;
    running(&store, "A1", "T1").await?;
    store
        .move_attempt(settle("A1", json!({"total": {"totalTokens": 324744}})))
        .await?;
    running(&store, "A2", "T2").await?;
    store
        .move_attempt(settle(
            "A2",
            json!({
                "hoh_attempt_account": {
                    "kind": "codex-exec",
                    "cumulative_tokens": 713484,
                    "native_session": "thread-live"
                }
            }),
        ))
        .await?;
    let row = store.reader()?.attempt("A2")?.ok_or("no attempt")?;
    let usage = row
        .usage
        .ok_or("resumed thread total was stored whole or dropped")?;
    let tokens = if let Some(total) = usage.pointer("/total/totalTokens").and_then(Value::as_f64) {
        total
    } else {
        usage
            .get("input_tokens")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            + usage
                .get("output_tokens")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
    };
    assert_eq!(
        tokens, 388_740.0,
        "713484 - 324744 = 388740; stored {usage}"
    );
    Ok(())
}

/// T2 / T3. A resumed account whose earlier total is not in the store is unknown. The marker
/// must not be persisted, and the whole cumulative must not be counted.
#[tokio::test]
async fn a_resumed_attempt_with_no_baseline_stays_unknown() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.upsert_session(session(Some("a262a7"))).await?;
    running(&store, "A1", "T1").await?;
    store
        .move_attempt(settle(
            "A1",
            json!({
                "hoh_attempt_account": {
                    "kind": "claude",
                    "cumulative_tokens": 44141,
                    "cumulative_cost_usd": 0.088189,
                    "native_session": "a262a7"
                }
            }),
        ))
        .await?;
    let row = store.reader()?.attempt("A1")?.ok_or("no attempt")?;
    assert!(
        row.usage.is_none(),
        "no baseline, but stored {:?}",
        row.usage
    );
    Ok(())
}

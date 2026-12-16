//! Sessions and attempts through the store: the attempt machine, its events, and the typed reads.

use super::*;
use crate::persistence::{Change, Options, StateCas, Store, selftest};
use std::path::{Path, PathBuf};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

/// Second `offset` of the ten seconds attempt `A<n>` runs in: a session's turns run one after another, A1 from :10 to
/// :19, A2 from :20 to :29.
fn second(id: &str, offset: u32) -> String {
    let n: u32 = id[1..].parse().expect("an attempt named A<n>");
    format!("2026-11-04T00:00:{:02}Z", n * 10 + offset)
}

fn settle(id: &str, usage: Value) -> AttemptMove {
    AttemptMove {
        attempt_id: id.to_owned(),
        from: AttemptState::Running,
        to: AttemptState::Settled,
        facts: AttemptFacts {
            ended_at: Some(second(id, 9)),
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
                started_at: Some(second(id, 0)),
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
                "total": {"totalTokens": 22046},
                "reported_cost_usd": 0.0829922,
                "native": {"id": "a262a7", "scale": SCALE, "total_tokens": 22046, "total_cost_usd": 0.0829922,
                           "clean_exit": true, "baseline": "none"}
            }),
        ))
        .await?;
    running(&store, "A2", "T2").await?;
    store
        .move_attempt(settle(
            "A2",
            json!({
                "native": {"id": "a262a7", "scale": SCALE, "total_tokens": 44141, "total_cost_usd": 0.088189,
                           "clean_exit": true, "baseline": "predecessor"}
            }),
        ))
        .await?;
    let row = store.reader()?.attempt("A2")?.ok_or("no attempt")?;
    let usage = row
        .usage
        .ok_or("resumed session cumulative was stored whole or dropped")?;
    assert!(
        usage["native"].get("baseline").is_none(),
        "the marker for the store was persisted: {usage}"
    );
    assert_eq!(
        usage["total"],
        json!({"totalTokens": 22095}),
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
        .move_attempt(settle("A1", fresh("thread-live", 324_744)))
        .await?;
    running(&store, "A2", "T2").await?;
    store
        .move_attempt(settle("A2", resumed("thread-live", 713_484)))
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
                "native": {"id": "a262a7", "scale": SCALE, "total_tokens": 44141, "total_cost_usd": 0.088189,
                           "clean_exit": true, "baseline": "predecessor"}
            }),
        ))
        .await?;
    let row = store.reader()?.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(
        row.usage,
        Some(
            json!({"native": {"id": "a262a7", "scale": SCALE, "total_tokens": 44141, "total_cost_usd": 0.088189,
                               "clean_exit": true}})
        ),
        "no baseline: the row holds no consumption, only what the session's next resume is reduced by"
    );
    assert_eq!(counted(&path, "T1")?, None);
    Ok(())
}

// DC-TOKACCT Amendment 1 (BNTK-R-200..R-206): a resumed attempt's baseline is what its predecessors recorded.

/// The scale of the totals below: Claude's (crates/hoh-agents/src/claude.rs, T18).
const SCALE: &str = "claude_model_usage";

/// What an adapter reports of a fresh attempt whose process printed the running total `total` for the native session
/// `id` and exited by itself (T8).
fn fresh(id: &str, total: u64) -> Value {
    json!({
        "total": {"totalTokens": total},
        "native": {"id": id, "scale": SCALE, "total_tokens": total, "clean_exit": true, "baseline": "none"},
    })
}

/// The same of an attempt that resumed `id`: `total` includes the session's earlier work, and the store reduces it.
fn resumed(id: &str, total: u64) -> Value {
    json!({
        "native": {"id": id, "scale": SCALE, "total_tokens": total, "clean_exit": true, "baseline": "predecessor"},
    })
}

/// What an adapter reports of an attempt on `id` that printed no total.
fn totalless(id: &str, clean: bool) -> Value {
    json!({"native": {"id": id, "scale": SCALE, "total_tokens": null, "clean_exit": clean}})
}

/// `usage` of a process that did not exit by itself with status 0.
fn killed(mut usage: Value) -> Value {
    usage["native"]["clean_exit"] = json!(false);
    usage
}

/// `id` ended FAILED with `usage`.
fn failed(id: &str, usage: Option<Value>) -> AttemptMove {
    let mut end = settle(id, json!(null));
    end.to = AttemptState::Failed;
    end.facts.usage = usage;
    end.facts.failure_reason = Some("is_error".to_owned());
    end.facts.workspace = Some(json!({"test": true}));
    end
}

/// Tasks T2 and T3 next to T1, all worked by the developer's one HoH session S1.
fn more_tasks(path: &Path) -> R {
    Connection::open(path)?.execute_batch(
        "INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES
           ('T2', 'R', 's1', 'LEASED', 'developer', 2), ('T3', 'R', 's1', 'LEASED', 'developer', 3);",
    )?;
    Ok(())
}

/// What the token bound counts for `task` (`None`: unknown).
fn counted(path: &Path, task: &str) -> R<Option<f64>> {
    let mut conn = Connection::open(path)?;
    let tx = conn.transaction()?;
    let now = std::time::SystemTime::now();
    Ok(crate::persistence::consult::consumed(
        &tx, task, "tokens", 0.0, now,
    )?)
}

/// A1 of T1, A2 of T2 and A3 of T3 run one after another in the session S1 (its row naming `native`) and settle with
/// these usages.
async fn one_after_another(store: &Store, native: &str, usages: [Value; 3]) -> R {
    store.upsert_session(session(Some(native))).await?;
    let attempts = [("A1", "T1"), ("A2", "T2"), ("A3", "T3")];
    for ((id, task), usage) in attempts.into_iter().zip(usages) {
        running(store, id, task).await?;
        store.move_attempt(settle(id, usage)).await?;
    }
    Ok(())
}

/// BNTK-R-200's order in one HoH session: A1 of T1 ran the native session n1 to 5,000,000 tokens and failed, so ADR-024
/// decision 4 does not resume it; A2 of T1 ran its own, n2, to 1,000,000 and completed, so the runner points
/// sessions.native_id at n2; A3 of `third` resumed n2, whose total is then 1,000,000 + 8,000,000 = 9,000,000.
async fn failed_then_new_then_resumed(store: &Store, third: &str) -> R {
    store.upsert_session(session(None)).await?;
    running(store, "A1", "T1").await?;
    store
        .move_attempt(failed("A1", Some(fresh("n1", 5_000_000))))
        .await?;
    running(store, "A2", "T1").await?;
    store
        .move_attempt(settle("A2", fresh("n2", 1_000_000)))
        .await?;
    store.upsert_session(session(Some("n2"))).await?;
    running(store, "A3", third).await?;
    store
        .move_attempt(settle("A3", resumed("n2", 9_000_000)))
        .await?;
    Ok(())
}

/// BNTK-R-200. A3's own work is 9,000,000 - 1,000,000 = 8,000,000: A1's 5,000,000 are on n1 and in no total of n2.
#[tokio::test]
async fn a_failed_attempt_on_another_native_session_is_outside_the_baseline() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    failed_then_new_then_resumed(&store, "T3").await?;
    assert_eq!(
        counted(&path, "T3")?,
        Some(8_000_000.0),
        "9,000,000 - 1,000,000; subtracting A1's 5,000,000 too gives 3,000,000"
    );
    Ok(())
}

/// BNTK-R-200. One consult task used 5,000,000 + 1,000,000 + 8,000,000 = 14,000,000 of its 10,000,000: no attempt more.
#[tokio::test]
async fn three_attempts_over_the_token_limit_stop_the_consult() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    failed_then_new_then_resumed(&store, "T1").await?;
    let mut conn = Connection::open(&path)?;
    conn.execute(
        "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('task', 'T1', 'tokens', 10000000)",
        [],
    )?;
    let payload = json!({"task_id": "T1", "deadline": "2099-01-01T00:00:00Z",
                         "reserved_budget": {"tokens": 10_000_000.0}});
    conn.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
         VALUES ('p1', 'consult', 'R', 'task.consult', ?1, 'now')",
        params![payload.to_string()],
    )?;
    let now = crate::time::parse_rfc3339("2026-11-22T00:00:00Z").ok_or("wall")?;
    let tx = conn.transaction()?;
    let stop = crate::persistence::budget_view::load(&tx, "R", now, now)?
        .task_stop("T1")
        .map(|denied| denied.to_string());
    assert_eq!(
        stop.as_deref(),
        Some("consult_tokens"),
        "5M + 1M + 8M = 14M used of 10M"
    );
    Ok(())
}

/// BNTK-R-200. A1 ran n1 and its total is not known. n2's earlier total is A2's 1,000,000 alone, so A3's own work is
/// known: 9,000,000 - 1,000,000 = 8,000,000.
#[tokio::test]
async fn an_unknown_attempt_on_another_native_session_does_not_hide_the_baseline() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [
        totalless("n1", false),
        fresh("n2", 1_000_000),
        resumed("n2", 9_000_000),
    ];
    one_after_another(&store, "n2", usages).await?;
    assert_eq!(
        counted(&path, "T3")?,
        Some(8_000_000.0),
        "9,000,000 - 1,000,000"
    );
    Ok(())
}

/// BNTK-R-200 on recorded numbers (tests/fixtures/protocol/claude/2.1.318, each result frame's modelUsage): A1 is
/// `sigint-cancel`, its own session, 2 + 108 + 11269 + 5843 = 17222; A2 `success`, 2 + 15 + 11269 + 5800 = 17086 for
/// 0.0489618 usd; A3 `resume` of A2's session, 6 + 30 + 24675 + 9504 = 34215 for 0.081591 usd. A3's own turn is
/// 34215 - 17086 = 17129 tokens and 0.081591 - 0.0489618 = 0.0326292 usd.
#[tokio::test]
async fn the_recorded_cancel_success_and_resume_count_the_resumed_turn() -> R {
    const CANCEL: &str = "fb49beec-f287-4a6d-a9f8-c64819adabce";
    const SUCCESS: &str = "45cc4ead-f19d-499e-bc42-a8a5074d49c0";
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    store.upsert_session(session(None)).await?;
    running(&store, "A1", "T1").await?;
    let mut cancel = failed("A1", Some(killed(fresh(CANCEL, 17_222))));
    cancel.to = AttemptState::Cancelled;
    cancel.facts.failure_reason = None;
    cancel.facts.cancel_requested = Some(true);
    store.move_attempt(cancel).await?;
    running(&store, "A2", "T2").await?;
    let mut success = fresh(SUCCESS, 17_086);
    success["reported_cost_usd"] = json!(0.0489618);
    success["native"]["total_cost_usd"] = json!(0.0489618);
    store.move_attempt(settle("A2", success)).await?;
    store.upsert_session(session(Some(SUCCESS))).await?;
    running(&store, "A3", "T3").await?;
    let mut resume = resumed(SUCCESS, 34_215);
    resume["native"]["total_cost_usd"] = json!(0.081591);
    store.move_attempt(settle("A3", resume)).await?;
    assert_eq!(counted(&path, "T3")?, Some(17_129.0), "34215 - 17086");
    let usage = store.reader()?.attempt("A3")?.ok_or("no attempt")?.usage;
    let cost = usage
        .as_ref()
        .and_then(|u| u["reported_cost_usd"].as_f64())
        .ok_or("the resumed attempt's cost is unknown")?;
    assert!(
        (cost - 0.0326292).abs() < 1e-12,
        "0.081591 - 0.0489618 = 0.0326292, stored {cost}"
    );
    Ok(())
}

/// BNTK-R-200, T8. A2 was to resume n, but its own frames named another session, m, where it used 3,000,000; the
/// session row names m, the id last seen. A3 resumes n. Its predecessor is A1, the one attempt that ran on n, so its
/// own work is 9,000,000 - 1,000,000 = 8,000,000.
#[tokio::test]
async fn an_attempt_that_ran_on_another_native_session_is_no_predecessor() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let elsewhere = json!({"native": {"id": "m", "scale": SCALE, "total_tokens": 3_000_000, "clean_exit": true}});
    let usages = [fresh("n", 1_000_000), elsewhere, resumed("n", 9_000_000)];
    one_after_another(&store, "m", usages).await?;
    assert_eq!(
        counted(&path, "T3")?,
        Some(8_000_000.0),
        "9,000,000 - 1,000,000"
    );
    Ok(())
}

/// BNTK-R-201. Claude saves a session's totals only when its process exits normally. A2 resumed n (1,000,000 saved),
/// printed 6,000,000 and was killed: whether its 5,000,000 are in A3's 9,000,000 is not known, so A3's own work is
/// 3,000,000 or 8,000,000: unknown.
#[tokio::test]
async fn a_predecessor_without_a_clean_exit_leaves_the_resume_unknown() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [
        fresh("n", 1_000_000),
        killed(resumed("n", 6_000_000)),
        resumed("n", 9_000_000),
    ];
    one_after_another(&store, "n", usages).await?;
    assert_eq!(counted(&path, "T3")?, None);
    Ok(())
}

/// T9. Two predecessors on n, at 1,000 and then 4,000 in all: n's total before A3 is the 4,000 the latest one printed,
/// so A3's own work is 9,500 - 4,000 = 5,500 (not 9,500 - 1,000 = 8,500, not 9,500 - 5,000 = 4,500).
#[tokio::test]
async fn two_predecessors_subtract_only_the_latest_total() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [fresh("n", 1_000), resumed("n", 4_000), resumed("n", 9_500)];
    one_after_another(&store, "n", usages).await?;
    assert_eq!(counted(&path, "T2")?, Some(3_000.0), "4,000 - 1,000");
    assert_eq!(counted(&path, "T3")?, Some(5_500.0), "9,500 - 4,000");
    Ok(())
}

/// T9. A1's total on n is not known, so A2's own work is not either; but A2 printed n's total, 4,000, and exited by
/// itself: the next resume starts from that, and A3's own work is 9,500 - 4,000 = 5,500.
#[tokio::test]
async fn the_latest_predecessors_total_is_the_whole_baseline() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [
        totalless("n", true),
        resumed("n", 4_000),
        resumed("n", 9_500),
    ];
    one_after_another(&store, "n", usages).await?;
    assert_eq!(counted(&path, "T2")?, None, "nothing known to subtract");
    assert_eq!(counted(&path, "T3")?, Some(5_500.0), "9,500 - 4,000");
    Ok(())
}

/// T9. The latest predecessor on n printed no total: the one before it is no substitute (9,500 - 1,000 would count
/// A2's work as A3's).
#[tokio::test]
async fn a_latest_predecessor_of_unknown_total_leaves_the_resume_unknown() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [fresh("n", 1_000), totalless("n", true), resumed("n", 9_500)];
    one_after_another(&store, "n", usages).await?;
    assert_eq!(counted(&path, "T3")?, None);
    Ok(())
}

/// T9. 400 - 900 is negative: unknown, never 0.
#[tokio::test]
async fn a_total_below_its_baseline_is_unknown() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [totalless("m", true), fresh("n", 900), resumed("n", 400)];
    one_after_another(&store, "n", usages).await?;
    assert_eq!(counted(&path, "T2")?, Some(900.0));
    assert_eq!(counted(&path, "T3")?, None, "400 - 900 is negative");
    Ok(())
}

/// T9. A3 started fresh, yet its frames named n, which A2 ran on: its 3,000 would include A2's 1,000.
#[tokio::test]
async fn a_fresh_attempt_on_a_native_id_with_a_predecessor_is_unknown() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let usages = [fresh("m", 500), fresh("n", 1_000), fresh("n", 3_000)];
    one_after_another(&store, "n", usages).await?;
    assert_eq!(
        (counted(&path, "T1")?, counted(&path, "T2")?),
        (Some(500.0), Some(1_000.0))
    );
    assert_eq!(counted(&path, "T3")?, None);
    Ok(())
}

/// T9. An attempt of the same HoH session that has not ended has recorded no native id yet: it may be on n, and its
/// work in n's total. A2 is as each state leaves its row: PREPARED with no start and no pid, STARTING with no pid.
#[tokio::test]
async fn an_attempt_of_the_session_still_in_flight_leaves_the_resume_unknown() -> R {
    let mut counts = Vec::new();
    for state in ["PREPARED", "STARTING", "RUNNING"] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        seed(&path)?;
        more_tasks(&path)?;
        store.upsert_session(session(Some("n"))).await?;
        running(&store, "A1", "T1").await?;
        store
            .move_attempt(settle("A1", fresh("n", 1_000_000)))
            .await?;
        running(&store, "A2", "T2").await?;
        Connection::open(&path)?.execute(
            "UPDATE attempts SET state = ?1, pid = iif(?1 = 'RUNNING', pid, NULL), \
             started_at = iif(?1 = 'PREPARED', NULL, started_at) WHERE attempt_id = 'A2'",
            params![state],
        )?;
        running(&store, "A3", "T3").await?;
        store
            .move_attempt(settle("A3", resumed("n", 9_000_000)))
            .await?;
        counts.push((state, counted(&path, "T3")?));
    }
    assert_eq!(
        counts,
        [("PREPARED", None), ("STARTING", None), ("RUNNING", None)],
        "A2's state, A3's count"
    );
    Ok(())
}

/// T9. Which predecessor was the latest is not known when two started in the same second, nor what the resume began
/// from when one still ran as the next began.
#[tokio::test]
async fn predecessors_without_an_order_leave_the_resume_unknown() -> R {
    let mut known = Vec::new();
    for (what, times) in [
        (
            "A1 and A2 started in the same second",
            "UPDATE attempts SET started_at = '2026-11-04T00:00:10Z' WHERE attempt_id = 'A2'",
        ),
        (
            "A1 ended after A2 started",
            "UPDATE attempts SET ended_at = '2026-11-04T00:00:25Z' WHERE attempt_id = 'A1'",
        ),
        (
            "A2 ended after A3 started",
            "UPDATE attempts SET ended_at = '2026-11-04T00:00:35Z' WHERE attempt_id = 'A2'",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        seed(&path)?;
        more_tasks(&path)?;
        store.upsert_session(session(Some("n"))).await?;
        running(&store, "A1", "T1").await?;
        store.move_attempt(settle("A1", fresh("n", 1_000))).await?;
        running(&store, "A2", "T2").await?;
        store
            .move_attempt(settle("A2", resumed("n", 4_000)))
            .await?;
        running(&store, "A3", "T3").await?;
        Connection::open(&path)?.execute(times, [])?;
        store
            .move_attempt(settle("A3", resumed("n", 9_500)))
            .await?;
        if let Some(own) = counted(&path, "T3")? {
            known.push((what, own));
        }
    }
    assert_eq!(known, [], "counted although the order is not known");
    Ok(())
}

/// T9. An attempt that ended with no native id recorded (its host was lost, say) ran on an id nobody knows. Before the
/// latest predecessor it changes nothing: n's total is still A2's 1,000,000, and A3's own work 8,000,000. After it, it
/// may have been on n: unknown.
#[tokio::test]
async fn an_attempt_with_no_native_id_counts_only_after_the_latest_predecessor() -> R {
    for (nameless, named, own) in [("A1", "A2", Some(8_000_000.0)), ("A2", "A1", None)] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        seed(&path)?;
        more_tasks(&path)?;
        store.upsert_session(session(Some("n"))).await?;
        for id in ["A1", "A2"] {
            running(&store, id, "T1").await?;
            store
                .move_attempt(if id == nameless {
                    failed(nameless, None)
                } else {
                    settle(named, fresh("n", 1_000_000))
                })
                .await?;
        }
        running(&store, "A3", "T3").await?;
        store
            .move_attempt(settle("A3", resumed("n", 9_000_000)))
            .await?;
        assert_eq!(counted(&path, "T3")?, own, "{nameless} recorded no id");
    }
    Ok(())
}

/// BNTK-R-204, T8. What the rows hold: the attempt's own total in the one shape `tokens` reads, and the native block as
/// the agent printed it; nothing repeats or contradicts it. A2 is 4,000 - 1,000 = 3,000 tokens and 0.75 - 0.5 = 0.25
/// usd. A3, with no predecessor on its id, stores the block alone.
#[tokio::test]
async fn an_attempts_row_holds_its_own_total_and_the_native_block() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    let mut first = fresh("n", 1_000);
    first["reported_cost_usd"] = json!(0.5);
    first["native"]["total_cost_usd"] = json!(0.5);
    let mut second = resumed("n", 4_000);
    second["native"]["total_cost_usd"] = json!(0.75);
    one_after_another(&store, "n", [first, second, resumed("m", 7_000)]).await?;
    let stored = |id: &str| -> R<Option<Value>> {
        Ok(store.reader()?.attempt(id)?.ok_or("no attempt")?.usage)
    };
    assert_eq!(
        stored("A1")?,
        Some(json!({
            "total": {"totalTokens": 1_000}, "reported_cost_usd": 0.5,
            "native": {"id": "n", "scale": SCALE, "total_tokens": 1_000, "total_cost_usd": 0.5,
                       "clean_exit": true},
        }))
    );
    assert_eq!(
        stored("A2")?,
        Some(json!({
            "total": {"totalTokens": 3_000}, "reported_cost_usd": 0.25,
            "native": {"id": "n", "scale": SCALE, "total_tokens": 4_000, "total_cost_usd": 0.75,
                       "clean_exit": true},
        }))
    );
    assert_eq!(
        stored("A3")?,
        Some(
            json!({"native": {"id": "m", "scale": SCALE, "total_tokens": 7_000, "clean_exit": true}})
        )
    );
    Ok(())
}

/// T9, T5. The cost has the same baseline, the latest predecessor's running total, or none: with A1's cost not known, or
/// above A2's, A2's tokens count (4,000 - 1,000 = 3,000) and its row names no cost.
#[tokio::test]
async fn a_cost_without_a_usable_baseline_is_left_out() -> R {
    for before in [None, Some(0.75)] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        seed(&path)?;
        more_tasks(&path)?;
        let mut first = fresh("n", 1_000);
        if let Some(cost) = before {
            first["reported_cost_usd"] = json!(cost);
            first["native"]["total_cost_usd"] = json!(cost);
        }
        let mut second = resumed("n", 4_000);
        second["native"]["total_cost_usd"] = json!(0.5);
        one_after_another(&store, "n", [first, second, resumed("n", 4_000)]).await?;
        assert_eq!(counted(&path, "T2")?, Some(3_000.0), "{before:?}");
        let usage = store.reader()?.attempt("A2")?.ok_or("no attempt")?.usage;
        assert_eq!(
            usage.map(|usage| usage["reported_cost_usd"].clone()),
            Some(Value::Null),
            "{before:?}"
        );
    }
    Ok(())
}

// DC-TOKACCT Amendment 2 (T14): a predecessor whose requests the provider refused before it used anything.

/// What the Claude adapter reports of a process that resumed the session `id` and had its request refused before it used
/// anything (T12): a measured 0, no running total, and exit status 1. The recorded `fault-429-retry-after-long` and
/// `fault-usage-limit` of claude 2.1.325 (tests/fixtures/protocol/_provider-faults/claude) print `modelUsage: {}`, zeros
/// in every usage counter and `total_cost_usd: 0`; hoh-agents' claude_adapter
/// `a_resume_after_a_refused_one_counts_its_own_work` pins this object to them.
fn refused(id: &str) -> Value {
    json!({
        "total": {"totalTokens": 0}, "reported_cost_usd": 0.0,
        "native": {"id": id, "scale": SCALE, "total_tokens": null, "total_cost_usd": null, "clean_exit": false},
    })
}

/// The same of a process that started the session `id`.
fn refused_first(id: &str) -> Value {
    let mut usage = refused(id);
    usage["native"]["baseline"] = json!("none");
    usage
}

/// T1's attempts A1, A2.. run one after another in the session S1 and end with the usages `ends`; then T3's A5 starts,
/// `between` changes the rows, and A5 settles with `last`. What the bound counts for T3, and the cost in A5's row.
async fn resumed_after(
    ends: Vec<Value>,
    last: Value,
    between: &str,
) -> R<(Option<f64>, Option<f64>)> {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    more_tasks(&path)?;
    store.upsert_session(session(Some("n"))).await?;
    for (at, usage) in ends.into_iter().enumerate() {
        let id = format!("A{}", at + 1);
        running(&store, &id, "T1").await?;
        store
            .move_attempt(if usage["native"]["clean_exit"] == true {
                settle(&id, usage)
            } else {
                failed(&id, Some(usage))
            })
            .await?;
    }
    let resume = "A5";
    running(&store, resume, "T3").await?;
    Connection::open(&path)?.execute_batch(between)?;
    store.move_attempt(settle(resume, last)).await?;
    let usage = store.reader()?.attempt(resume)?.ok_or("no attempt")?.usage;
    Ok((
        counted(&path, "T3")?,
        usage.and_then(|usage| usage["reported_cost_usd"].as_f64()),
    ))
}

/// `usage` with the session's running cost as claude printed it.
fn costing(mut usage: Value, total: f64) -> Value {
    usage["native"]["total_cost_usd"] = json!(total);
    usage
}

/// T14 (TOKACCT-FIX2-Q1). A1 ran n to 1,000,000 tokens and 0.5 usd; the provider refused the next resume, or the next
/// two, before they used anything, so n's totals are still A1's; the resume after them prints 9,000,000 and 2.25 usd.
/// Its own work is 9,000,000 - 1,000,000 = 8,000,000 tokens and 2.25 - 0.5 = 1.75 usd.
#[tokio::test]
async fn a_refused_resume_leaves_the_next_one_its_baseline() -> R {
    let mut counts = Vec::new();
    for refusals in [1, 2] {
        let mut ends = vec![costing(fresh("n", 1_000_000), 0.5)];
        ends.extend(std::iter::repeat_n(refused("n"), refusals));
        let last = costing(resumed("n", 9_000_000), 2.25);
        counts.push((refusals, resumed_after(ends, last, "").await?));
    }
    let own = (Some(8_000_000.0), Some(1.75));
    assert_eq!(
        counts,
        [(1, own), (2, own)],
        "refused resumes; tokens 9,000,000 - 1,000,000, usd 2.25 - 0.5"
    );
    Ok(())
}

/// T14. The session's first turn, or its first two, were refused before they used anything: n holds no work, and all of
/// the 17,129 tokens and 0.25 usd the next resume prints are its own.
#[tokio::test]
async fn a_session_whose_every_turn_was_refused_starts_at_zero() -> R {
    let mut counts = Vec::new();
    for ends in [
        vec![refused_first("n")],
        vec![refused_first("n"), refused("n")],
    ] {
        let last = costing(resumed("n", 17_129), 0.25);
        counts.push((ends.len(), resumed_after(ends, last, "").await?));
    }
    let own = (Some(17_129.0), Some(0.25));
    assert_eq!(counts, [(1, own), (2, own)], "refused turns; 17,129 - 0");
    Ok(())
}

/// T14, T9. A refused attempt that has not ended is in flight: what it will have used is not known. Once it has ended,
/// the same resume counts 9,000,000 - 1,000,000 = 8,000,000.
#[tokio::test]
async fn a_refused_attempt_still_in_flight_leaves_the_resume_unknown() -> R {
    let mut counts = Vec::new();
    for state in ["PREPARED", "STARTING", "RUNNING", "FAILED"] {
        let ends = vec![fresh("n", 1_000_000), refused("n")];
        let between = format!("UPDATE attempts SET state = '{state}' WHERE attempt_id = 'A2';");
        let (own, _) = resumed_after(ends, resumed("n", 9_000_000), &between).await?;
        counts.push((state, own));
    }
    assert_eq!(
        counts,
        [
            ("PREPARED", None),
            ("STARTING", None),
            ("RUNNING", None),
            ("FAILED", Some(8_000_000.0))
        ],
        "the refused attempt's state, the resume's count"
    );
    Ok(())
}

/// T14, T9, T16. The refused attempt is passed over, and no condition with it: the predecessor behind it, n's second
/// turn, must itself give a baseline, and the attempts must have an order. With all of that, the resume's own work is
/// 9,500 - 4,000 = 5,500.
#[tokio::test]
async fn the_predecessor_behind_a_refused_attempt_keeps_every_condition() -> R {
    let second = || resumed("n", 4_000);
    let mut counts = Vec::new();
    for (what, behind, total, between) in [
        ("nothing is wrong", second(), 9_500, ""),
        ("it did not exit by itself", killed(second()), 9_500, ""),
        ("its total is not known", totalless("n", true), 9_500, ""),
        ("it recorded no native id", json!({}), 9_500, ""),
        ("its total is above the resume's", second(), 3_999, ""),
        (
            "it started in the second the first turn started in",
            second(),
            9_500,
            "UPDATE attempts SET started_at = '2026-11-04T00:00:10Z' WHERE attempt_id = 'A2'",
        ),
        (
            "the first turn still ran as it started",
            second(),
            9_500,
            "UPDATE attempts SET ended_at = '2026-11-04T00:00:25Z' WHERE attempt_id = 'A1'",
        ),
        (
            "it still ran as the refused one started",
            second(),
            9_500,
            "UPDATE attempts SET ended_at = '2026-11-04T00:00:35Z' WHERE attempt_id = 'A2'",
        ),
        (
            "it and the refused one started in the same second",
            second(),
            9_500,
            "UPDATE attempts SET started_at = '2026-11-04T00:00:20Z' WHERE attempt_id = 'A3'",
        ),
        (
            "the refused one still ran as the resume started",
            second(),
            9_500,
            "UPDATE attempts SET ended_at = '2026-11-04T00:00:55Z' WHERE attempt_id = 'A3'",
        ),
    ] {
        let ends = vec![fresh("n", 1_000), behind, refused("n")];
        let (own, _) = resumed_after(ends, resumed("n", total), between).await?;
        if own.is_some() {
            counts.push((what, own));
        }
    }
    assert_eq!(
        counts,
        [("nothing is wrong", Some(5_500.0))],
        "the one case with a baseline: 9,500 - 4,000"
    );
    Ok(())
}

/// T14, T12, T16, T19. Only a refusal on n that used nothing is passed over. A1 left n at 1,000 tokens and 0.5 usd.
/// After A2, refused before it used anything, the resume's own work is 9,500 - 1,000 = 8,500; after any other A2 that did
/// not exit by itself, or has no total or no id, 8,500 could count A2's work as the resume's. The last one is a Codex App
/// Server turn whose context window was rewritten, as rows written before T19 hold it: 0 beside no total too, yet its
/// thread's total is not the one before it.
#[tokio::test]
async fn only_a_refusal_that_used_nothing_is_passed_over() -> R {
    let mut nameless = refused("n");
    nameless["native"] = Value::Null;
    let mut counts = Vec::new();
    for (what, second) in [
        ("refused, nothing used", refused("n")),
        ("refused, and no frame named its session", nameless),
        ("refused after it used 3,000", killed(resumed("n", 4_000))),
        (
            "refused after a message that used some",
            totalless("n", false),
        ),
        (
            "killed, its total still 1,000 and 0.5 usd",
            costing(killed(resumed("n", 1_000)), 0.5),
        ),
        (
            "a rewritten codex thread",
            json!({"total": {"totalTokens": 0},
                   "native": {"id": "n", "total_tokens": null, "clean_exit": true}}),
        ),
    ] {
        let ends = vec![costing(fresh("n", 1_000), 0.5), second];
        let (own, _) = resumed_after(ends, resumed("n", 9_500), "").await?;
        if own.is_some() {
            counts.push((what, own));
        }
    }
    assert_eq!(
        counts,
        [("refused, nothing used", Some(8_500.0))],
        "9,500 - 1,000"
    );
    Ok(())
}

// DC-TOKACCT Amendment 3 (BNTK-R-300, R-301): one comparable scale per baseline, and the order of all predecessors.

/// A row's block as the Codex adapters write it: `total` is the component sum of the thread total.
fn codex(total: Value) -> Value {
    json!({"native": {"id": "n", "scale": "codex_components", "total_tokens": total, "clean_exit": true}})
}

/// BNTK-R-300 (the reviewer's rv3_cross_transport), T18. A total is subtracted only from one of the same scale. The
/// thread was rewritten in A2 (codex rust-v0.177.3 protocol.rs:2701-2715: total 258,400, components 0), and the exec
/// resume after it prints its components alone, 1,000,000 of its own work. 1d6602eef stored the rewritten 258,400 as
/// A2's total and counted 1,000,000 - 258,400 = 741,600. A row with no scale, or with another one, gives no baseline.
/// With the components' sum, 0 at the rewrite, under its scale the resume counts 1,000,000 - 0 = 1,000,000.
#[tokio::test]
async fn a_predecessor_without_the_resumes_scale_gives_no_baseline() -> R {
    let rewritten = |scale: Value| {
        let mut usage = codex(json!(258_400));
        usage["native"]["scale"] = scale;
        usage
    };
    let mut scaleless = rewritten(Value::Null);
    if let Some(native) = scaleless["native"].as_object_mut() {
        native.remove("scale");
    }
    let mut counts = Vec::new();
    for (what, second) in [
        ("no scale, as 1d6602eef stored it", scaleless),
        ("a null scale", rewritten(Value::Null)),
        ("the thread total's", rewritten(json!("codex_thread_total"))),
        ("claude's", rewritten(json!(SCALE))),
        ("its own, the total unknown", codex(Value::Null)),
        ("its own, the components' sum", codex(json!(0))),
    ] {
        let mut resume = codex(json!(1_000_000));
        resume["native"]["baseline"] = json!("predecessor");
        let (own, _) = resumed_after(vec![codex(json!(500_000)), second], resume, "").await?;
        if own.is_some() {
            counts.push((what, own));
        }
    }
    assert_eq!(
        counts,
        [("its own, the components' sum", Some(1_000_000.0))],
        "A2's scale, the resume's count"
    );
    Ok(())
}

/// T18. A resume whose own total has no scale cannot be compared with a row that has none either.
#[tokio::test]
async fn two_totals_without_a_scale_are_not_compared() -> R {
    let bare =
        |total: u64| json!({"native": {"id": "n", "total_tokens": total, "clean_exit": true}});
    let mut resume = bare(9_500);
    resume["native"]["baseline"] = json!("predecessor");
    let (own, _) = resumed_after(vec![bare(1_000)], resume, "").await?;
    assert_eq!(own, None);
    Ok(())
}

/// BNTK-R-300 (the reviewer's rv3_budget), T18. A consult limited to 900,000 tokens resumes the thread with `codex exec`
/// and uses 1,000,000: no attempt more. The thread was rewritten in A1 (258,400, components 0); A2, an App Server turn,
/// added 14,672: thread total 273,072, components 14,672; A3 prints components 14,672 + 1,000,000 = 1,014,672. With A2's
/// components stored, A3's own work is 1,000,000 and the limit is passed. With 273,072 stored, as 1d6602eef did, it is
/// not known, which stops a consult too; 1,014,672 - 273,072 = 741,600 let another attempt start.
#[tokio::test]
async fn a_resume_after_a_rewritten_thread_cannot_pass_the_token_limit() -> R {
    let mut stops = Vec::new();
    for second in [
        json!({"id": "n", "total_tokens": 273_072, "clean_exit": true}),
        json!({"id": "n", "scale": "codex_components", "total_tokens": 14_672, "codex_thread_total": 273_072,
               "clean_exit": true}),
    ] {
        let second = json!({"total": {"totalTokens": 14_672}, "native": second});
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        seed(&path)?;
        more_tasks(&path)?;
        let mut resume = codex(json!(1_014_672));
        resume["native"]["baseline"] = json!("predecessor");
        one_after_another(&store, "n", [codex(Value::Null), second, resume]).await?;
        let mut conn = Connection::open(&path)?;
        conn.execute(
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('task', 'T3', 'tokens', 900000)",
            [],
        )?;
        let payload = json!({"task_id": "T3", "deadline": "2099-01-01T00:00:00Z",
                             "reserved_budget": {"tokens": 900_000.0}});
        conn.execute(
            "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
             VALUES ('p1', 'consult', 'R', 'task.consult', ?1, 'now')",
            params![payload.to_string()],
        )?;
        let now = crate::time::parse_rfc3339("2026-11-22T00:00:00Z").ok_or("wall")?;
        let tx = conn.transaction()?;
        let stop = crate::persistence::budget_view::load(&tx, "R", now, now)?
            .task_stop("T3")
            .map(|denied| denied.to_string());
        drop(tx);
        stops.push((counted(&path, "T3")?, stop));
    }
    let stopped = |reason: &str| Some(reason.to_owned());
    assert_eq!(
        stops,
        [
            (None, stopped("consult_tokens_usage_unknown")),
            (Some(1_000_000.0), stopped("consult_tokens")),
        ],
        "A2's row as 1d6602eef stored it, then with its scale"
    );
    Ok(())
}

/// BNTK-R-301 (the reviewer's rv3_full_order), T20. n's turns A1, A2 and A3 run from :10, :20 and :30 for 9 seconds and
/// the resume A5 from :50; n's total is 4,000 after A3 and 9,500 after A5: 9,500 - 4,000 = 5,500. A3 alone has an order
/// with A5 in every case; but with two turns anywhere before it at once, or no time of one, what n's total is made of is
/// not known, so nothing is counted. One that ends in the second the next starts in (times are whole seconds) has an
/// order.
#[tokio::test]
async fn every_predecessor_has_an_order_before_one_is_chosen() -> R {
    let end = |id: &str, at: &str| {
        format!("UPDATE attempts SET ended_at = '2026-11-04T00:00:{at}Z' WHERE attempt_id = '{id}'")
    };
    let start = |id: &str, at: &str| {
        format!(
            "UPDATE attempts SET started_at = '2026-11-04T00:00:{at}Z' WHERE attempt_id = '{id}'"
        )
    };
    let mut counts = Vec::new();
    for (what, second, between) in [
        ("in order", resumed("n", 2_000), String::new()),
        (
            "each ends as the next starts",
            resumed("n", 2_000),
            end("A1", "20"),
        ),
        (
            "A1 still ran as A2 started",
            resumed("n", 2_000),
            end("A1", "25"),
        ),
        (
            "A1 and A2 started together",
            resumed("n", 2_000),
            start("A2", "10"),
        ),
        (
            "A1 still ran as the refused A2 started",
            refused("n"),
            end("A1", "25"),
        ),
        (
            "A1 still ran as A2, of no id, started",
            json!({}),
            end("A1", "25"),
        ),
        (
            "the refused A2 and A1 started together",
            refused("n"),
            start("A2", "10"),
        ),
        (
            "A1's end is not known",
            resumed("n", 2_000),
            "UPDATE attempts SET ended_at = NULL WHERE attempt_id = 'A1'".to_owned(),
        ),
        (
            "A3 and the resume started together",
            resumed("n", 2_000),
            format!("{}; {}", start("A3", "50"), end("A3", "50")),
        ),
    ] {
        let ends = vec![fresh("n", 1_000), second, resumed("n", 4_000)];
        let (own, _) = resumed_after(ends, resumed("n", 9_500), &between).await?;
        if own.is_some() {
            counts.push((what, own));
        }
    }
    let own = Some(5_500.0);
    assert_eq!(
        counts,
        [("in order", own), ("each ends as the next starts", own)],
        "9,500 - 4,000"
    );
    Ok(())
}

/// T19. A total below the thread's earlier one means the total was set anew between them, so it is no baseline either:
/// 900 after A1, 400 after A2, and what the resume's 1,000 holds beside its own work is not known. 1d6602eef counted
/// 1,000 - 400 = 600.
#[tokio::test]
async fn a_total_below_the_earlier_one_is_no_baseline() -> R {
    let ends = vec![fresh("n", 900), resumed("n", 400)];
    let (own, _) = resumed_after(ends, resumed("n", 1_000), "").await?;
    assert_eq!(own, None);
    Ok(())
}

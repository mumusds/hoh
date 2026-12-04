//! The input queue through the store: the input machine, its events, and the typed read.

use super::*;
use crate::persistence::{Options, Store, selftest};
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
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES ('R', 'p1', 's1', 'RUNNING', 'AUTO', '2026-11-04T00:00:00Z');",
    )?;
    Ok(())
}

fn steer(id: &str) -> NewInput {
    NewInput {
        input_id: id.to_owned(),
        run_id: "R".to_owned(),
        kind: "STEER".to_owned(),
        target_role: Some("developer".to_owned()),
        payload: json!({"text": "Stop and reply STEERED."}),
    }
}

fn mv(id: &str, from: InputState, to: InputState, reason: Option<&str>) -> InputMove {
    InputMove {
        input_id: id.to_owned(),
        from,
        to,
        reason: reason.map(str::to_owned),
    }
}

#[tokio::test]
async fn an_input_moves_along_the_queue_with_its_events() -> R {
    use InputState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let reader = store.reader()?;
    let row = reader.input("I1")?.ok_or("no I1")?;
    assert_eq!(
        (row.state, row.kind.as_str(), row.target_role.as_deref()),
        (Queued, "STEER", Some("developer"))
    );
    assert_eq!(row.payload["text"], "Stop and reply STEERED.");
    store.move_input(mv("I1", Queued, Delivered, None)).await?;
    store.move_input(mv("I1", Delivered, Applied, None)).await?;
    assert_eq!(reader.input("I1")?.map(|r| r.state), Some(Applied));
    store.enqueue_input(steer("I2")).await?;
    store
        .move_input(mv("I2", Queued, Rejected, Some("expected active turn id")))
        .await?;
    let events: Vec<String> = reader
        .events("R")?
        .into_iter()
        .map(|(k, p)| {
            format!(
                "{k}:{}:{}",
                p["input_id"].as_str().unwrap_or(""),
                p["to"].as_str().unwrap_or("")
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            "input.queued:I1:QUEUED",
            "input.moved:I1:DELIVERED",
            "input.moved:I1:APPLIED",
            "input.queued:I2:QUEUED",
            "input.moved:I2:REJECTED"
        ]
    );
    let rejected = reader.events("R")?.into_iter().last().ok_or("no event")?.1;
    assert_eq!(rejected["reason"], "expected active turn id");
    Ok(())
}

#[tokio::test]
async fn stale_illegal_and_orphan_inputs_write_nothing() -> R {
    use InputState::*;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let events = || store.reader().and_then(|r| r.events("R")).map(|e| e.len());
    let before = events()?;
    assert!(matches!(
        store.move_input(mv("I1", Delivered, Applied, None)).await,
        Err(PersistError::StaleState { actual: Some(ref a), .. }) if a == "QUEUED"
    ));
    assert!(matches!(
        store.move_input(mv("I1", Queued, Applied, None)).await,
        Err(PersistError::IllegalTransition {
            entity: Entity::Input,
            ..
        })
    ));
    assert!(matches!(
        store.move_input(mv("nope", Queued, Delivered, None)).await,
        Err(PersistError::StaleState { actual: None, .. })
    ));
    let mut orphan = steer("I9");
    orphan.run_id = "R9".to_owned();
    assert!(matches!(
        store.enqueue_input(orphan).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    let mut malformed = steer("malformed");
    malformed.payload = json!("not an object");
    assert!(matches!(
        store.enqueue_input(malformed).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    let mut bad = steer("I8");
    bad.kind = "WHISPER".to_owned();
    assert!(store.enqueue_input(bad).await.is_err());
    assert!(matches!(
        store.enqueue_input(steer("I1")).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    assert_eq!(events()?, before);
    assert_eq!(store.reader()?.input("I9")?, None);
    Ok(())
}

#[tokio::test]
async fn inputs_ride_outbox_and_wait_for_the_first_input_without_spending_delivery() -> R {
    use crate::persistence::{Claimed, Commit, Intent, NewEvent, NewOutbox};
    let dir = tempfile::Builder::new().prefix("m3t09-input-").tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES ('sc','codex','developer','1','{}');
        INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES ('R','developer','codex','sc',2,1,'2026-11-21T00:00:00Z');")?;
    let start = crate::ids::child_id("R", "session-start/developer/2");
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: "p1".to_owned(),
                run_id: Some("R".to_owned()),
                event_id: "start".to_owned(),
                kind: crate::kinds::ProducedEventKind::SessionStart,
                payload: json!({}),
            }],
            outbox: vec![NewOutbox {
                message_id: start.clone(),
                event: 0,
                run_id: Some("R".to_owned()),
                recipient_role: "developer".to_owned(),
                role_epoch: 2,
                payload: json!({"notice":"runtime","kind":"session.start"}),
            }],
            ..Default::default()
        })
        .await?;
    store
        .enqueue_input(NewInput {
            input_id: "ask".to_owned(),
            run_id: "R".to_owned(),
            kind: "ASK".to_owned(),
            target_role: Some("developer".into()),
            payload: json!({"text":"progress?"}),
        })
        .await?;
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM outbox WHERE message_id='ask'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1,
        "input acceptance must enqueue delivery"
    );
    let now = std::time::SystemTime::now();
    assert!(
        store
            .claim_outbox(now, vec!["developer".to_owned()], 3)
            .await?
            .is_none()
    );
    conn.execute(
        "UPDATE outbox SET state='ACKED' WHERE message_id=?1",
        params![start],
    )?;
    conn.execute("INSERT INTO receipts(consumer,message_id,applied_at,result_json) VALUES ('developer',?1,'2026-11-21T00:00:00Z',?2)",params![start,json!({"session_id":"sc"}).to_string()])?;
    assert!(
        store
            .claim_outbox(now, vec!["developer".to_owned()], 3)
            .await?
            .is_none(),
        "ACK alone does not pay the first-input debt"
    );
    assert_eq!(
        conn.query_row(
            "SELECT attempt_count FROM outbox WHERE message_id='ask'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    conn.execute_batch("INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES ('T','R','s1','IMPLEMENTED','developer',0,1);
        INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A','T','SETTLED','sc',2,1,1);")?;
    let row = store
        .claim_outbox(now, vec!["developer".to_owned()], 3)
        .await?
        .and_then(Claimed::start)
        .ok_or("no input after first turn")?;
    assert_eq!(row.message_id, "ask");
    assert_eq!(row.attempt_count, 1);
    assert_eq!(row.role_epoch, 2);
    // The debt can return after the claim; consume rechecks and gives the generation back.
    conn.execute(
        "UPDATE attempts SET state='FAILED' WHERE attempt_id='A'",
        [],
    )?;
    assert_eq!(store.consume_input(row.clone(), now).await?, None);
    store
        .settle_outbox(
            "ask",
            row.attempt_count,
            crate::persistence::Settlement::Unapplied,
            3,
        )
        .await?;
    assert_eq!(
        conn.query_row(
            "SELECT attempt_count FROM outbox WHERE message_id='ask'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    conn.execute(
        "UPDATE attempts SET state='SETTLED' WHERE attempt_id='A'",
        [],
    )?;
    let row = store
        .claim_inputs(now, vec!["developer".to_owned()], 3)
        .await?
        .and_then(Claimed::start)
        .ok_or("no reclaimed input")?;
    let answer = store
        .consume_input(row.clone(), now)
        .await?
        .ok_or("not delivered")?;
    assert_eq!(store.consume_input(row.clone(), now).await?, Some(answer));
    store
        .settle_outbox(
            "ask",
            row.attempt_count,
            crate::persistence::Settlement::Delivered,
            3,
        )
        .await?;
    assert_eq!(
        store.reader()?.input("ask")?.ok_or("input")?.state,
        InputState::Delivered
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM receipts WHERE message_id='ask'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );

    for id in ["stale", "exhausted", "ended"] {
        store
            .enqueue_input(NewInput {
                input_id: id.to_owned(),
                run_id: "R".to_owned(),
                kind: "ASK".to_owned(),
                target_role: Some("developer".into()),
                payload: json!({"text":"question"}),
            })
            .await?;
    }
    let stale = store
        .claim_inputs(now, vec!["developer".to_owned()], 3)
        .await?
        .and_then(Claimed::start)
        .ok_or("stale input")?;
    assert_eq!(stale.message_id, "stale");
    conn.execute(
        "UPDATE role_bindings SET role_epoch=3 WHERE run_id='R' AND role='developer'",
        [],
    )?;
    let rejected: Value = serde_json::from_str(
        &store
            .consume_input(stale.clone(), now)
            .await?
            .ok_or("stale refused")?,
    )?;
    assert_eq!(rejected["reason"], "STALE_ROLE_EPOCH");
    store
        .settle_outbox(
            "stale",
            stale.attempt_count,
            crate::persistence::Settlement::Delivered,
            3,
        )
        .await?;
    assert_eq!(
        store.reader()?.input("stale")?.ok_or("input")?.state,
        InputState::Rejected
    );
    let exhausted = store
        .claim_inputs(now, vec!["developer".to_owned()], 1)
        .await?
        .and_then(Claimed::start)
        .ok_or("exhausted input")?;
    assert_eq!(exhausted.message_id, "exhausted");
    store
        .settle_outbox(
            "exhausted",
            exhausted.attempt_count,
            crate::persistence::Settlement::Failed("consumer lost".to_owned()),
            1,
        )
        .await?;
    let rejected = store.reader()?.input("exhausted")?.ok_or("input")?;
    assert_eq!(rejected.state, InputState::Rejected);
    assert_eq!(rejected.payload["reason"], "delivery_exhausted");
    conn.execute("UPDATE runs SET state='CANCELLED' WHERE run_id='R'", [])?;
    store.settle_ended_inputs("p1").await?;
    for id in ["ask", "ended"] {
        let rejected = store.reader()?.input(id)?.ok_or("input")?;
        assert_eq!(rejected.state, InputState::Rejected);
        assert_eq!(rejected.payload["reason"], "run_ended");
    }

    Ok(())
}

#[tokio::test]
async fn test_017_02_unstaffed_binding_without_handoff_does_not_hold_hcp() -> R {
    use crate::persistence::{Claimed, ConsumeEffect};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("INSERT INTO role_bindings(run_id,role,agent,role_epoch,config_revision,bound_at) VALUES ('R','developer','claude',1,1,'2026-11-24T00:00:00Z');
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES ('T','R','s1','READY','developer',0,1);")?;
    let message: crate::protocol::Message = serde_json::from_value(json!({
        "schema_version":"1.0", "message_id":"hcp", "run_id":"R", "task_id":"T",
        "attempt_id":"A", "sender_role":"cto", "recipient_role":"developer", "role_epoch":1,
        "correlation_id":"hcp", "causation_id":null, "idempotency_key":"hcp", "expected_revision":0,
        "spec_sha256":format!("{:064}",1), "candidate_id":null, "kind":"dispatch",
        "payload":{"objective":"record dispatch"}
    }))?;
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: "p1".into(),
                run_id: Some("R".into()),
                event_id: "dispatch".into(),
                kind: crate::kinds::ProducedEventKind::AttemptCreated,
                payload: json!({}),
            }],
            outbox: vec![NewOutbox::hcp(0, &message)?],
            ..Default::default()
        })
        .await?;
    store.enqueue_input(steer("I1")).await?;
    let now = std::time::SystemTime::now();
    assert!(
        !first_input_wait(&conn, "R", "developer", None)?,
        "staffing is not a handoff debt for HCP"
    );
    let row = store
        .claim_outbox(now, vec!["developer".into()], 3)
        .await?
        .and_then(Claimed::start)
        .ok_or("HCP held without handoff")?;
    assert_eq!(row.message_id, "hcp");
    let consumed = store
        .consume("developer", message, ConsumeEffect::default(), now)
        .await?;
    assert_eq!(consumed.rejected, None);
    assert!(!consumed.replayed);
    assert!(
        store
            .claim_inputs(now, vec!["developer".into()], 3)
            .await?
            .is_none(),
        "native role input still waits for a session"
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM receipts WHERE message_id='hcp'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn test_017_02_role_inputs_are_claimed_for_the_host_router() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m3t09-routing-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path)?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES ('sd','codex','developer','1','{}');
        INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES ('R','developer','codex','sd',1,1,'2026-11-21T00:00:00Z');")?;
    store.enqueue_input(steer("I1")).await?;
    let claim = store
        .claim_inputs(
            std::time::SystemTime::now(),
            vec!["developer".to_owned()],
            5,
        )
        .await?;
    assert!(
        claim.is_some(),
        "the host router must claim developer STEER inputs"
    );
    Ok(())
}

fn routed_world(path: &Path) -> R {
    seed(path)?;
    Connection::open(path)?.execute_batch("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES ('sd','codex','developer','1','{}');
        INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES ('R','developer','codex','sd',1,1,'2026-11-21T00:00:00Z');
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES ('T','R','s1','RUNNING','developer',0,1);
        INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A1','T','RUNNING','sd',1,1,1);")?;
    Ok(())
}

async fn unstarted_input_is_returned(reason: &str, reopen: bool) -> R {
    use crate::lifecycle::AttemptState;
    use crate::persistence::{AttemptFacts, AttemptMove, InputRouting};
    let dir = tempfile::Builder::new()
        .prefix("m3t09-unstarted-")
        .tempdir()?;
    let (mut store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1';
        INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A2','T','STARTING','sd',1,1,1);")?;
    let taken = store
        .route_input(InputRouting::Take {
            attempt: "A2".into(),
        })
        .await?
        .inputs;
    assert_eq!(taken.len(), 1);
    assert_eq!(
        store
            .route_input(InputRouting::Take {
                attempt: "A2".into()
            })
            .await?
            .inputs,
        taken
    );
    if reopen {
        drop(store);
        store = open(&dir)?.0;
    }
    store
        .move_attempt(AttemptMove {
            attempt_id: "A2".into(),
            from: AttemptState::Starting,
            to: AttemptState::Failed,
            facts: AttemptFacts {
                failure_reason: Some(reason.into()),
                ..Default::default()
            },
        })
        .await?;
    store.settle_ended_inputs("p1").await?;
    let input = store.reader()?.input("I1")?.ok_or("input")?;
    assert_eq!(input.state, InputState::Queued, "{reason}: never ran");
    assert!(input.payload["attempt_id"].is_null());
    conn.execute_batch("INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A3','T','STARTING','sd',1,1,1),('A4','T','STARTING','sd',1,1,1);")?;
    assert_eq!(
        store
            .route_input(InputRouting::Take {
                attempt: "A3".into()
            })
            .await?
            .inputs,
        taken
    );
    assert!(
        store
            .route_input(InputRouting::Take {
                attempt: "A4".into()
            })
            .await?
            .inputs
            .is_empty()
    );
    store
        .move_attempt(AttemptMove {
            attempt_id: "A3".into(),
            from: AttemptState::Starting,
            to: AttemptState::Running,
            facts: Default::default(),
        })
        .await?;
    assert_eq!(
        store.reader()?.input("I1")?.ok_or("input")?.state,
        InputState::Delivered
    );
    store
        .move_attempt(AttemptMove {
            attempt_id: "A3".into(),
            from: AttemptState::Running,
            to: AttemptState::Settled,
            facts: Default::default(),
        })
        .await?;
    store.settle_ended_inputs("p1").await?;
    assert_eq!(
        store.reader()?.input("I1")?.ok_or("input")?.state,
        InputState::Applied
    );
    for kind in ["input.delivered", "input.applied"] {
        assert_eq!(
            store
                .reader()?
                .events("R")?
                .iter()
                .filter(|(k, _)| k == kind)
                .count(),
            1,
            "{kind}"
        );
    }
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM receipts WHERE message_id='I1'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn test_017_02_unstarted_input_survives_start_refusal() -> R {
    unstarted_input_is_returned("SPAWN", false).await
}

/// M4-T07 S5h (AC-015-03): an input an attempt reserved for its prompt (Take), whose file the attempt could not
/// make or read back, is rejected by the attempt's own Finish: its reservation receipt becomes the rejection, a
/// replayed Finish is that answer, and the attempt's end does not release it back to QUEUED.
#[tokio::test]
async fn a_reserved_input_the_attempt_refuses_is_rejected_by_name_and_not_released() -> R {
    use crate::lifecycle::AttemptState;
    use crate::persistence::{AttemptFacts, AttemptMove, InputOutcome, InputRouting};
    let dir = tempfile::Builder::new()
        .prefix("m4t07-reserved-refused-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("I1")).await?;
    Connection::open(&path)?.execute_batch("UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1';
        INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A2','T','STARTING','sd',1,1,1);")?;
    let taken = store
        .route_input(InputRouting::Take {
            attempt: "A2".into(),
        })
        .await?
        .inputs;
    assert_eq!(taken.len(), 1);
    let receipt: String = Connection::open(&path)?.query_row(
        "SELECT result_json FROM receipts WHERE consumer='developer' AND message_id='I1'",
        [],
        |r| r.get(0),
    )?;
    assert!(
        receipt.contains("\"kind\":\"ack\""),
        "the reservation's receipt: {receipt}"
    );
    let finish = InputRouting::Finish {
        input_id: "I1".into(),
        attempt: "A2".into(),
        outcome: InputOutcome::Rejected("INPUT_FILE_DIGEST_MISMATCH".into()),
    };
    let first = store.route_input(finish.clone()).await?.reply;
    assert!(
        first.as_deref().is_some_and(
            |r| r.contains("\"kind\":\"rejected\"") && r.contains("INPUT_FILE_DIGEST_MISMATCH")
        ),
        "{first:?}"
    );
    let input = store.reader()?.input("I1")?.ok_or("input")?;
    assert_eq!(input.state, InputState::Rejected);
    assert_eq!(input.payload["reason"], "INPUT_FILE_DIGEST_MISMATCH");
    // One receipt, now the rejection; a replayed Finish is the same answer.
    let receipts: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM receipts WHERE consumer='developer' AND message_id='I1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(receipts, 1);
    assert_eq!(store.route_input(finish).await?.reply, first);
    // The attempt's transient end releases only what is still reserved: the rejected input stays rejected.
    store
        .move_attempt(AttemptMove {
            attempt_id: "A2".into(),
            from: AttemptState::Starting,
            to: AttemptState::Failed,
            facts: AttemptFacts {
                failure_reason: Some("INPUT_FILE_DIGEST_MISMATCH".into()),
                ..Default::default()
            },
        })
        .await?;
    store.settle_ended_inputs("p1").await?;
    let input = store.reader()?.input("I1")?.ok_or("input")?;
    assert_eq!(input.state, InputState::Rejected);
    let rejected: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='I1' AND json_extract(payload_json,'$.reason')='INPUT_FILE_DIGEST_MISMATCH'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(rejected, 1);
    Ok(())
}
#[tokio::test]
async fn test_017_02_unstarted_input_survives_prompt_budget_refusal() -> R {
    unstarted_input_is_returned("CONTEXT_BUDGET", false).await
}
#[tokio::test]
async fn test_017_05_unstarted_input_survives_reopen_before_start() -> R {
    unstarted_input_is_returned("reconciled before start", true).await
}

#[tokio::test]
async fn test_017_02_started_input_is_not_returned_on_failure_or_cancel() -> R {
    use crate::lifecycle::AttemptState;
    use crate::persistence::{AttemptMove, InputRouting};
    for end in [
        AttemptState::Failed,
        AttemptState::Cancelled,
        AttemptState::UnknownEffect,
    ] {
        let dir = tempfile::Builder::new()
            .prefix("m3t09-started-")
            .tempdir()?;
        let (store, path) = open(&dir)?;
        routed_world(&path)?;
        store.enqueue_input(steer("I1")).await?;
        Connection::open(&path)?.execute_batch("UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1'; INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A2','T','STARTING','sd',1,1,1),('A3','T','STARTING','sd',1,1,1);")?;
        assert_eq!(
            store
                .route_input(InputRouting::Take {
                    attempt: "A2".into()
                })
                .await?
                .inputs
                .len(),
            1
        );
        store
            .move_attempt(AttemptMove {
                attempt_id: "A2".into(),
                from: AttemptState::Starting,
                to: AttemptState::Running,
                facts: Default::default(),
            })
            .await?;
        store
            .move_attempt(AttemptMove {
                attempt_id: "A2".into(),
                from: AttemptState::Running,
                to: end,
                facts: Default::default(),
            })
            .await?;
        store.settle_ended_inputs("p1").await?;
        assert!(
            store
                .route_input(InputRouting::Take {
                    attempt: "A3".into()
                })
                .await?
                .inputs
                .is_empty()
        );
        let row = store.reader()?.input("I1")?.ok_or("input")?;
        assert_eq!(row.state, InputState::Rejected);
        assert_eq!(row.payload["reason"], "attempt_ended");
    }
    Ok(())
}

#[tokio::test]
async fn test_017_02_next_attempt_merge_has_a_durable_boundary_and_one_receipt() -> R {
    use crate::persistence::InputRouting;
    let dir = tempfile::Builder::new().prefix("m3t09-next-").tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let row = store
        .claim_inputs(std::time::SystemTime::now(), vec!["developer".into()], 5)
        .await?
        .and_then(crate::persistence::Claimed::start)
        .ok_or("no claim")?;
    let routed = store
        .route_input(InputRouting::Stage {
            row: row.clone(),
            attempt: None,
            now: std::time::SystemTime::now(),
        })
        .await?;
    assert!(
        routed.reply.is_some(),
        "fallback must durably route and acknowledge its input"
    );
    assert_eq!(
        store.reader()?.input("I1")?.ok_or("input")?.state,
        InputState::Queued
    );
    assert!(
        store
            .route_input(InputRouting::Take {
                attempt: "A1".into()
            })
            .await?
            .inputs
            .is_empty()
    );
    let conn = Connection::open(&path)?;
    conn.execute_batch("UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1'; INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A2','T','STARTING','sd',1,1,1);")?;
    let next = store
        .route_input(InputRouting::Take {
            attempt: "A2".into(),
        })
        .await?;
    assert_eq!(next.inputs.len(), 1);
    assert_eq!(next.inputs[0]["text"], "Stop and reply STEERED.");
    assert_eq!(
        store
            .route_input(InputRouting::Take {
                attempt: "A2".into()
            })
            .await?
            .inputs,
        next.inputs,
        "idempotent prompt preparation"
    );
    assert_eq!(
        store
            .route_input(InputRouting::Stage {
                row,
                attempt: None,
                now: std::time::SystemTime::now()
            })
            .await?
            .reply,
        routed.reply
    );
    assert_eq!(
        store.reader()?.input("I1")?.ok_or("input")?.state,
        InputState::Queued
    );
    store
        .move_attempt(crate::persistence::AttemptMove {
            attempt_id: "A2".into(),
            from: crate::lifecycle::AttemptState::Starting,
            to: crate::lifecycle::AttemptState::Running,
            facts: Default::default(),
        })
        .await?;
    let events = store.reader()?.events("R")?;
    let delivered: Vec<_> = events
        .iter()
        .filter(|(k, _)| k == "input.delivered")
        .collect();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].1["boundary"], "next_attempt");
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM receipts WHERE consumer='developer' AND message_id='I1'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn test_017_02_turn_ack_and_settlement_both_orders_never_reach_a_second_attempt() -> R {
    use crate::persistence::{InputOutcome, InputRouting};
    for settle_first in [false, true] {
        let dir = tempfile::Builder::new().prefix("m3t09-turn-").tempdir()?;
        let (store, path) = open(&dir)?;
        routed_world(&path)?;
        store.enqueue_input(steer("I1")).await?;
        let row = store
            .claim_inputs(std::time::SystemTime::now(), vec!["developer".into()], 5)
            .await?
            .and_then(crate::persistence::Claimed::start)
            .ok_or("claim")?;
        let staged = store
            .route_input(InputRouting::Stage {
                row,
                attempt: Some("A1".into()),
                now: std::time::SystemTime::now(),
            })
            .await?;
        assert_eq!(
            staged.steer.as_ref().map(|i| i.input_id.as_str()),
            Some("I1"),
            "reserve the running turn before sending"
        );
        let conn = Connection::open(&path)?;
        if settle_first {
            conn.execute(
                "UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1'",
                [],
            )?;
        }
        let ack = InputRouting::Finish {
            input_id: "I1".into(),
            attempt: "A1".into(),
            outcome: InputOutcome::Delivered,
        };
        store.route_input(ack.clone()).await?;
        if !settle_first {
            conn.execute(
                "UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1'",
                [],
            )?;
        }
        store.settle_ended_inputs("p1").await?;
        store.route_input(ack).await?;
        conn.execute_batch("INSERT INTO attempts(attempt_id,task_id,state,session_id,role_epoch,host_epoch,config_revision) VALUES ('A2','T','STARTING','sd',1,1,1);")?;
        assert!(
            store
                .route_input(InputRouting::Take {
                    attempt: "A2".into()
                })
                .await?
                .inputs
                .is_empty()
        );
        assert_eq!(
            store.reader()?.input("I1")?.ok_or("input")?.state,
            InputState::Applied
        );
        let events = store.reader()?.events("R")?;
        assert_eq!(
            events
                .iter()
                .filter(|(k, _)| k == "input.delivered")
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .find(|(k, _)| k == "input.delivered")
                .ok_or("delivery")?
                .1["boundary"],
            "turn"
        );
        assert_eq!(
            events.iter().filter(|(k, _)| k == "input.applied").count(),
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_017_02_end_before_stage_falls_back_but_epoch_change_before_ack_rejects() -> R {
    use crate::persistence::{InputOutcome, InputRouting};
    for rebind in [false, true] {
        let dir = tempfile::Builder::new().prefix("m3t09-fence-").tempdir()?;
        let (store, path) = open(&dir)?;
        routed_world(&path)?;
        store.enqueue_input(steer("I1")).await?;
        let row = store
            .claim_inputs(std::time::SystemTime::now(), vec!["developer".into()], 5)
            .await?
            .and_then(crate::persistence::Claimed::start)
            .ok_or("claim")?;
        let conn = Connection::open(&path)?;
        if !rebind {
            conn.execute(
                "UPDATE attempts SET state='SETTLED' WHERE attempt_id='A1'",
                [],
            )?;
        }
        let staged = store
            .route_input(InputRouting::Stage {
                row,
                attempt: Some("A1".into()),
                now: std::time::SystemTime::now(),
            })
            .await?;
        if rebind {
            assert!(staged.steer.is_some());
            conn.execute(
                "UPDATE role_bindings SET role_epoch=2 WHERE role='developer'",
                [],
            )?;
            store
                .route_input(InputRouting::Finish {
                    input_id: "I1".into(),
                    attempt: "A1".into(),
                    outcome: InputOutcome::Delivered,
                })
                .await?;
            // The reservation was sent and acknowledged: its external effect exists, so it ends
            // UNKNOWN_DELIVERY, not STALE_ROLE_EPOCH (ADR-036 M3H-56, M3LB-50).
            let input = store.reader()?.input("I1")?.ok_or("input")?;
            assert_eq!(input.state, InputState::Rejected);
            assert_eq!(input.payload["reason"], "UNKNOWN_DELIVERY");
        } else {
            assert!(staged.steer.is_none());
            assert!(staged.reply.is_some());
            assert_eq!(
                store.reader()?.input("I1")?.ok_or("input")?.payload["boundary"],
                "next_attempt"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_017_02_historical_deferred_request_is_never_backfilled() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m3t09-history-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    let key = crate::ids::child_id("A1", "request/old");
    store
        .commit(crate::persistence::Commit {
            events: vec![crate::persistence::NewEvent {
                intent: Intent::Progress,
                project_id: "p1".into(),
                run_id: Some("R".into()),
                event_id: crate::ids::child_id(&key, "deferred"),
                kind: crate::kinds::ProducedEventKind::RequestDeferred,
                payload: json!({"message_id":"old"}),
            }],
            ..Default::default()
        })
        .await?;
    let message = serde_json::from_value(
        json!({"schema_version":"1.0","message_id":"old","run_id":"R","task_id":"T","attempt_id":"A1","sender_role":"developer","recipient_role":"reviewer","role_epoch":1,"correlation_id":"c","causation_id":null,"idempotency_key":"old","expected_revision":1,"spec_sha256":"1".repeat(64),"candidate_id":null,"kind":"query","payload":{"question":"old question"}}),
    )?;
    assert_eq!(
        store
            .verifier_request(crate::persistence::VerifierRequest::Route(Box::new(
                message
            )))
            .await?,
        None
    );
    assert_eq!(
        Connection::open(&path)?.query_row("SELECT count(*) FROM input_queue", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn test_017_05_key_reuse_is_one_rejection_even_at_delivery_limit() -> R {
    use crate::delivery::{Dispatcher, InputTransport, SystemClock};
    let dir = tempfile::Builder::new().prefix("m3t09-key-").tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("M3")).await?;
    // Same (consumer,message_id), a receipt for different content: this is a real consume KeyReuse,
    // not a transport that merely returns a made-up failure.
    Connection::open(&path)?.execute("INSERT INTO receipts(consumer,message_id,applied_at,result_json) VALUES ('developer','M3','2026-11-21T00:00:00Z',?1)",params![json!({"message_id":"M3","kind":"ack","input_sha256":"0".repeat(64)}).to_string()])?;
    let clock = SystemClock;
    let transport = InputTransport {
        store: &store,
        clock: &clock,
    };
    let dispatch = Dispatcher {
        store: &store,
        clock: &clock,
        transport: &transport,
        roles: vec!["developer".into()],
        max_attempts: 1,
        batch: 32,
    };
    dispatch.tick().await?;
    dispatch.tick().await?;
    let input = store.reader()?.input("M3")?.ok_or("input")?;
    assert_eq!(
        input.state,
        InputState::Rejected,
        "KeyReuse must reject, not replay another input's receipt"
    );
    assert_eq!(input.payload["reason"], "KEY_REUSE");
    let conn = Connection::open(&path)?;
    assert_eq!(
        conn.query_row("SELECT state FROM outbox WHERE message_id='M3'", [], |r| {
            r.get::<_, String>(0)
        })?,
        "ACKED"
    );
    assert_eq!(
        conn.query_row(
            "SELECT attempt_count FROM outbox WHERE message_id='M3'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    let events = store.reader()?.events("R")?;
    assert_eq!(
        events
            .iter()
            .filter(|(k, _)| k == "outbox.rejected")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|(k, _)| k == "outbox.dead_letter")
            .count(),
        0
    );
    Ok(())
}

#[tokio::test]
async fn test_017_05_duplicate_consumers_and_late_settlement_orders_apply_once() -> R {
    use crate::persistence::{Claimed, Settlement};
    for failure_first in [true, false] {
        let dir = tempfile::Builder::new()
            .prefix("m3t09-overlap-")
            .tempdir()?;
        let (store, path) = open(&dir)?;
        routed_world(&path)?;
        store.enqueue_input(steer("M2")).await?;
        let now = std::time::SystemTime::now();
        let one = store
            .claim_inputs(now, vec!["developer".into()], 5)
            .await?
            .and_then(Claimed::start)
            .ok_or("first")?;
        let first = store.consume_input(one.clone(), now).await?;
        // Consumer committed, but its ACK is deliberately held. The next generation can now overlap it.
        let later = now + std::time::Duration::from_secs(60);
        let two = store
            .claim_inputs(later, vec!["developer".into()], 5)
            .await?
            .and_then(Claimed::start)
            .ok_or("second")?;
        let (a, b) = tokio::join!(
            store.consume_input(two.clone(), later),
            store.consume_input(one.clone(), later)
        );
        assert_eq!(a?, first);
        assert_eq!(b?, first);
        if failure_first {
            store
                .settle_outbox(
                    "M2",
                    one.attempt_count,
                    Settlement::Failed("lost ACK".into()),
                    5,
                )
                .await?;
        }
        store
            .settle_outbox("M2", two.attempt_count, Settlement::Delivered, 5)
            .await?;
        if !failure_first {
            store
                .settle_outbox(
                    "M2",
                    one.attempt_count,
                    Settlement::Failed("late failure".into()),
                    5,
                )
                .await?;
        }
        let conn = Connection::open(&path)?;
        assert_eq!(
            conn.query_row(
                "SELECT state||':'||attempt_count FROM outbox WHERE message_id='M2'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "ACKED:2"
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM receipts WHERE consumer='developer' AND message_id='M2'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(
            store
                .reader()?
                .events("R")?
                .iter()
                .filter(|(k, _)| k == "input.delivered")
                .count(),
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_017_05_both_claim_paths_exclude_verification_even_with_an_input_notice() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m3t09-handoff-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.commit(Commit{events:vec![NewEvent{intent:Intent::Progress,project_id:"p1".into(),run_id:Some("R".into()),event_id:"handoff".into(),kind:crate::kinds::ProducedEventKind::VerificationHandoffReissued,payload:json!({})}],outbox:vec![NewOutbox{message_id:"verify".into(),event:0,run_id:Some("R".into()),recipient_role:"developer".into(),role_epoch:1,payload:json!({"notice":"input","kind":"ASK","payload":{"handoff_kind":"verification"}})}],..Default::default()}).await?;
    let now = std::time::SystemTime::now();
    let (inputs, messages) = tokio::join!(
        store.claim_inputs(now, vec!["developer".into()], 1),
        store.claim_outbox(now, vec!["developer".into()], 1)
    );
    assert!(inputs?.is_none());
    assert!(messages?.is_none());
    assert_eq!(
        Connection::open(&path)?.query_row(
            "SELECT state||':'||attempt_count FROM outbox WHERE message_id='verify'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "PENDING:0"
    );
    Ok(())
}

#[tokio::test]
async fn test_017_05_unanswered_turn_at_delivery_limit_preserves_unknown_delivery() -> R {
    use crate::persistence::{Claimed, InputOutcome, InputRouting};
    let dir = tempfile::Builder::new().prefix("m3t09-limit-").tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let now = std::time::SystemTime::now();
    let row = store
        .claim_inputs(now, vec!["developer".into()], 1)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim")?;
    assert!(
        store
            .route_input(InputRouting::Stage {
                row,
                attempt: Some("A1".into()),
                now,
            })
            .await?
            .steer
            .is_some()
    );
    assert!(
        store
            .claim_inputs(
                now + std::time::Duration::from_secs(60),
                vec!["developer".into()],
                1
            )
            .await?
            .is_none()
    );
    let row = store.reader()?.input("I1")?.ok_or("input")?;
    assert_eq!(row.state, InputState::Rejected);
    assert_eq!(row.payload["reason"], "UNKNOWN_DELIVERY");
    // A late successful answer cannot undo the unknown-effect rejection.
    store
        .route_input(InputRouting::Finish {
            input_id: "I1".into(),
            attempt: "A1".into(),
            outcome: InputOutcome::Delivered,
        })
        .await?;
    assert_eq!(
        store.reader()?.input("I1")?.ok_or("input")?.payload["reason"],
        "UNKNOWN_DELIVERY"
    );
    assert_eq!(
        Connection::open(&path)?.query_row(
            "SELECT state||':'||attempt_count FROM outbox WHERE message_id='I1'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "DEAD_LETTER:1"
    );
    Ok(())
}

#[tokio::test]
async fn test_017_05_unanswered_turn_reservation_cannot_be_sent_again_or_merged() -> R {
    use crate::persistence::{Claimed, InputOutcome, InputRouting};
    let dir = tempfile::Builder::new()
        .prefix("m3t09-reserve-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let now = std::time::SystemTime::now();
    let one = store
        .claim_inputs(now, vec!["developer".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim")?;
    assert!(
        store
            .route_input(InputRouting::Stage {
                row: one,
                attempt: Some("A1".into()),
                now
            })
            .await?
            .steer
            .is_some()
    );
    let later = now + std::time::Duration::from_secs(60);
    let two = store
        .claim_inputs(later, vec!["developer".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("redelivery")?;
    let retry = store
        .route_input(InputRouting::Stage {
            row: two,
            attempt: Some("A1".into()),
            now: later,
        })
        .await?;
    assert!(retry.steer.is_none());
    assert!(retry.reply.is_some());
    store
        .route_input(InputRouting::Finish {
            input_id: "I1".into(),
            attempt: "A1".into(),
            outcome: InputOutcome::Delivered,
        })
        .await?;
    let row = store.reader()?.input("I1")?.ok_or("input")?;
    assert_eq!(row.state, InputState::Rejected);
    assert_eq!(row.payload["reason"], "UNKNOWN_DELIVERY");
    Ok(())
}

#[tokio::test]
async fn test_017_05_ended_run_preserves_unknown_turn_delivery() -> R {
    use crate::persistence::{Claimed, InputOutcome, InputRouting};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("reserved")).await?;
    store.enqueue_input(steer("unsent")).await?;
    let now = std::time::SystemTime::now();
    let row = store
        .claim_inputs(now, vec!["developer".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim")?;
    assert_eq!(row.message_id, "reserved");
    assert!(
        store
            .route_input(InputRouting::Stage {
                row,
                attempt: Some("A1".into()),
                now,
            })
            .await?
            .steer
            .is_some()
    );
    Connection::open(&path)?.execute_batch("UPDATE runs SET state='CANCELLED' WHERE run_id='R';
        INSERT INTO events(event_id, project_id, run_id, kind, payload_json, created_at)
        SELECT 'R/result/' || revision, 'p1', 'R', 'run.result', '{\"state\":\"CANCELLED\"}', '2026-11-24T00:00:00Z' FROM runs WHERE run_id='R';")?;
    assert!(
        store
            .claim_inputs(
                now + std::time::Duration::from_secs(60),
                vec!["developer".into()],
                5
            )
            .await?
            .is_none()
    );
    let reader = store.reader()?;
    let reserved = reader.input("reserved")?.ok_or("reserved")?;
    assert_eq!(reserved.state, InputState::Rejected);
    assert_eq!(reserved.payload["reason"], "UNKNOWN_DELIVERY");
    assert_eq!(
        reader.input("unsent")?.ok_or("unsent")?.payload["reason"],
        "run_ended"
    );
    store
        .route_input(InputRouting::Finish {
            input_id: "reserved".into(),
            attempt: "A1".into(),
            outcome: InputOutcome::Delivered,
        })
        .await?;
    store.settle_ended_inputs("p1").await?;
    assert_eq!(reader.input("reserved")?, Some(reserved));
    let conn = Connection::open(&path)?;
    assert_eq!(
        conn.query_row(
            "SELECT state||':'||attempt_count FROM outbox WHERE message_id='reserved'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "DEAD_LETTER:1"
    );
    assert_eq!(conn.query_row("SELECT count(*) FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='reserved'", [], |r|r.get::<_,i64>(0))?, 1);
    Ok(())
}

/// Stage one STEER as a reserved turn of A1 (`delivery_pending=true`).
async fn reserved_turn(
    prefix: &str,
) -> Result<(tempfile::TempDir, Store, PathBuf), Box<dyn std::error::Error>> {
    use crate::persistence::{Claimed, InputRouting};
    let dir = tempfile::Builder::new().prefix(prefix).tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("I1")).await?;
    let now = std::time::SystemTime::now();
    let row = store
        .claim_inputs(now, vec!["developer".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim")?;
    let staged = store
        .route_input(InputRouting::Stage {
            row,
            attempt: Some("A1".into()),
            now,
        })
        .await?;
    assert!(staged.steer.is_some(), "the turn is reserved");
    Ok((dir, store, path))
}

fn rejections(path: &Path) -> Result<i64, Box<dyn std::error::Error>> {
    Ok(Connection::open(path)?.query_row(
        "SELECT count(*) FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='I1'",
        [],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn test_017_05_pending_turn_ends_unknown_in_both_orders_on_cancel_and_rebind() -> R {
    use crate::persistence::{InputOutcome, InputRouting};
    for cancel in [true, false] {
        for receipt_first in [true, false] {
            for outcome in [
                InputOutcome::Delivered,
                InputOutcome::Rejected("UNKNOWN_DELIVERY".into()),
            ] {
                let case = format!("cancel={cancel} receipt_first={receipt_first} {outcome:?}");
                let (_dir, store, path) = reserved_turn("m3lb50-order-").await?;
                let conn = Connection::open(&path)?;
                if cancel {
                    conn.execute(
                        "UPDATE runs SET state='CANCEL_REQUESTED' WHERE run_id='R'",
                        [],
                    )?;
                } else {
                    conn.execute(
                        "UPDATE role_bindings SET role_epoch=2 WHERE role='developer'",
                        [],
                    )?;
                }
                let finish = InputRouting::Finish {
                    input_id: "I1".into(),
                    attempt: "A1".into(),
                    outcome: outcome.clone(),
                };
                let mut replies = Vec::new();
                if receipt_first {
                    replies.push(store.route_input(finish.clone()).await?.reply);
                }
                if cancel {
                    conn.execute_batch("UPDATE runs SET state='CANCELLED' WHERE run_id='R';
                        INSERT INTO events(event_id, project_id, run_id, kind, payload_json, created_at)
                        SELECT 'R/result/' || revision, 'p1', 'R', 'run.result', '{\"state\":\"CANCELLED\"}', '2026-11-24T00:00:00Z' FROM runs WHERE run_id='R';")?;
                }
                store.settle_ended_inputs("p1").await?;
                replies.push(store.route_input(finish.clone()).await?.reply);
                store.settle_ended_inputs("p1").await?;
                let input = store.reader()?.input("I1")?.ok_or("input")?;
                assert_eq!(input.state, InputState::Rejected, "{case}");
                assert_eq!(input.payload["reason"], "UNKNOWN_DELIVERY", "{case}");
                assert_eq!(rejections(&path)?, 1, "{case}");
                for reply in replies {
                    let reply: Value = serde_json::from_str(&reply.ok_or("reply")?)?;
                    assert_eq!(reply["kind"], "rejected", "{case}");
                    assert_eq!(reply["reason"], "UNKNOWN_DELIVERY", "{case}");
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_017_05_redelivered_pending_turn_after_rebind_stays_unknown() -> R {
    use crate::persistence::Claimed;
    use crate::persistence::InputRouting;
    let (_dir, store, path) = reserved_turn("m3lb50-stage-").await?;
    Connection::open(&path)?.execute(
        "UPDATE role_bindings SET role_epoch=2 WHERE role='developer'",
        [],
    )?;
    // The host crashed after Stage; the lease expires and the notice is claimed again.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let row = store
        .claim_inputs(later, vec!["developer".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("redelivery")?;
    let routed = store
        .route_input(InputRouting::Stage {
            row,
            attempt: Some("A1".into()),
            now: later,
        })
        .await?;
    assert!(routed.steer.is_none(), "never sent a second time");
    let reply: Value = serde_json::from_str(&routed.reply.ok_or("reply")?)?;
    assert_eq!(reply["reason"], "UNKNOWN_DELIVERY");
    let input = store.reader()?.input("I1")?.ok_or("input")?;
    assert_eq!(input.state, InputState::Rejected);
    assert_eq!(input.payload["reason"], "UNKNOWN_DELIVERY");
    store.settle_ended_inputs("p1").await?;
    assert_eq!(rejections(&path)?, 1);
    Ok(())
}

#[tokio::test]
async fn test_017_05_receipt_that_disproves_the_effect_keeps_the_stale_reason() -> R {
    use crate::persistence::{InputOutcome, InputRouting};
    for outcome in [
        InputOutcome::NextAttempt,
        InputOutcome::Rejected("steer refused".into()),
    ] {
        let (_dir, store, path) = reserved_turn("m3lb50-unsent-").await?;
        Connection::open(&path)?.execute(
            "UPDATE role_bindings SET role_epoch=2 WHERE role='developer'",
            [],
        )?;
        store
            .route_input(InputRouting::Finish {
                input_id: "I1".into(),
                attempt: "A1".into(),
                outcome: outcome.clone(),
            })
            .await?;
        store.settle_ended_inputs("p1").await?;
        let input = store.reader()?.input("I1")?.ok_or("input")?;
        assert_eq!(input.state, InputState::Rejected, "{outcome:?}");
        assert_eq!(input.payload["reason"], "STALE_ROLE_EPOCH", "{outcome:?}");
        assert_eq!(rejections(&path)?, 1, "{outcome:?}");
    }
    Ok(())
}

#[tokio::test]
async fn test_017_05_receipt_replay_checks_envelope_and_preserves_legacy_receipts() -> R {
    use crate::persistence::{Claimed, InputRouting};
    let dir = tempfile::Builder::new()
        .prefix("m3t09-receipt-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    routed_world(&path)?;
    store.enqueue_input(steer("M2")).await?;
    let now = std::time::SystemTime::now();
    let row = store
        .claim_inputs(now, vec!["developer".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim")?;
    store.consume_input(row.clone(), now).await?;
    let mut changed = row.clone();
    changed.payload["text"] = json!("different");
    assert!(matches!(
        store.consume_input(changed.clone(), now).await,
        Err(PersistError::KeyReuse(_))
    ));
    assert!(matches!(
        store
            .route_input(InputRouting::Stage {
                row: changed,
                attempt: None,
                now
            })
            .await,
        Err(PersistError::KeyReuse(_))
    ));
    // S3 receipts predate the input digest. Replay remains safe after envelope equality and preserves that history.
    let legacy = json!({"message_id":"M2","kind":"ack","reason":null}).to_string();
    Connection::open(&path)?.execute(
        "UPDATE receipts SET result_json=?1 WHERE message_id='M2'",
        params![legacy],
    )?;
    assert_eq!(
        store.consume_input(row.clone(), now).await?,
        Some(legacy.clone())
    );
    assert_eq!(
        store
            .route_input(InputRouting::Stage {
                row,
                attempt: None,
                now
            })
            .await?
            .reply,
        Some(legacy)
    );
    assert_eq!(
        store
            .reader()?
            .events("R")?
            .iter()
            .filter(|(k, _)| k == "input.delivered")
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn test_017_05_idle_sweeps_do_not_cross_the_write_fault_boundary() -> R {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Debug, Default)]
    struct Commits(AtomicUsize);
    impl crate::persistence::FaultHooks for Commits {
        fn before_commit(&self) -> Result<(), PersistError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    let dir = tempfile::Builder::new().prefix("m3t09-idle-").tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let hooks = Arc::new(Commits::default());
    let store = Store::open(
        &path,
        Options {
            faults: hooks.clone(),
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    seed(&path)?;
    let before = hooks.0.load(Ordering::SeqCst);
    store.settle_ended_inputs("p1").await?;
    store.settle_ended_inputs("p1").await?;
    assert_eq!(
        hooks.0.load(Ordering::SeqCst),
        before,
        "an empty sweep must not consume the next real write's fault barrier"
    );
    Ok(())
}

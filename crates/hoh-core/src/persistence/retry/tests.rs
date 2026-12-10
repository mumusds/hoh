//! TEST-042-01 against a real store: a scripted agent's failures, the persisted retry state after each, and the
//! dispatches the pace and the rounds make on either side of each `next_retry_at` (a FakeClock through the context, a
//! fixed jitter seed).

use crate::decision::Context;
use crate::persistence::{Ending, Options, Store, selftest};
use crate::retry::{self, FailureClass, SplitMix64};
use crate::time::{parse_rfc3339, rfc3339_utc};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

mod artifact_metadata;

// A fixture registration that predates the simulated crash; this test-only file is outside the product guard.
fn register_before_crash(path: &Path, row: &crate::persistence::ArtifactRow) -> R {
    let mut conn = Connection::open(path)?;
    let tx = conn.transaction()?;
    crate::persistence::runner::register(&tx, std::slice::from_ref(row))?;
    tx.commit()?;
    Ok(())
}

fn artifact_world(path: &Path, root: &Path) -> R {
    let conn = Connection::open(path)?;
    conn.execute_batch(WORLD)?;
    conn.execute(
        "UPDATE projects SET repo_path=?1 WHERE project_id='p1'",
        [root.to_str().ok_or("root")?],
    )?;
    Ok(())
}

fn change_registered_kind(path: &Path, sha: &str, kind: &str) -> R {
    Connection::open(path)?.execute(
        "UPDATE ui_object_metadata SET text_kind=?1 WHERE object_sha256=?2",
        [kind, sha],
    )?;
    Ok(())
}

fn open(dir: &tempfile::TempDir) -> R<(Store, PathBuf)> {
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    Ok((Store::open(&path, options)?, path))
}

/// Run R (RUNNING) with one developer task T1 READY, its role bound to a session with the developer's capabilities.
const WORLD: &str = "
INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-07T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES ('R', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
  ('sd', 'claude', 'developer', '1', '{\"structured_events\": true, \"command_exec\": true}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
  ('T1', 'R', 's1', 'READY', 1, 'developer', 1, 1);
";

fn context(now: SystemTime) -> Context {
    Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events", "command_exec"]
                .map(str::to_owned)
                .into_iter()
                .collect(),
        )]
        .into(),
        now: Some(now),
        ..Context::default()
    }
}

fn at(text: &str) -> R<SystemTime> {
    parse_rfc3339(text).ok_or_else(|| format!("not a time: {text}").into())
}

// DC-M4T03S5c: the public repair producer must determine its actual Task transition.
#[tokio::test]
async fn cr044_repair_hold_is_determined_by_additive_event_facts() -> R {
    use crate::persistence::{AttemptFacts, Repair, RepairRequest, RepairVerdict};
    let mut observations = Vec::new();
    for hold in [false, true] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-repair-audit-")
            .tempdir()?;
        let (store, path) = open(&dir)?;
        // Only the existing project/spec/session fixture is seeded. The state under audit is
        // reached and changed through the scheduler, runner and repair Store entry points.
        Connection::open(&path)?.execute_batch(WORLD)?;
        let clock = at("2026-11-07T00:00:00Z")?;
        let dispatched = store
            .schedule_round("R", context(clock))
            .await?
            .dispatched
            .ok_or("no dispatch")?;
        let notice = store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|d| d.attempt_id == dispatched.attempt_id)
            .ok_or("no notice")?;
        assert!(store.runner_received(notice, clock).await?);
        assert!(
            store
                .runner_running(&dispatched.attempt_id, AttemptFacts::default(), json!({}))
                .await?
        );
        let reader = store.reader()?;
        let before = reader.events_after(0, 500)?.last().ok_or("no events")?.seq;
        assert_eq!(
            store
                .request_repair(RepairRequest {
                    run_id: "R".into(),
                    task_id: "T1".into(),
                    repair: Repair::Local {
                        fingerprint: "F".into()
                    },
                    limit: 0,
                    detail: "same audited request".into(),
                    action_id: Some("same-action".into()),
                    hold,
                })
                .await?,
            RepairVerdict::Refused { count: 0 }
        );
        let events: Vec<_> = reader
            .events_after(before, 500)?
            .into_iter()
            .map(|e| (e.event_id, e.run_id, e.kind, e.payload))
            .collect();
        let state: String = Connection::open(&path)?.query_row(
            "SELECT state FROM tasks WHERE task_id='T1'",
            [],
            |r| r.get(0),
        )?;
        eprintln!("CR044 repair hold={hold}: state={state}, events={events:?}");
        observations.push((state, events));
    }
    assert_eq!(observations[0].0, "BLOCKED");
    assert_eq!(observations[1].0, "RUNNING");
    let changed = &observations[0].1[0].3;
    let held = &observations[1].1[0].3;
    assert_eq!(
        changed["task_transition"],
        json!({"from":"RUNNING","to":"BLOCKED"})
    );
    assert!(held.get("task_transition").is_some());
    assert_eq!(held["task_transition"], Value::Null);
    // Every previously equal field is still identical; only the additive fact distinguishes them.
    for (_, _, _, p) in observations.iter_mut().flat_map(|o| &mut o.1) {
        p.as_object_mut()
            .ok_or("payload object")?
            .remove("task_transition");
    }
    assert_eq!(observations[0].1, observations[1].1);
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_runner_started_at_is_write_once_and_rolls_back() -> R {
    use crate::lifecycle::AttemptState;
    use crate::persistence::{AttemptFacts, AttemptMove, PersistError};
    let dir = tempfile::Builder::new()
        .prefix("m4t03-start-runner-")
        .tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let clock = at("2026-11-07T00:00:00Z")?;
    let dispatched = store
        .schedule_round("R", context(clock))
        .await?
        .dispatched
        .ok_or("no dispatch")?;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == dispatched.attempt_id)
        .ok_or("no notice")?;
    assert!(store.runner_received(notice, clock).await?);
    let reader = store.reader()?;
    let before = reader
        .attempt(&dispatched.attempt_id)?
        .ok_or("no attempt")?;
    assert_eq!(before.started_at.as_deref(), Some("2026-11-07T00:00:00Z"));
    let events = reader.events_after(0, 500)?;
    let db = Connection::open(&path)?;
    let snapshot = || -> rusqlite::Result<(String, i64, i64)> {
        db.query_row("SELECT (SELECT state FROM tasks WHERE task_id='T1'), (SELECT count(*) FROM leases), (SELECT count(*) FROM effects)", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
    };
    let counts = snapshot()?;
    let change = |start: &str| AttemptMove {
        attempt_id: dispatched.attempt_id.clone(),
        from: AttemptState::Starting,
        to: AttemptState::Running,
        facts: AttemptFacts {
            started_at: Some(start.to_owned()),
            pid: Some(4242),
            ..Default::default()
        },
    };
    let err = store
        .runner_running(
            &dispatched.attempt_id,
            change("2026-11-07T00:00:01Z").facts,
            json!({}),
        )
        .await
        .expect_err("changing the immutable start must fail");
    assert!(matches!(err, PersistError::IntegrityViolation(_)), "{err}");
    assert_eq!(reader.attempt(&dispatched.attempt_id)?, Some(before));
    assert_eq!(reader.events_after(0, 500)?, events);
    assert_eq!(snapshot()?, counts);
    assert!(
        store
            .runner_running(
                &dispatched.attempt_id,
                change("2026-11-07T00:00:00Z").facts,
                json!({})
            )
            .await?
    );
    let after = reader
        .attempt(&dispatched.attempt_id)?
        .ok_or("no attempt")?;
    assert_eq!(after.started_at.as_deref(), Some("2026-11-07T00:00:00Z"));
    assert_eq!(after.state, AttemptState::Running);
    // Equal bytes do not bypass the ordinary state CAS.
    assert!(matches!(
        store.move_attempt(change("2026-11-07T00:00:00Z")).await,
        Err(PersistError::StaleState { .. })
    ));
    Ok(())
}

fn run_state(path: &Path) -> R<String> {
    Ok(
        Connection::open(path)?.query_row(
            "SELECT state FROM runs WHERE run_id = 'R'",
            [],
            |r| r.get(0),
        )?,
    )
}

/// What the tick does at `now`: the pace, then rounds until nothing more is dispatched; the attempts dispatched.
async fn tick(store: &Store, now: SystemTime) -> R<Vec<String>> {
    store.pace_run("R", context(now)).await?;
    let mut dispatched = Vec::new();
    while let Some(d) = store.schedule_round("R", context(now)).await?.dispatched {
        dispatched.push(d.attempt_id);
    }
    Ok(dispatched)
}

/// `at` in milliseconds since the epoch, as the FakeClock log records it (M2T19R-61).
fn millis_of(at: SystemTime) -> u128 {
    at.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn keep(name: &str, value: &Value) -> R {
    if let Some(dir) = std::env::var_os("HOH_EVIDENCE_DIR") {
        std::fs::write(
            Path::new(&dir).join(name),
            serde_json::to_vec_pretty(value)?,
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn test_042_01_failures_wait_for_their_retry_after_or_jitter_and_only_then_dispatch() -> R {
    const SEED: u64 = 0x0042_0001;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let mut rng = SplitMix64::new(SEED);
    // The scripted agent: 503 without Retry-After five times, then 429 with Retry-After: 120.
    let script: Vec<(&str, FailureClass)> = (0..5)
        .map(|_| ("503", FailureClass::Transient { retry_after: None }))
        .chain([(
            "429",
            FailureClass::Transient {
                retry_after: Some(Duration::from_secs(120)),
            },
        )])
        .collect();
    let mut clock = at("2026-11-07T00:00:00Z")?;
    let mut log = Vec::new();
    let mut snapshots = Vec::new();
    let mut dispatched = tick(&store, clock).await?;
    log.push(
        json!({"at_ms": millis_of(clock), "dispatched": dispatched, "run": run_state(&path)?}),
    );
    for (n, (status, class)) in script.iter().enumerate() {
        let [attempt] = dispatched.as_slice() else {
            return Err(format!("failure {n}: dispatched {dispatched:?}").into());
        };
        let attempt = attempt.clone();
        let notice = store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|d| d.attempt_id == attempt)
            .ok_or("no dispatch notice")?;
        assert!(store.runner_received(notice, clock).await?);
        // It fails a second and a bit after its dispatch (the store keeps the second).
        let failed_at = clock + Duration::from_millis(1_300);
        let draw = rng.next_u32();
        assert!(
            store
                .runner_finished(
                    &attempt,
                    Ending {
                        success: false,
                        detail: format!("HTTP {status}"),
                        class: *class,
                        at: failed_at,
                        draw,
                        observed: Default::default(),
                        unknown_effect: false,
                    },
                )
                .await?
        );
        let (count, next, ended): (i64, String, String) = Connection::open(&path)?.query_row(
            "SELECT t.attempt_count, t.next_retry_at, a.ended_at FROM tasks t JOIN attempts a ON a.attempt_id = ?1 \
             WHERE t.task_id = 'T1'",
            [&attempt],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let (next_at, ended_at) = (at(&next)?, at(&ended)?);
        let waited = next_at.duration_since(ended_at)?;
        let bound = retry::bound(u32::try_from(n)?);
        assert_eq!(count, i64::try_from(n)? + 1, "failure {n}");
        match class {
            FailureClass::Transient { retry_after: None } => {
                assert!(waited <= bound, "failure {n}: {waited:?} > {bound:?}");
            }
            FailureClass::Transient {
                retry_after: Some(after),
            } => assert_eq!(waited, *after, "the 429 waits its Retry-After exactly"),
            _ => unreachable!(),
        }
        snapshots.push(json!({
            "failure": n, "status": status, "attempt": attempt, "draw": draw, "failed_at": rfc3339_utc(failed_at),
            "ended_at": ended, "attempt_count": count, "next_retry_at": next, "waited_s": waited.as_secs(),
            // The jitter's bound, for a wait without Retry-After.
            "bound_s": matches!(class, FailureClass::Transient { retry_after: None }).then(|| bound.as_secs()),
        }));
        clock = failed_at;
        let none = tick(&store, clock).await?;
        assert!(none.is_empty(), "failure {n}: dispatched at once: {none:?}");
        // The wait: WAITING_EXTERNAL until next_retry_at, no dispatch 1 ms before it, one at it.
        if next_at > clock {
            assert_eq!(run_state(&path)?, "WAITING_EXTERNAL", "failure {n}");
            log.push(
                json!({"at": rfc3339_utc(clock), "dispatched": none, "run": run_state(&path)?}),
            );
            let before = next_at - Duration::from_millis(1);
            if before > clock {
                clock = before;
                let none = tick(&store, clock).await?;
                assert!(none.is_empty(), "failure {n}: dispatched 1 ms early");
                assert_eq!(run_state(&path)?, "WAITING_EXTERNAL", "failure {n}");
                log.push(json!({"at_ms": millis_of(clock), "before_next_retry_at": rfc3339_utc(next_at), "dispatched": none, "run": run_state(&path)?}));
            }
        }
        clock = next_at.max(clock);
        dispatched = tick(&store, clock).await?;
        assert_eq!(dispatched.len(), 1, "failure {n}: at next_retry_at");
        if next_at > failed_at {
            // Woken for its due task (the resume names it).
            let due: String = Connection::open(&path)?.query_row(
                "SELECT json_extract(payload_json, '$.due') FROM events WHERE kind = 'run.resumed' ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(due, "[\"T1\"]", "failure {n}");
        }
        assert_eq!(run_state(&path)?, "RUNNING", "failure {n}");
        log.push(
            json!({"at": rfc3339_utc(clock), "dispatched": dispatched, "run": run_state(&path)?}),
        );
    }
    keep(
        "test-042-01.json",
        &json!({"seed": SEED, "clock_and_dispatches": log, "snapshots": snapshots}),
    )?;
    Ok(())
}

fn count(path: &Path, sql: &str) -> R<i64> {
    Ok(Connection::open(path)?.query_row(sql, [], |r| r.get(0))?)
}

#[tokio::test]
async fn test_042_05_repairs_past_their_limits_are_refused_for_a_decision_across_a_restart() -> R {
    use crate::persistence::{Repair, RepairRequest, RepairVerdict};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'IMPLEMENTED', revision = 4 WHERE task_id = 'T1';
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, ended_at) VALUES
           ('A1', 'T1', 'SETTLED', 1, 1, 1, '2026-11-07T00:00:00Z');"
    ))?;
    let local = |n: u32| RepairRequest {
        run_id: "R".to_owned(),
        task_id: "T1".to_owned(),
        repair: Repair::Local {
            fingerprint: "F".to_owned(),
        },
        limit: 3,
        detail: format!("local repair {n} of F"),
        action_id: None,
        hold: false,
    };
    let protocol = |n: u32| RepairRequest {
        run_id: "R".to_owned(),
        task_id: "T1".to_owned(),
        repair: Repair::Protocol {
            attempt_id: "A1".to_owned(),
        },
        limit: 2,
        detail: format!("protocol correction {n} of A1"),
        action_id: None,
        hold: false,
    };
    // F's three local repairs (each failed) and A1's two protocol corrections.
    for n in 1..=3 {
        assert_eq!(
            store.request_repair(local(n)).await?,
            RepairVerdict::Granted { count: n }
        );
    }
    for n in 1..=2 {
        assert_eq!(
            store.request_repair(protocol(n)).await?,
            RepairVerdict::Granted { count: n }
        );
    }
    // A restart: the store closed and opened again reads the persisted counts.
    drop(store);
    let (store, path) = open(&dir)?;
    let counts = (
        store.repair_count("R", &local(0).repair).await?,
        store.repair_count("R", &protocol(0).repair).await?,
    );
    assert_eq!(counts, (3, 2));
    let attempts_before = count(&path, "SELECT count(*) FROM attempts")?;
    let dispatches_before = count(
        &path,
        "SELECT count(*) FROM outbox WHERE json_extract(payload_json, '$.kind') = 'dispatch'",
    )?;
    // The fourth local repair and the third protocol correction: refused, each escalated to a decision.
    assert_eq!(
        store.request_repair(local(4)).await?,
        RepairVerdict::Refused { count: 3 }
    );
    assert_eq!(
        store.request_repair(protocol(3)).await?,
        RepairVerdict::Refused { count: 2 }
    );
    let decisions = count(
        &path,
        "SELECT count(*) FROM events WHERE kind = 'need_decision'",
    )?;
    let dispatches = count(
        &path,
        "SELECT count(*) FROM outbox WHERE json_extract(payload_json, '$.kind') = 'dispatch'",
    )? - dispatches_before;
    let attempts = count(&path, "SELECT count(*) FROM attempts")? - attempts_before;
    let task: String = Connection::open(&path)?.query_row(
        "SELECT state FROM tasks WHERE task_id = 'T1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!((decisions, dispatches, attempts), (2, 0, 0));
    assert_ne!(task, "ACCEPTED");
    // Refused for a decision: the task is BLOCKED for one (ADR-020 decision 10, M2T19R-56).
    let reason: String = Connection::open(&path)?.query_row(
        "SELECT blocked_reason FROM tasks WHERE task_id = 'T1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        (task.as_str(), reason.as_str()),
        ("BLOCKED", "NEED_DECISION")
    );
    // Still refused after another restart: the counts do not reset.
    drop(store);
    let (store, _) = open(&dir)?;
    assert_eq!(
        store.request_repair(local(5)).await?,
        RepairVerdict::Refused { count: 3 }
    );
    keep(
        "test-042-05.json",
        &json!({
            "counts_after_reload": {"local_F": counts.0, "protocol_A1": counts.1},
            "need_decision_events": decisions, "dispatches": dispatches, "new_attempts": attempts, "task_state": task,
        }),
    )?;
    Ok(())
}

#[tokio::test]
async fn a_work_attempts_bridge_lines_are_kept_with_its_observed_effect_whatever_its_end() -> R {
    // docs/adr/ADR-028.md decision 2: a work attempt's bridge lines (its TaskResult, its messages) are recorded in the
    // transaction of its work's OBSERVED, success or not, so its completion and a reconcile after a crash read the same
    // lines; a supervision turn's stay its outputs (ADR-025 decision 8).
    for success in [true, false] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!(
            "{WORLD}
             UPDATE tasks SET state = 'RUNNING', revision = 3 WHERE task_id = 'T1';
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
               ('A1', 'T1', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');
             INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{}', 'A1', 'STARTED');",
            crate::reconcile::work_key("A1")
        ))?;
        let lines = ["{\"status\": \"COMPLETED\"}", "second line"];
        assert!(
            store
                .runner_effect(
                    "A1",
                    &crate::reconcile::work_key("A1"),
                    crate::reconcile::EffectState::Started,
                    crate::reconcile::EffectState::Observed,
                    json!({"success": success, "detail": "turn", "messages": lines}),
                )
                .await?
        );
        let kept: String = Connection::open(&path)?.query_row(
            "SELECT payload_json FROM events WHERE kind = 'attempt.outputs'",
            [],
            |r| r.get(0),
        )?;
        let kept: Value = serde_json::from_str(&kept)?;
        assert_eq!(kept["attempt_id"], "A1");
        assert_eq!(kept["success"], success);
        assert_eq!(kept["lines"], json!(lines));
        let in_effect = count(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'effect.observed' AND payload_json LIKE '%second line%'",
        )?;
        assert_eq!(
            in_effect, 0,
            "the lines are not copied into the effect's own event"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_work_attempts_lines_are_kept_once_whether_or_not_its_work_was_observed() -> R {
    // docs/adr/ADR-028.md decision 2 (M2T16D-404, -456): an attempt that ends UNKNOWN_EFFECT never has its work
    // OBSERVED, yet its bridge lines are kept by its end; one whose work was OBSERVED keeps them once; a bridge read cut
    // at its limit says so.
    for observed_first in [false, true] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!(
            "{WORLD}
             UPDATE tasks SET state = 'RUNNING', revision = 3 WHERE task_id = 'T1';
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
               ('A1', 'T1', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');
             INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{}', 'A1', 'STARTED');",
            crate::reconcile::work_key("A1")
        ))?;
        let lines = vec!["{\"status\": \"COMPLETED\"}".to_owned()];
        if observed_first {
            assert!(
                store
                    .runner_effect(
                        "A1",
                        &crate::reconcile::work_key("A1"),
                        crate::reconcile::EffectState::Started,
                        crate::reconcile::EffectState::Observed,
                        json!({"success": true, "detail": "turn", "messages": lines, "messages_truncated": true}),
                    )
                    .await?
            );
        }
        assert!(
            store
                .runner_finished(
                    "A1",
                    Ending {
                        success: observed_first,
                        detail: "turn".to_owned(),
                        class: FailureClass::Transient { retry_after: None },
                        at: at("2026-11-07T00:00:05Z")?,
                        draw: 0,
                        observed: crate::persistence::Observed {
                            draft_boundary: None,
                            messages: lines.clone(),
                            messages_truncated: true,
                            ..Default::default()
                        },
                        unknown_effect: !observed_first,
                    },
                )
                .await?
        );
        let kept: Vec<String> = {
            let conn = Connection::open(&path)?;
            let mut q =
                conn.prepare("SELECT payload_json FROM events WHERE kind = 'attempt.outputs'")?;
            q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        assert_eq!(kept.len(), 1, "observed first: {observed_first}");
        let kept: Value = serde_json::from_str(&kept[0])?;
        assert_eq!(
            (kept["lines"].clone(), kept["truncated"].clone()),
            (json!(lines), json!(true))
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_repair_asked_again_for_the_same_action_is_decided_once() -> R {
    // docs/adr/ADR-028.md decision 12 (M2T16D-09): a barrier's close or a correction asks for its repair inside its own
    // transaction and may run again after a crash before or after it committed; the same action is counted once and
    // answered as the first time, at and past the limit too.
    use crate::persistence::{Repair, RepairRequest, RepairVerdict};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'VERIFYING', revision = 4 WHERE task_id = 'T1';"
    ))?;
    let request = |action: &str| RepairRequest {
        run_id: "R".to_owned(),
        task_id: "T1".to_owned(),
        repair: Repair::Local {
            fingerprint: "F".to_owned(),
        },
        limit: 1,
        detail: format!("rework for {action}"),
        action_id: Some(action.to_owned()),
        hold: false,
    };
    for _ in 0..2 {
        assert_eq!(
            store.request_repair(request("rework/C1/T1")).await?,
            RepairVerdict::Granted { count: 1 }
        );
    }
    assert_eq!(store.repair_count("R", &request("x").repair).await?, 1);
    for _ in 0..2 {
        assert_eq!(
            store.request_repair(request("rework/C2/T1")).await?,
            RepairVerdict::Refused { count: 1 }
        );
    }
    let decisions = count(
        &path,
        "SELECT count(*) FROM events WHERE kind = 'need_decision'",
    )?;
    assert_eq!(decisions, 1);
    // The first refusal blocked the task; asking again changes nothing more.
    let state: String = Connection::open(&path)?.query_row(
        "SELECT state FROM tasks WHERE task_id = 'T1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(state, "BLOCKED");
    Ok(())
}

#[tokio::test]
async fn a_runs_cost_is_known_only_with_a_known_price_and_a_billed_cost_for_every_attempt() -> R {
    // CR-009, ADR-020 decision 9: an unknown price is an unknown cost, with no attempt too (AC-042-06's Rc and Rd).
    use crate::protocol::CostStatus;
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let attempt = |id: &str, cost: &str| {
        format!(
            "INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, ended_at, cost_usd) \
             VALUES ('{id}', 'T1', 'FAILED', 1, 1, 1, '2026-11-07T00:00:00Z', {cost});"
        )
    };
    let cost = |store: &Store| store.reader().and_then(|r| r.run_cost("R"));
    // No usd row (no price table): unknown, without an attempt as with one.
    assert_eq!(cost(&store)?, (None, CostStatus::Unknown));
    Connection::open(&path)?.execute_batch(&attempt("A1", "NULL"))?;
    assert_eq!(cost(&store)?, (None, CostStatus::Unknown));
    // A cost limit with an unknown price (Rc): unknown.
    Connection::open(&path)?.execute_batch(
        "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, price_known) VALUES ('run', 'R', 'usd', 5, 0);",
    )?;
    assert_eq!(cost(&store)?, (None, CostStatus::Unknown));
    // A known price but an attempt without a billed cost: unknown; every attempt billed: their sum.
    Connection::open(&path)?
        .execute_batch("UPDATE budgets SET price_known = 1 WHERE kind = 'usd';")?;
    assert_eq!(cost(&store)?, (None, CostStatus::Unknown));
    Connection::open(&path)?.execute_batch(&format!(
        "UPDATE attempts SET cost_usd = 0.5 WHERE attempt_id = 'A1'; {}",
        attempt("A2", "0.25")
    ))?;
    assert_eq!(cost(&store)?, (Some(0.75), CostStatus::Known));
    // A known price and no attempt: known, 0.
    Connection::open(&path)?.execute_batch("DELETE FROM attempts;")?;
    assert_eq!(cost(&store)?, (Some(0.0), CostStatus::Known));
    Ok(())
}

#[tokio::test]
async fn a_failure_recorded_before_a_crash_is_retried_by_its_recorded_class() -> R {
    // ADR-020 decision 1 and 3: a host killed after its attempt's 429 was recorded (OBSERVED, then COMMITTED) leaves
    // it RUNNING; the reconcile, long after, ends it FAILED at the time its work ended (M2T19R-03): its task waits the
    // recorded Retry-After from then, counted, and only the 5 s it ran join the used duration (M2T19R-55).
    use crate::reconcile::{Disposition, Process};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let key = crate::reconcile::work_key("A1");
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'RUNNING', revision = 3, attempt_count = 2 WHERE task_id = 'T1';
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('A1', 'T1', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');
         INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{key}', 'A1', 'COMMITTED');
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('run', 'R', 'wall_seconds', 3600);
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', '{key}/effect.observed', 'R', 'effect.observed',
            '{{\"effect_key\": \"{key}\", \"detail\": {{\"success\": false, \"detail\": \"HTTP 429\", \"class\": \"transient\", \"retry_after_ms\": 120000, \"ended_at\": \"2026-11-07T00:00:05Z\"}}}}',
            '2026-11-07T00:00:05Z');"
    ))?;
    let at = at("2026-11-07T00:02:00Z")?;
    let rows = store.reconcile_scan("p1", at).await?;
    let [row] = rows.as_slice() else {
        return Err(format!("unfinished: {rows:?}").into());
    };
    assert_eq!(
        row.work_class,
        Some(FailureClass::Transient {
            retry_after: Some(Duration::from_secs(120))
        })
    );
    store
        .reconcile_apply(
            row.clone(),
            Disposition::Ended {
                to: crate::lifecycle::AttemptState::Failed,
                task_to: crate::protocol::TaskState::Ready,
                effects: Vec::new(),
            },
            Process::Gone {
                basis: "no_process".to_owned(),
            },
            "reconcile",
            at,
            0,
        )
        .await?;
    let (state, count, next): (String, i64, String) = Connection::open(&path)?.query_row(
        "SELECT state, attempt_count, next_retry_at FROM tasks WHERE task_id = 'T1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (state.as_str(), count, next.as_str()),
        ("READY", 3, "2026-11-07T00:02:05Z")
    );
    let (ended, used): (String, f64) = Connection::open(&path)?.query_row(
        "SELECT a.ended_at, b.used_value FROM attempts a, budgets b WHERE a.attempt_id = 'A1' AND b.kind = 'wall_seconds'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((ended.as_str(), used), ("2026-11-07T00:00:05Z", 5.0));
    Ok(())
}

/// The task's next_retry_at after a reconcile at `recovered` of attempt A1, failed at 08:00:00.9995 on a quota that
/// resets at 10:00:00, its OBSERVED recorded as the runner records it (the class as the runner gives it, its end kept to
/// the second, the absolute `retry_at`) and its work effect left `effect` (`OBSERVED` or `COMMITTED`).
async fn recovered_retry(effect: &str, recovered: &str) -> R<String> {
    use crate::reconcile::{Disposition, Process};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let key = crate::reconcile::work_key("A1");
    let ended = at("2027-01-15T08:00:00Z")? + Duration::from_micros(999_500);
    let reset = at("2027-01-15T10:00:00Z")?;
    let mut detail = json!({"success": false, "detail": "is_error", "ended_at": rfc3339_utc(ended),
                            "retry_at": rfc3339_utc(reset)});
    if let (Some(detail), serde_json::Value::Object(class)) = (
        detail.as_object_mut(),
        FailureClass::Transient { retry_after: None }
            .with_reset(Some(reset), ended)
            .to_json(),
    ) {
        detail.extend(class);
    }
    let payload = json!({"effect_key": key, "detail": detail}).to_string();
    let conn = Connection::open(&path)?;
    conn.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'RUNNING', revision = 3, attempt_count = 0 WHERE task_id = 'T1';
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('A1', 'T1', 'RUNNING', 1, 1, 1, '2027-01-15T07:59:00Z');
         INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{key}', 'A1', '{effect}');"
    ))?;
    conn.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
         ('p1', ?1, 'R', 'effect.observed', ?2, '2027-01-15T08:00:00Z')",
        rusqlite::params![format!("{key}/effect.observed"), payload],
    )?;
    let now = at(recovered)?;
    let rows = store.reconcile_scan("p1", now).await?;
    let [row] = rows.as_slice() else {
        return Err(format!("unfinished: {rows:?}").into());
    };
    store
        .reconcile_apply(
            row.clone(),
            Disposition::Ended {
                to: crate::lifecycle::AttemptState::Failed,
                task_to: crate::protocol::TaskState::Ready,
                effects: Vec::new(),
            },
            Process::Gone {
                basis: "no_process".to_owned(),
            },
            "reconcile",
            now,
            0,
        )
        .await?;
    Ok(Connection::open(&path)?.query_row(
        "SELECT next_retry_at FROM tasks WHERE task_id = 'T1'",
        [],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn a_providers_reset_recovered_after_a_crash_is_due_at_the_reset_not_before() -> R {
    // RA-03 (M2T07R-256 review): its work COMMITTED, the reconcile at 08:05 rebuilds the wait from the record: due at
    // 10:00:00, as it would have been without the crash, never at 09:59:59.
    assert_eq!(
        recovered_retry("COMMITTED", "2027-01-15T08:05:00Z").await?,
        "2027-01-15T10:00:00Z"
    );
    Ok(())
}

#[tokio::test]
async fn a_providers_reset_is_the_only_source_of_a_recovered_retry_whatever_the_crash_window() -> R
{
    // RA-102 (M2T07R-256 review round 2; design correction rule 3): the host killed after OBSERVED and before its work
    // was COMMITTED: the reconcile ends the attempt at its own time, but the retry is due at the recorded reset, not
    // that time plus the recorded wait (Codex's probe: 08:00:00.9995 failure, 10:00 reset, 11:00 recovery gave 13:00).
    // A reset already past at the recovery is due at once (the recovery's whole second), its wait over.
    assert_eq!(
        recovered_retry("OBSERVED", "2027-01-15T08:05:00Z").await?,
        "2027-01-15T10:00:00Z"
    );
    assert_eq!(
        recovered_retry("OBSERVED", "2027-01-15T11:00:00.400Z").await?,
        "2027-01-15T11:00:00Z"
    );
    assert_eq!(
        recovered_retry("COMMITTED", "2027-01-15T11:00:00Z").await?,
        "2027-01-15T10:00:00Z"
    );
    Ok(())
}

#[tokio::test]
async fn an_ending_records_what_the_agents_turn_showed() -> R {
    // docs/adr/ADR-022.md decision 12: the resolved model, the usage and the turn's events are written in the commit of
    // the attempt's end; the agent's own session id only when the turn completed (ADR-024 decision 4).
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let start = at("2026-11-07T00:00:00Z")?;
    let [attempt] = tick(&store, start)
        .await?
        .try_into()
        .map_err(|d| format!("{d:?}"))?;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no notice")?;
    assert!(store.runner_received(notice, start).await?);
    let session: Option<String> = Connection::open(&path)?.query_row(
        "SELECT session_id FROM attempts WHERE attempt_id = ?1",
        [&attempt],
        |r| r.get(0),
    )?;
    let session = session.ok_or("the attempt has no session")?;
    store
        .runner_finished(
            &attempt,
            Ending {
                success: false,
                detail: "PROTOCOL_FRAME_TOO_LARGE".to_owned(),
                class: FailureClass::Transient { retry_after: None },
                at: start + Duration::from_secs(3),
                draw: 0,
                observed: crate::persistence::Observed {
                    draft_boundary: None,
                    resolved_model: Some("m-test".to_owned()),
                    usage: Some(json!({"input_tokens": 3})),
                    native_session: Some("native-1".to_owned()),
                    public_end_gap: None,
                    prompt: Some(crate::persistence::PromptRecord {
        chain: Vec::new(),
                        layer: "project".to_owned(),
                        role: "developer".to_owned(),
                        path: ".hoh/prompts/developer.md".to_owned(),
                        content_sha256: format!("{:064}", 7),
                        sent_sha256: format!("{:064}", 8),
                    packed: None,
                    }),
                    events: vec![(
                        "frame-too-large".to_owned(),
                        crate::kinds::ProducedEventKind::AdapterDiagnostic,
                        json!({"attempt_id": attempt, "reason": "PROTOCOL_FRAME_TOO_LARGE", "length": 8}),
                    )],
                    raw_log_path: Some("/logs/a".to_owned()),
                    workspace: None,
                    messages: Vec::new(),
                    messages_truncated: false,
                    artifacts: Vec::new(),
                    artifacts_failed: Vec::new(),
                    final_text: None,
                },
                unknown_effect: false,
            },
        )
        .await?;
    let conn = Connection::open(&path)?;
    let (model, usage, failure, logs): (String, String, String, String) = conn.query_row(
        "SELECT resolved_model, usage_json, failure_reason, raw_log_path FROM attempts WHERE attempt_id = ?1",
        [&attempt],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(
        (
            model.as_str(),
            serde_json::from_str::<Value>(&usage)?,
            failure.as_str(),
            logs.as_str()
        ),
        (
            "m-test",
            json!({"input_tokens": 3}),
            "PROTOCOL_FRAME_TOO_LARGE",
            "/logs/a"
        )
    );
    // The agent's own session id is written by a turn that completed only: this one failed, so none is (ADR-024
    // decision 4, M2T17R-500: an id seen in a failed turn may name a session never persisted; resuming it would be
    // refused for good). only_a_completed_turn_names_the_native_session_to_resume has the completed turn's.
    let native: Option<String> = conn.query_row(
        "SELECT native_id FROM sessions WHERE session_id = ?1",
        [&session],
        |r| r.get(0),
    )?;
    assert_eq!(native, None);
    let (event_id, payload): (String, String) = conn.query_row(
        "SELECT event_id, payload_json FROM events WHERE kind = 'adapter.diagnostic'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(event_id, format!("{attempt}/frame-too-large"));
    let (revision, sent): (String, String) = conn.query_row(
        "SELECT prompt_revision, prompt_sha256 FROM attempts WHERE attempt_id = ?1",
        [&attempt],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(sent, format!("{:064}", 8));
    let (layer, path, content): (String, String, String) = conn.query_row(
        "SELECT layer, path, content_sha256 FROM prompt_revisions WHERE revision_id = ?1",
        [&revision],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (layer.as_str(), path.as_str(), content),
        ("project", ".hoh/prompts/developer.md", format!("{:064}", 7))
    );
    assert_eq!(serde_json::from_str::<Value>(&payload)?["length"], 8);
    Ok(())
}

#[tokio::test]
async fn an_attempts_running_time_is_added_to_its_runs_used_duration_when_it_ends() -> R {
    // ADR-020 decision 7: the used duration moves only when an attempt ends.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'wall_seconds', 3600, 10);"
    ))?;
    let start = at("2026-11-07T00:00:00Z")?;
    let [attempt] = tick(&store, start)
        .await?
        .try_into()
        .map_err(|d| format!("{d:?}"))?;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no notice")?;
    // Its start is taken by the runner's clock (M2T19R-53).
    assert!(store.runner_received(notice, start).await?);
    store
        .runner_finished(
            &attempt,
            Ending {
                success: false,
                detail: "HTTP 503".to_owned(),
                class: FailureClass::Transient { retry_after: None },
                at: start + Duration::from_millis(95_400),
                draw: 0,
                observed: Default::default(),
                unknown_effect: false,
            },
        )
        .await?;
    let used: f64 = Connection::open(&path)?.query_row(
        "SELECT used_value FROM budgets WHERE kind = 'wall_seconds'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(used, 10.0 + 95.0);
    Ok(())
}

#[tokio::test]
async fn a_run_whose_budget_is_used_up_dispatches_nothing_and_ends_incomplete() -> R {
    // REQ-042 behaviour 6 (ADR-020 decision 7): its iterations used up, or its deadline come, a run dispatches
    // nothing more and, nothing being in flight, is INCOMPLETE with the tasks left listed.
    for (stop, setup) in [
        (
            "max_iterations",
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 2, 2);",
        ),
        (
            "deadline_at",
            "UPDATE runs SET deadline_at = '2026-11-07T00:01:00Z' WHERE run_id = 'R';",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!("{WORLD}{setup}"))?;
        let now = at("2026-11-07T00:01:00Z")?;
        assert!(
            store
                .schedule_round("R", context(now))
                .await?
                .dispatched
                .is_none(),
            "{stop}: dispatched"
        );
        let paced = store.pace_run("R", context(now)).await?;
        assert_eq!(paced.incomplete, Some(stop));
        assert_eq!(run_state(&path)?, "INCOMPLETE", "{stop}");
        let remaining: String = Connection::open(&path)?.query_row(
            "SELECT json_extract(payload_json, '$.remaining') FROM events WHERE kind = 'run.incomplete'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(remaining, "[\"T1\"]", "{stop}");
        assert_eq!(count(&path, "SELECT count(*) FROM attempts")?, 0, "{stop}");
    }
    // A moment before the deadline, the task is dispatched.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}UPDATE runs SET deadline_at = '2026-11-07T00:01:00Z' WHERE run_id = 'R';"
    ))?;
    let before = at("2026-11-07T00:00:59Z")?;
    assert_eq!(tick(&store, before).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_task_waiting_for_its_retry_is_skipped_by_the_rounds_of_a_run_still_at_work() -> R {
    // REQ-042 behaviour 2: while another task of the run runs, the run is not parked, so its rounds themselves must
    // leave a task alone until its next_retry_at: not 1 ms before, then at it.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET attempt_count = 1, next_retry_at = '2026-11-07T00:01:00Z' WHERE task_id = 'T1';
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
           ('T2', 'R', 's1', 'RUNNING', 3, 'developer', 2, 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('T2/attempt-1', 'T2', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');"
    ))?;
    let early = at("2026-11-07T00:01:00Z")? - Duration::from_millis(1);
    assert!(
        tick(&store, early).await?.is_empty(),
        "dispatched 1 ms early"
    );
    assert_eq!(run_state(&path)?, "RUNNING");
    assert_eq!(
        tick(&store, at("2026-11-07T00:01:00Z")?).await?,
        ["T1/attempt-1"]
    );
    Ok(())
}

#[tokio::test]
async fn a_running_attempts_time_counts_against_the_duration_before_it_ends() -> R {
    // M2T19R-02: with 60 s allowed and an attempt running for 120 s, nothing more is dispatched although nothing has
    // ended yet; the used duration is settled only when it ends.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
           ('T2', 'R', 's1', 'RUNNING', 3, 'developer', 2, 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('T2/attempt-1', 'T2', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('run', 'R', 'wall_seconds', 60);"
    ))?;
    assert_eq!(
        tick(&store, at("2026-11-07T00:00:30Z")?).await?.len(),
        1,
        "within the duration"
    );
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
           ('T2', 'R', 's1', 'RUNNING', 3, 'developer', 2, 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('T2/attempt-1', 'T2', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('run', 'R', 'wall_seconds', 60);"
    ))?;
    assert!(
        tick(&store, at("2026-11-07T00:02:00Z")?).await?.is_empty(),
        "dispatched past the duration"
    );
    assert_eq!(
        run_state(&path)?,
        "RUNNING",
        "INCOMPLETE only once nothing runs"
    );
    let used: f64 = Connection::open(&path)?.query_row(
        "SELECT used_value FROM budgets WHERE kind = 'wall_seconds'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(used, 0.0);
    Ok(())
}

#[tokio::test]
async fn a_parked_run_whose_last_waiting_task_is_blocked_is_blocked() -> R {
    // M2T19R-05: WAITING_EXTERNAL for T1's retry; T1's fourth local repair is refused, so it is BLOCKED for a decision
    // and nothing waits any more: the run is BLOCKED (NEED_DECISION), not left waiting for ever.
    use crate::persistence::{Repair, RepairRequest};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET attempt_count = 1, next_retry_at = '2026-11-07T00:01:00Z' WHERE task_id = 'T1';"
    ))?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
        .await?;
    assert_eq!(run_state(&path)?, "WAITING_EXTERNAL");
    let request = || RepairRequest {
        run_id: "R".to_owned(),
        task_id: "T1".to_owned(),
        repair: Repair::Local {
            fingerprint: "F".to_owned(),
        },
        limit: 0,
        detail: "refused".to_owned(),
        action_id: None,
        hold: false,
    };
    store.request_repair(request()).await?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:20Z")?))
        .await?;
    let (state, reason): (String, String) = Connection::open(&path)?.query_row(
        "SELECT state, blocked_reason FROM runs WHERE run_id = 'R'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        (state.as_str(), reason.as_str()),
        ("BLOCKED", "NEED_DECISION")
    );
    Ok(())
}

#[tokio::test]
async fn a_wait_past_the_deadline_ends_incomplete_at_the_deadline() -> R {
    // REQ-042 failure mode 4, ADR-020 decision 8 (M2T19R-52): a Retry-After past deadline_at is not waited out: the
    // run waits until the deadline, then is INCOMPLETE with its tasks listed, nothing dispatched.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET attempt_count = 1, next_retry_at = '2026-11-07T00:10:00Z' WHERE task_id = 'T1';
         UPDATE runs SET state = 'WAITING_EXTERNAL', resume_state = 'RUNNING', deadline_at = '2026-11-07T00:05:00Z'
           WHERE run_id = 'R';"
    ))?;
    assert!(tick(&store, at("2026-11-07T00:04:59Z")?).await?.is_empty());
    assert_eq!(run_state(&path)?, "WAITING_EXTERNAL");
    assert!(tick(&store, at("2026-11-07T00:05:00Z")?).await?.is_empty());
    assert_eq!(run_state(&path)?, "INCOMPLETE");
    let (stop, remaining): (String, String) = Connection::open(&path)?.query_row(
        "SELECT json_extract(payload_json, '$.stop'), json_extract(payload_json, '$.remaining') FROM events \
         WHERE kind = 'run.incomplete'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        (stop.as_str(), remaining.as_str()),
        ("deadline_at", "[\"T1\"]")
    );
    assert_eq!(count(&path, "SELECT count(*) FROM attempts")?, 0);
    Ok(())
}

#[tokio::test]
async fn a_blocked_run_is_named_by_its_first_reason_and_waits_behind_a_blocked_dependency() -> R {
    // The run's blocked_reason follows BlockedReason's precedence (M2T19R-54), and a PENDING task behind a BLOCKED
    // dependency cannot move the run on (M2T19R-63).
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'BLOCKED', blocked_reason = 'NEED_DECISION' WHERE task_id = 'T1';
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate, blocked_reason) VALUES
           ('T2', 'R', 's1', 'BLOCKED', 1, 'developer', 2, 1, 'BLOCKED_AUTH'),
           ('T3', 'R', 's1', 'PENDING', 1, 'developer', 3, 1, NULL);
         INSERT INTO task_dependencies(task_id, depends_on) VALUES ('T3', 'T1');
         -- T2's turn failed for authentication: its binding is BLOCKED with it (docs/adr/ADR-030.md decision 6).
         UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH',
           missing_json = '[\"claude:BLOCKED_AUTH\"]' WHERE run_id = 'R' AND role = 'developer';"
    ))?;
    crate::persistence::tests::seed_task_question(&path, "T1")?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
        .await?;
    let (state, reason, set): (String, String, String) = Connection::open(&path)?.query_row(
        "SELECT state, blocked_reason, blocked_reasons_json FROM runs WHERE run_id = 'R'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (state.as_str(), reason.as_str(), set.as_str()),
        (
            "BLOCKED",
            "BLOCKED_AUTH",
            "[\"BLOCKED_AUTH\",\"NEED_DECISION\"]"
        )
    );
    Ok(())
}

#[tokio::test]
async fn an_ended_attempts_time_is_counted_once() -> R {
    // M2T19R-152: an ended attempt's time is in `used`, never reserved again: 50 of 60 s used by an attempt that
    // started 100 s ago and ended, and another task is still dispatched.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
           ('T2', 'R', 's1', 'IMPLEMENTED', 3, 'developer', 2, 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at, ended_at) VALUES
           ('T2/attempt-1', 'T2', 'SETTLED', 1, 1, 1, '2026-11-07T00:00:00Z', '2026-11-07T00:00:50Z');
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'wall_seconds', 60, 50);"
    ))?;
    assert_eq!(tick(&store, at("2026-11-07T00:01:40Z")?).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_parked_run_left_with_nothing_to_wait_for_or_blocked_works_again() -> R {
    // M2T19R-153: the other half of M2T19R-05: its last waiting task cancelled, nothing blocked, the parked run goes
    // back to its state (its resume naming no due task).
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET attempt_count = 1, next_retry_at = '2026-11-07T00:01:00Z' WHERE task_id = 'T1';"
    ))?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
        .await?;
    assert_eq!(run_state(&path)?, "WAITING_EXTERNAL");
    Connection::open(&path)?.execute_batch(
        "UPDATE tasks SET state = 'CANCELLED', next_retry_at = NULL, revision = revision + 1 WHERE task_id = 'T1';",
    )?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:20Z")?))
        .await?;
    assert_eq!(run_state(&path)?, "RUNNING");
    let due: String = Connection::open(&path)?.query_row(
        "SELECT json_extract(payload_json, '$.due') FROM events WHERE kind = 'run.resumed'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(due, "[]");
    Ok(())
}

#[tokio::test]
async fn a_recorded_end_counts_only_once_its_work_was_committed() -> R {
    // M2T19R-155: OBSERVED but not COMMITTED (its group not yet seen empty) is no end of the work: the reconcile
    // takes its own time for the end, the duration and the retry.
    use crate::reconcile::{Disposition, Process};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let key = crate::reconcile::work_key("A1");
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'RUNNING', revision = 3 WHERE task_id = 'T1';
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('A1', 'T1', 'RUNNING', 1, 1, 1, '2026-11-07T00:00:00Z');
         INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{key}', 'A1', 'OBSERVED');
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', '{key}/effect.observed', 'R', 'effect.observed',
            '{{\"effect_key\": \"{key}\", \"detail\": {{\"success\": false, \"detail\": \"HTTP 429\", \"class\": \"transient\", \"retry_after_ms\": 120000, \"ended_at\": \"2026-11-07T00:00:05Z\"}}}}',
            '2026-11-07T00:00:05Z');"
    ))?;
    let at = at("2026-11-07T00:02:00Z")?;
    let rows = store.reconcile_scan("p1", at).await?;
    let [row] = rows.as_slice() else {
        return Err(format!("unfinished: {rows:?}").into());
    };
    store
        .reconcile_apply(
            row.clone(),
            Disposition::Ended {
                to: crate::lifecycle::AttemptState::Failed,
                task_to: crate::protocol::TaskState::Ready,
                effects: Vec::new(),
            },
            Process::Gone {
                basis: "no_process".to_owned(),
            },
            "reconcile",
            at,
            0,
        )
        .await?;
    let (ended, next): (String, String) = Connection::open(&path)?.query_row(
        "SELECT a.ended_at, t.next_retry_at FROM attempts a, tasks t WHERE a.attempt_id = 'A1' AND t.task_id = 'T1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        (ended.as_str(), next.as_str()),
        ("2026-11-07T00:02:00Z", "2026-11-07T00:04:00Z")
    );
    Ok(())
}

/// The reconcile at `at` of A1 (T1, a writer task, RUNNING since 01:00:00 by an earlier host life's clock; its writer
/// lease last renewed at 01:01:00, which is no evidence of running, M2T19R-502) as Ended(FAILED), with `records` seeded and T2 (a writer task) READY behind that lease: A1's
/// ended_at, the run's used duration, T1's next_retry_at, the reconcile event's `clock_behind_ms` and how many attempts
/// a tick at `at` dispatches.
async fn reconcile_a1_at(at: SystemTime, records: &str) -> R<(String, f64, String, Value, usize)> {
    use crate::reconcile::{Disposition, Process};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET state = 'RUNNING', revision = 3, writer = 1 WHERE task_id = 'T1';
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
           ('T2', 'R', 's1', 'READY', 1, 'developer', 1, 2, 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('A1', 'T1', 'RUNNING', 1, 1, 1, '2026-11-07T01:00:00Z');
         INSERT INTO leases(project_id, kind, attempt_id, epoch, expires_at) VALUES
           ('p1', 'writer', 'A1', 1, '2026-11-07T01:03:00Z');
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('run', 'R', 'wall_seconds', 600);
         {records}"
    ))?;
    let rows = store.reconcile_scan("p1", at).await?;
    let [row] = rows.as_slice() else {
        return Err(format!("unfinished: {rows:?}").into());
    };
    // A1 holds the writer lease: its end from RUNNING carries the workspace's record, as the host gives it when the
    // store asks (REQ-019 behaviour 6, docs/adr/ADR-024.md decision 9 after round 1).
    let row = crate::persistence::UnfinishedRow {
        draft_boundary: None,
        workspace: Some(json!({"workspace_sha256": "test"})),
        ..row.clone()
    };
    store
        .reconcile_apply(
            row,
            Disposition::Ended {
                to: crate::lifecycle::AttemptState::Failed,
                task_to: crate::protocol::TaskState::Ready,
                effects: Vec::new(),
            },
            Process::Gone {
                basis: "no_process".to_owned(),
            },
            "reconcile",
            at,
            0,
        )
        .await?;
    let dispatched = tick(&store, at).await?.len();
    let conn = Connection::open(&path)?;
    let (ended, used, next): (String, f64, String) = conn.query_row(
        "SELECT a.ended_at, b.used_value, t.next_retry_at FROM attempts a, budgets b, tasks t \
         WHERE a.attempt_id = 'A1' AND b.kind = 'wall_seconds' AND t.task_id = 'T1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let behind: Option<i64> = conn.query_row(
        "SELECT json_extract(payload_json, '$.clock_behind_ms') FROM events WHERE kind = 'reconcile.attempt'",
        [],
        |r| r.get(0),
    )?;
    Ok((ended, used, next, json!(behind), dispatched))
}

#[tokio::test]
async fn a_reconcile_after_the_wall_clock_was_set_back_charges_what_the_attempts_own_life_recorded()
-> R {
    // M2T19R-200 by ADR-020 decision 4 (v3): stored times are UTC, so a later host life's time can be behind an
    // earlier life's when the wall clock was set back across the restart. Nothing is moved for it: with its work only
    // OBSERVED, A1 ends at the reconcile's own time (00:02:00), its lease is released then (T2 runs at once, M2T19R-300)
    // and its retry counts from then (+ Retry-After 120 s); with its work COMMITTED its recorded end is the earlier
    // life's time (the residual, below). Only the charge keeps what A1's own life recorded it ran: 5 s by its work's
    // OBSERVED end, never a lease time (M2T19R-301). How far behind A1's start the reconcile was is recorded.
    let key = crate::reconcile::work_key("A1");
    let observed = format!(
        "INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{key}', 'A1', 'OBSERVED');
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', '{key}/effect.observed', 'R', 'effect.observed',
            '{{\"effect_key\": \"{key}\", \"detail\": {{\"success\": false, \"detail\": \"HTTP 429\", \"class\": \"transient\", \"retry_after_ms\": 120000, \"ended_at\": \"2026-11-07T01:00:05Z\"}}}}',
            '2026-11-07T01:00:05Z');"
    );
    let back = at("2026-11-07T00:02:00Z")?;
    assert_eq!(
        reconcile_a1_at(back, &observed).await?,
        (
            "2026-11-07T00:02:00Z".to_owned(),
            5.0,
            "2026-11-07T00:04:00Z".to_owned(),
            json!(3_480_000),
            1
        ),
        "its work's recorded end"
    );
    // With no record of its end nothing of its run is known to this life: no charge (the accepted residual), the
    // reversal recorded; its retry (no Retry-After, the draw 0) is due at once and runs.
    assert_eq!(
        reconcile_a1_at(back, "").await?,
        (
            "2026-11-07T00:02:00Z".to_owned(),
            0.0,
            "2026-11-07T00:02:00Z".to_owned(),
            json!(3_480_000),
            1
        ),
        "no record"
    );
    // Its work COMMITTED (its group seen empty): the recorded end is its end (decision 1), so its lease is released
    // and its retry counted at the earlier life's 01:00:05, ahead of this life's time: T2 waits for it, the residual
    // of decision 4 (shifted by the correction). The reversal is still recorded by this reconcile's own time
    // (M2T19R-452, -500).
    let committed = observed.replace(
        "VALUES ('A1/work', 'A1', 'OBSERVED')",
        "VALUES ('A1/work', 'A1', 'COMMITTED')",
    );
    assert_ne!(committed, observed);
    assert_eq!(
        reconcile_a1_at(back, &committed).await?,
        (
            "2026-11-07T01:00:05Z".to_owned(),
            5.0,
            "2026-11-07T01:02:05Z".to_owned(),
            json!(3_480_000),
            0
        ),
        "its work committed"
    );
    // A reconcile not behind the start charges its own time as before and records nothing.
    let (ended, used, next, behind, _) =
        reconcile_a1_at(at("2026-11-07T01:00:30Z")?, &observed).await?;
    assert_eq!(
        (ended.as_str(), used, next.as_str(), behind),
        (
            "2026-11-07T01:00:30Z",
            30.0,
            "2026-11-07T01:02:30Z",
            Value::Null
        )
    );
    Ok(())
}

#[tokio::test]
async fn an_unfinished_attempt_reserves_no_less_than_its_own_life_recorded_it_ran() -> R {
    // M2T19R-450: A1 (T1, RUNNING since 01:00:00 by an earlier life's clock, its work OBSERVED at 01:00:50 but its group
    // not seen empty) is left unfinished by a reconcile at 00:02:00 (the wall clock set back): it has run 50 s by its
    // own life's record, so with 10 s allowed T2 is not dispatched, with 55 s it is (its lease's last renewal, 60 s
    // after its start, is no evidence of running, M2T19R-502). The reconcile records how far behind A1's start it was
    // for this disposition too.
    use crate::reconcile::{Disposition, Process};
    let key = crate::reconcile::work_key("A1");
    for (limit, dispatched) in [(10, 0), (55, 1)] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!(
            "{WORLD}
             UPDATE tasks SET state = 'RUNNING', revision = 3 WHERE task_id = 'T1';
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
               ('T2', 'R', 's1', 'READY', 1, 'developer', 2, 1);
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
               ('A1', 'T1', 'RUNNING', 1, 1, 1, '2026-11-07T01:00:00Z');
             INSERT INTO leases(project_id, kind, attempt_id, epoch, expires_at) VALUES
               ('p1', 'reader-1', 'A1', 1, '2026-11-07T01:03:00Z');
             INSERT INTO effects(effect_key, attempt_id, state) VALUES ('{key}', 'A1', 'OBSERVED');
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
               ('p1', '{key}/effect.observed', 'R', 'effect.observed',
                '{{\"effect_key\": \"{key}\", \"detail\": {{\"success\": false, \"detail\": \"HTTP 503\", \"class\": \"transient\", \"ended_at\": \"2026-11-07T01:00:50Z\"}}}}',
                '2026-11-07T01:00:50Z');
             INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('run', 'R', 'wall_seconds', {limit});"
        ))?;
        let back = at("2026-11-07T00:02:00Z")?;
        let rows = store.reconcile_scan("p1", back).await?;
        let [row] = rows.as_slice() else {
            return Err(format!("unfinished: {rows:?}").into());
        };
        store
            .reconcile_apply(
                row.clone(),
                Disposition::Unreaped,
                Process::Uncertain {
                    basis: "leader_gone_group_not_empty".to_owned(),
                },
                "reconcile",
                back,
                0,
            )
            .await?;
        assert_eq!(
            tick(&store, back).await?.len(),
            dispatched,
            "{limit} s allowed"
        );
        let (state, behind): (String, Option<i64>) = Connection::open(&path)?.query_row(
            "SELECT a.state, json_extract(e.payload_json, '$.clock_behind_ms') FROM attempts a, events e \
             WHERE a.attempt_id = 'A1' AND e.kind = 'reconcile.attempt'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((state.as_str(), behind), ("RUNNING", Some(3_480_000)));
    }
    Ok(())
}

#[tokio::test]
async fn a_round_judges_the_deadline_by_the_wall_clock() -> R {
    // M2T19R-251: the rounds' budget rule reads the wall clock for deadline_at, the timers' clock for the rest: with
    // the timers before the deadline and the wall clock past it nothing is dispatched; with both before it T1 is.
    for (wall, dispatched) in [
        ("2026-11-07T00:05:00Z", false),
        ("2026-11-07T00:00:30Z", true),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!(
            "{WORLD}
             UPDATE runs SET deadline_at = '2026-11-07T00:01:00Z' WHERE run_id = 'R';"
        ))?;
        let context = Context {
            wall: Some(at(wall)?),
            ..context(at("2026-11-07T00:00:30Z")?)
        };
        let round = store.schedule_round("R", context).await?;
        assert_eq!(
            round.dispatched.is_some(),
            dispatched,
            "wall clock at {wall}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_unknown_effect_ends_the_attempt_and_runs_nothing_again() -> R {
    // M2T07R-200 (ADR-019 decision 5, docs/adr/ADR-022.md decision 12): a turn that ended after starting an effect it
    // never reported ends its attempt UNKNOWN_EFFECT: the task stays as it was, no retry is scheduled, its lease goes,
    // and a diagnostic names the effects left STARTED; what the turn showed is recorded all the same.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let start = at("2026-11-07T00:00:00Z")?;
    let [attempt] = tick(&store, start)
        .await?
        .try_into()
        .map_err(|d| format!("{d:?}"))?;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no notice")?;
    assert!(store.runner_received(notice, start).await?);
    assert!(
        store
            .runner_running(
                &attempt,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    let task_before: (String, i64) = Connection::open(&path)?.query_row(
        "SELECT t.state, t.revision FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE a.attempt_id = ?1",
        [&attempt],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let started: Vec<String> = {
        let conn = Connection::open(&path)?;
        let mut s = conn.prepare(
            "SELECT effect_key FROM effects WHERE attempt_id = ?1 AND state = 'STARTED' ORDER BY effect_key",
        )?;
        s.query_map([&attempt], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    };
    assert!(!started.is_empty(), "the work effect is STARTED");
    store
        .runner_finished(
            &attempt,
            Ending {
                success: false,
                detail: "PROTOCOL_INCOMPLETE".to_owned(),
                class: FailureClass::Transient { retry_after: None },
                at: start + Duration::from_secs(3),
                draw: 0,
                observed: crate::persistence::Observed {
                    draft_boundary: None,
                    resolved_model: Some("m-test".to_owned()),
                    ..Default::default()
                },
                unknown_effect: true,
            },
        )
        .await?;
    let conn = Connection::open(&path)?;
    let (state, model, failure): (String, String, String) = conn.query_row(
        "SELECT state, resolved_model, failure_reason FROM attempts WHERE attempt_id = ?1",
        [&attempt],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (state.as_str(), model.as_str(), failure.as_str()),
        ("UNKNOWN_EFFECT", "m-test", "PROTOCOL_INCOMPLETE")
    );
    let task_after: (String, i64) = conn.query_row(
        "SELECT t.state, t.revision FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE a.attempt_id = ?1",
        [&attempt],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(task_after, task_before, "the task stays as it was");
    let retries: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind IN ('task.retry_scheduled', 'task.blocked')",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(retries, 0, "nothing is run again");
    let diagnostic: String = conn.query_row(
        "SELECT payload_json FROM events WHERE kind = 'runner.diagnostic' AND json_extract(payload_json, '$.attempt_id') = ?1",
        [&attempt],
        |r| r.get(0),
    )?;
    let diagnostic: Value = serde_json::from_str(&diagnostic)?;
    assert_eq!(diagnostic["code"], "UNKNOWN_EFFECT", "{diagnostic}");
    assert_eq!(diagnostic["effect_keys"], json!(started), "{diagnostic}");
    Ok(())
}

#[test]
fn two_prompt_files_of_the_same_content_are_two_sources() {
    // M2T07R-205 (ADR-022 decision 11): the prompt revision names its file too.
    let record = |path: &str| crate::persistence::PromptRecord {
        chain: Vec::new(),
        layer: "project".to_owned(),
        role: "developer".to_owned(),
        path: path.to_owned(),
        content_sha256: "c".repeat(64),
        sent_sha256: "s".repeat(64),
        packed: None,
    };
    assert_ne!(
        record(".hoh/prompts/a.md").revision_id(),
        record(".hoh/prompts/b.md").revision_id()
    );
    assert_eq!(
        record(".hoh/prompts/a.md").revision_id(),
        record(".hoh/prompts/a.md").revision_id()
    );
}

#[tokio::test]
async fn a_refusal_the_same_input_would_meet_again_blocks_its_task_for_a_decision_at_once() -> R {
    // docs/adr/ADR-026.md decision 9: CONTEXT_BUDGET_TOO_SMALL refuses the start; no retry, NEED_DECISION with a
    // need_decision event (which wakes the Commander), the attempt's failure reason kept.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let clock = at("2026-11-07T00:00:00Z")?;
    let dispatched = tick(&store, clock).await?;
    let [attempt] = dispatched.as_slice() else {
        return Err(format!("dispatched {dispatched:?}").into());
    };
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| &d.attempt_id == attempt)
        .ok_or("no dispatch notice")?;
    assert!(store.runner_received(notice, clock).await?);
    assert!(
        store
            .runner_finished(
                attempt,
                Ending {
                    success: false,
                    detail: "CONTEXT_BUDGET_TOO_SMALL".to_owned(),
                    class: FailureClass::Decision,
                    at: clock,
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    let conn = Connection::open(&path)?;
    let (state, reason, next, count): (String, Option<String>, Option<String>, i64) = conn.query_row(
        "SELECT state, blocked_reason, next_retry_at, attempt_count FROM tasks WHERE task_id = 'T1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(
        (state.as_str(), reason.as_deref(), next, count),
        ("BLOCKED", Some("NEED_DECISION"), None, 1)
    );
    let failure: String = conn.query_row(
        "SELECT failure_reason FROM attempts WHERE attempt_id = ?1",
        [attempt],
        |r| r.get(0),
    )?;
    assert_eq!(failure, "CONTEXT_BUDGET_TOO_SMALL");
    let need: Value = conn
        .query_row(
            "SELECT payload_json FROM events WHERE kind = 'need_decision'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|p| serde_json::from_str(&p))??;
    assert_eq!(need["reason"], "refused_deterministically");
    assert_eq!(need["task_id"], "T1");
    let retries: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind = 'task.retry_scheduled'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(retries, 0);
    // Nothing dispatched again.
    assert!(
        tick(&store, clock + Duration::from_secs(3_600))
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_turns_prompt_is_recorded_in_the_commit_that_marks_it_running() -> R {
    // docs/adr/ADR-026.md decision 7 (M2T09D-02): the record is written before the start gate opens, so an attempt a
    // reconcile settles after a crash between its effect's commit and its end still has it.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let clock = at("2026-11-07T00:00:00Z")?;
    let dispatched = tick(&store, clock).await?;
    let [attempt] = dispatched.as_slice() else {
        return Err(format!("dispatched {dispatched:?}").into());
    };
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| &d.attempt_id == attempt)
        .ok_or("no dispatch notice")?;
    assert!(store.runner_received(notice, clock).await?);
    let object = "ab".repeat(32);
    let prompt = crate::persistence::PromptRecord {
        chain: Vec::new(),
        layer: "builtin".to_owned(),
        role: "developer".to_owned(),
        path: "resources/prompts/developer.md".to_owned(),
        content_sha256: "c".repeat(64),
        sent_sha256: "d".repeat(64),
        packed: Some(crate::persistence::Packing {
            resource_bundle_version: "0.0.0+fixture".to_owned(),
            event: json!({"prompt_sha256": "d".repeat(64), "manifest": object}),
            artifacts: vec![crate::persistence::ArtifactRow {
                text_kind: None,
                sha256: object.clone().into(),
                path: format!(".hoh/objects/sha256/ab/{object}"),
                bytes: 12,
                mime: "application/json".to_owned(),
                kind: "manifest".to_owned(),
                name: "manifest".to_owned(),
            }],
        }),
    };
    assert!(
        store
            .runner_running_with(
                attempt,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                json!({"kind": "proc"}),
                Some(prompt),
            )
            .await?
    );
    let conn = Connection::open(&path)?;
    let (state, sent, bundle, revision): (String, String, String, String) = conn.query_row(
        "SELECT state, prompt_sha256, resource_bundle_version, prompt_revision FROM attempts WHERE attempt_id = ?1",
        [attempt],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(
        (state.as_str(), sent, bundle.as_str()),
        ("RUNNING", "d".repeat(64), "0.0.0+fixture")
    );
    let layer: String = conn.query_row(
        "SELECT layer FROM prompt_revisions WHERE revision_id = ?1",
        [&revision],
        |r| r.get(0),
    )?;
    assert_eq!(layer, "builtin");
    let packed: String = conn.query_row(
        "SELECT payload_json FROM events WHERE kind = 'context.packed' AND json_extract(payload_json, '$.attempt_id') = ?1",
        [attempt],
        |r| r.get(0),
    )?;
    let packed: Value = serde_json::from_str(&packed)?;
    assert_eq!(packed["manifest"], json!(object));
    let artifact: (String, i64) = conn.query_row(
        "SELECT path, bytes FROM artifacts WHERE sha256 = ?1",
        [&object],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(artifact, (format!(".hoh/objects/sha256/ab/{object}"), 12));
    Ok(())
}

#[tokio::test]
async fn a_turns_raw_logs_are_registered_with_their_producer_in_its_works_observed() -> R {
    // docs/adr/ADR-026.md decision 10 (M2T09D-100, -101): the OBSERVED transaction registers the objects and writes
    // attempt.artifacts naming the attempt, so a crash before its end's commit keeps them; the detail kept in the
    // effect's own event does not carry them.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let clock = at("2026-11-07T00:00:00Z")?;
    let dispatched = tick(&store, clock).await?;
    let [attempt] = dispatched.as_slice() else {
        return Err(format!("dispatched {dispatched:?}").into());
    };
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| &d.attempt_id == attempt)
        .ok_or("no dispatch notice")?;
    assert!(store.runner_received(notice, clock).await?);
    assert!(
        store
            .runner_running(
                attempt,
                crate::persistence::AttemptFacts::default(),
                json!({"kind": "proc"})
            )
            .await?
    );
    let log = "e".repeat(64);
    let row = crate::persistence::ArtifactRow {
        text_kind: None,
        sha256: log.clone().into(),
        path: crate::objects::relative_path(&log),
        bytes: 300,
        mime: "text/plain".to_owned(),
        kind: "raw_log".to_owned(),
        name: "stderr.log".to_owned(),
    };
    let key = crate::reconcile::work_key(attempt);
    assert!(
        store
            .runner_effect(
                attempt,
                &key,
                crate::reconcile::EffectState::Started,
                crate::reconcile::EffectState::Observed,
                json!({"success": true, "detail": "SETTLED", "artifacts": [row.json()]}),
            )
            .await?
    );
    // No end committed: a crash here keeps them.
    let conn = Connection::open(&path)?;
    let bytes: i64 = conn.query_row(
        "SELECT bytes FROM artifacts WHERE sha256 = ?1",
        [&log],
        |r| r.get(0),
    )?;
    assert_eq!(bytes, 300);
    let produced: String = conn.query_row(
        "SELECT payload_json FROM events WHERE kind = 'attempt.artifacts'",
        [],
        |r| r.get(0),
    )?;
    let produced: Value = serde_json::from_str(&produced)?;
    assert_eq!(produced["attempt_id"], json!(attempt));
    assert_eq!(produced["role"], "developer");
    assert_eq!(produced["items"][0]["name"], "stderr.log");
    let observed: String = conn.query_row(
        "SELECT payload_json FROM events WHERE kind = 'effect.observed'",
        [],
        |r| r.get(0),
    )?;
    assert!(!observed.contains("artifacts"), "{observed}");
    Ok(())
}

#[tokio::test]
async fn a_raw_log_that_could_not_be_kept_is_recorded_as_a_failure_with_its_producer() -> R {
    // M2T09R-01: the OBSERVED records what could not be kept, so a missing reference is never silent.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let clock = at("2026-11-07T00:00:00Z")?;
    let dispatched = tick(&store, clock).await?;
    let [attempt] = dispatched.as_slice() else {
        return Err(format!("dispatched {dispatched:?}").into());
    };
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| &d.attempt_id == attempt)
        .ok_or("no dispatch notice")?;
    assert!(store.runner_received(notice, clock).await?);
    assert!(
        store
            .runner_running(
                attempt,
                crate::persistence::AttemptFacts::default(),
                json!({})
            )
            .await?
    );
    let key = crate::reconcile::work_key(attempt);
    assert!(
        store
            .runner_effect(
                attempt,
                &key,
                crate::reconcile::EffectState::Started,
                crate::reconcile::EffectState::Observed,
                json!({"success": true, "artifacts_failed": [{"name": "stderr.log", "error": "Permission denied"}]}),
            )
            .await?
    );
    let produced: String = Connection::open(&path)?.query_row(
        "SELECT payload_json FROM events WHERE kind = 'attempt.artifacts'",
        [],
        |r| r.get(0),
    )?;
    let produced: Value = serde_json::from_str(&produced)?;
    assert_eq!(produced["failed"][0]["name"], "stderr.log");
    assert_eq!(produced["items"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_paces_stop_into_incomplete_or_blocked_ends_its_commit_with_a_run_result() -> R {
    // docs/adr/ADR-031.md decision 3, the pace's paths: its budget stop to INCOMPLETE (run.incomplete) and its blocker
    // claims to BLOCKED each end their transaction with the run's run.result.
    let max = |path: &Path| count(path, "SELECT coalesce(max(seq), 0) FROM events");
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE runs SET deadline_at = '2026-11-07T00:05:00Z' WHERE run_id = 'R';"
    ))?;
    let before = max(&path)?;
    store
        .pace_run("R", context(at("2026-11-07T00:05:00Z")?))
        .await?;
    let incomplete =
        crate::persistence::results::assert_ends_with_result(&path, before, "R", "INCOMPLETE")?;
    assert_eq!(
        (&incomplete["exit_code"], &incomplete["blocked_reason"]),
        (&json!(4), &Value::Null)
    );
    // Parked for T1's retry, then T1 blocked for a decision: the pace blocks the run by its claims.
    use crate::persistence::{Repair, RepairRequest};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE tasks SET attempt_count = 1, next_retry_at = '2026-11-07T00:01:00Z' WHERE task_id = 'T1';"
    ))?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
        .await?;
    store
        .request_repair(RepairRequest {
            run_id: "R".to_owned(),
            task_id: "T1".to_owned(),
            repair: Repair::Local {
                fingerprint: "F".to_owned(),
            },
            limit: 0,
            detail: "refused".to_owned(),
            action_id: None,
            hold: false,
        })
        .await?;
    let before = max(&path)?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:20Z")?))
        .await?;
    let blocked =
        crate::persistence::results::assert_ends_with_result(&path, before, "R", "BLOCKED")?;
    assert_eq!(
        (&blocked["exit_code"], &blocked["blocked_reason"]),
        (&json!(3), &json!("NEED_DECISION"))
    );
    Ok(())
}

#[tokio::test]
async fn a_task_refused_again_and_again_asks_its_question_and_its_answer_dispatches_it_once_more()
-> R {
    // docs/adr/ADR-031.md correction A's guard (4) for W1 and W2 (`fail_task`): a work task's start refused as the
    // same input would be again (Decision class) asks refused_deterministically at once; nine transient failures use
    // its retries up and ask retries_exhausted. Each question routes to continue or cancel; the pace's tick blocks the
    // run on it (its claim), and the answer continue releases it in its own commit: T1 READY with its attempt count
    // kept, the run working, and the next tick dispatches T1 once more.
    for (class, n) in [
        (FailureClass::Decision, 1),
        (FailureClass::Transient { retry_after: None }, 9),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(WORLD)?;
        let mut clock = at("2026-11-07T00:00:00Z")?;
        for _ in 0..n {
            let mut dispatched = tick(&store, clock).await?;
            for _ in 0..20 {
                if !dispatched.is_empty() {
                    break;
                }
                clock += std::time::Duration::from_secs(600);
                dispatched = tick(&store, clock).await?;
            }
            let attempt = dispatched.pop().ok_or("T1 dispatched")?;
            let notice = store
                .runner_waiting("p1")
                .await?
                .dispatches
                .into_iter()
                .find(|d| d.attempt_id == attempt)
                .ok_or("no dispatch notice")?;
            assert!(store.runner_received(notice, clock).await?);
            assert!(
                store
                    .runner_finished(
                        &attempt,
                        Ending {
                            success: false,
                            detail: "refused".to_owned(),
                            class,
                            at: clock,
                            draw: 0,
                            observed: Default::default(),
                            unknown_effect: false,
                        },
                    )
                    .await?
            );
        }
        let reason = if n == 1 {
            "refused_deterministically"
        } else {
            "retries_exhausted"
        };
        tick(&store, clock).await?;
        assert_eq!(run_state(&path)?, "BLOCKED");
        let open = crate::persistence::questions::open(&Connection::open(&path)?, "R")?;
        assert_eq!(
            open.iter()
                .map(|q| (q.subject, q.reason.clone(), q.route))
                .collect::<Vec<_>>(),
            [(
                Some("work"),
                Some(reason.to_owned()),
                crate::persistence::questions::Route::Continue
            )]
        );
        let revision: i64 = Connection::open(&path)?.query_row(
            "SELECT revision FROM runs WHERE run_id = 'R'",
            [],
            |r| r.get(0),
        )?;
        store
            .submit_command(crate::persistence::SubmitCommand {
                command_id: "c1".to_owned(),
                idempotency_key: "k1".to_owned(),
                kind: "AnswerQuestion".to_owned(),
                run_id: "R".to_owned(),
                expected_revision: revision,
                payload: json!({}),
                payload_sha256: format!("{:064}", 1),
                target: crate::persistence::RunTarget::Input(crate::persistence::Input::Answer {
                    question_id: open[0].question_id.clone(),
                    answer: "继续".to_owned(),
                    choice_id: Some("continue".to_owned()),
                }),
                event: crate::persistence::NewEvent {
                    intent: crate::persistence::Intent::Progress,
                    project_id: "p1".to_owned(),
                    event_id: "e-c1".to_owned(),
                    run_id: Some("R".to_owned()),
                    kind: crate::kinds::ProducedEventKind::QuestionAnswerAccepted,
                    payload: json!({"command_id": "c1"}),
                },
                outbox: None,
            })
            .await?;
        assert_eq!(run_state(&path)?, "RUNNING");
        let count: i64 = Connection::open(&path)?.query_row(
            "SELECT attempt_count FROM tasks WHERE task_id = 'T1'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, n);
        assert_eq!(tick(&store, clock).await?.len(), 1, "{reason}");
    }
    Ok(())
}

/// Run R's `budget.risk` payloads, in the order written.
fn risk_events(path: &Path) -> R<Vec<Value>> {
    let conn = Connection::open(path)?;
    let mut statement =
        conn.prepare("SELECT payload_json FROM events WHERE kind = 'budget.risk' ORDER BY seq")?;
    let texts = statement
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(texts
        .iter()
        .map(|t| serde_json::from_str(t))
        .collect::<Result<_, _>>()?)
}

/// What a risk must not change: R's state, its dispatches (outbox rows and attempts) and T1's retry count and time.
fn untouched(path: &Path) -> R<(String, i64, i64, i64, Option<String>)> {
    let (count, next): (i64, Option<String>) = Connection::open(path)?.query_row(
        "SELECT attempt_count, next_retry_at FROM tasks WHERE task_id = 'T1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((
        run_state(path)?,
        self::count(path, "SELECT count(*) FROM outbox")?,
        self::count(path, "SELECT count(*) FROM attempts")?,
        count,
        next,
    ))
}

/// A `budget.risk` payload.
fn risk(kind: &str, used: Value, limit: Value, unit: &str) -> Value {
    json!({"kind": kind, "used": used, "limit": limit, "unit": unit, "threshold": 0.8})
}

#[tokio::test]
async fn test_042_07_a_budget_at_80_percent_is_reported_once_however_often_judged_or_restarted() -> R
{
    // AC-042-07 (REQ-042 behaviour 9, CR-025): Re (max_iterations 100) at 79 has no budget.risk; at 80 exactly one,
    // its whole payload as given, and judging it again or after a restart (the database opened again) writes no
    // second. Rf (deadline_at 100 s after its creation, by the wall clock) has none at 79 s and one at 80 s. Neither
    // run's state, dispatches nor retry count change for it.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 100, 79);"
    ))?;
    let now = at("2026-11-07T00:00:10Z")?;
    let before = untouched(&path)?;
    store.pace_run("R", context(now)).await?;
    assert_eq!(risk_events(&path)?, Vec::<Value>::new(), "Re at 79");
    Connection::open(&path)?
        .execute_batch("UPDATE budgets SET used_value = 80 WHERE kind = 'iterations';")?;
    store.pace_run("R", context(now)).await?;
    store.pace_run("R", context(now)).await?;
    drop(store);
    let (store, _) = open(&dir)?;
    store.pace_run("R", context(now)).await?;
    assert_eq!(
        risk_events(&path)?,
        [risk("max_iterations", json!(80), json!(100), "iterations")],
        "Re at 80, judged three times across a restart"
    );
    assert_eq!(untouched(&path)?, before, "Re");
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}UPDATE runs SET deadline_at = '2026-11-07T00:01:40Z' WHERE run_id = 'R';"
    ))?;
    let before = untouched(&path)?;
    store
        .pace_run("R", context(at("2026-11-07T00:01:19Z")?))
        .await?;
    assert_eq!(risk_events(&path)?, Vec::<Value>::new(), "Rf at 79 s");
    store
        .pace_run("R", context(at("2026-11-07T00:01:20Z")?))
        .await?;
    assert_eq!(
        risk_events(&path)?,
        [risk("deadline_at", json!(80), json!(100), "seconds")],
        "Rf at 80 s"
    );
    assert_eq!(untouched(&path)?, before, "Rf");
    Ok(())
}

#[tokio::test]
async fn a_pace_reports_every_kind_at_risk_in_one_commit_with_its_payload() -> R {
    // REQ-042 behaviour 9 (CR-025): the deadline (80 s of 100 by the wall clock), the iterations (80 of 100), the
    // duration (2880 s of 3600) and a known cost (4 of 5 usd) cross together: one event each, in the order of the
    // stops, each payload whole; a cost whose limit is set but whose price is unknown, an unset limit and a kind whose
    // stop holds have none.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE runs SET deadline_at = '2026-11-07T00:01:40Z' WHERE run_id = 'R';
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value, price_known) VALUES
           ('run', 'R', 'iterations', 100, 80, 0), ('run', 'R', 'wall_seconds', 3600, 2880, 0),
           ('run', 'R', 'usd', 5, 4, 1);"
    ))?;
    store
        .pace_run("R", context(at("2026-11-07T00:01:20Z")?))
        .await?;
    assert_eq!(
        risk_events(&path)?,
        [
            risk("deadline_at", json!(80), json!(100), "seconds"),
            risk("max_iterations", json!(80), json!(100), "iterations"),
            risk("max_duration_hours", json!(2880), json!(3600), "seconds"),
            risk("max_usd", json!(4), json!(5), "usd"),
        ]
    );
    for (name, setup) in [
        (
            "an unknown price",
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value, price_known) VALUES ('run', 'R', 'usd', 5, 4.5, 0);",
        ),
        (
            "an unset limit",
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', NULL, 90);",
        ),
        (
            "its stop holding",
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 100, 100);",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!("{WORLD}{setup}"))?;
        store
            .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
            .await?;
        assert_eq!(risk_events(&path)?, Vec::<Value>::new(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn a_risk_is_judged_by_the_pace_only_and_reported_again_for_a_new_limit() -> R {
    // REQ-042 behaviour 9 (CR-25D-100): a round that sees the deadline at 80 % first (the pace before it saw 79 %) writes
    // nothing; the next pace does. A raised limit is a new (run, kind, limit): crossing 80 % of it is reported again.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE runs SET deadline_at = '2026-11-07T00:01:40Z' WHERE run_id = 'R';
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 100, 80);"
    ))?;
    store
        .pace_run("R", context(at("2026-11-07T00:01:19Z")?))
        .await?;
    assert_eq!(
        risk_events(&path)?,
        [risk("max_iterations", json!(80), json!(100), "iterations")]
    );
    let round = store
        .schedule_round("R", context(at("2026-11-07T00:01:20Z")?))
        .await?;
    assert!(round.dispatched.is_some(), "the round dispatches T1");
    assert_eq!(risk_events(&path)?.len(), 1, "the round wrote a risk");
    store
        .pace_run("R", context(at("2026-11-07T00:01:20Z")?))
        .await?;
    Connection::open(&path)?.execute_batch(
        "UPDATE budgets SET limit_value = 200, used_value = 160 WHERE kind = 'iterations';",
    )?;
    store
        .pace_run("R", context(at("2026-11-07T00:01:21Z")?))
        .await?;
    assert_eq!(
        risk_events(&path)?,
        [
            risk("max_iterations", json!(80), json!(100), "iterations"),
            risk("deadline_at", json!(80), json!(100), "seconds"),
            risk("max_iterations", json!(160), json!(200), "iterations"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_risk_is_written_while_waiting_or_blocked_and_after_a_pause_and_costs_no_retry() -> R {
    // REQ-042 behaviour 9 (CR-025): WAITING_EXTERNAL and BLOCKED are paced, so the risk is written there, with T1's
    // attempt_count and next_retry_at unchanged; a PAUSED run is not paced: the threshold it crossed while paused is
    // reported by the first pace after it resumed (by level).
    for (state, resume) in [("WAITING_EXTERNAL", "RUNNING"), ("BLOCKED", "RUNNING")] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!(
            "{WORLD}
             UPDATE runs SET state = '{state}', resume_state = '{resume}',
               blocked_reason = CASE '{state}' WHEN 'BLOCKED' THEN 'NEED_DECISION' END WHERE run_id = 'R';
             UPDATE tasks SET attempt_count = 2, next_retry_at = '2026-11-07T00:05:00Z' WHERE task_id = 'T1';
             INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 100, 85);"
        ))?;
        store
            .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
            .await?;
        assert_eq!(
            risk_events(&path)?,
            [risk("max_iterations", json!(85), json!(100), "iterations")],
            "{state}"
        );
        let retry: (i64, Option<String>) = Connection::open(&path)?.query_row(
            "SELECT attempt_count, next_retry_at FROM tasks WHERE task_id = 'T1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(
            retry,
            (2, Some("2026-11-07T00:05:00Z".to_owned())),
            "{state}"
        );
    }
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "{WORLD}
         UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING' WHERE run_id = 'R';
         INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 100, 90);"
    ))?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:10Z")?))
        .await?;
    assert_eq!(risk_events(&path)?, Vec::<Value>::new(), "paused");
    Connection::open(&path)?.execute_batch(
        "UPDATE runs SET state = 'RUNNING', resume_state = NULL WHERE run_id = 'R';",
    )?;
    store
        .pace_run("R", context(at("2026-11-07T00:00:11Z")?))
        .await?;
    assert_eq!(
        risk_events(&path)?,
        [risk("max_iterations", json!(90), json!(100), "iterations")],
        "resumed"
    );
    Ok(())
}

#[tokio::test]
async fn the_deadlines_risk_reads_the_wall_clock_not_the_timers() -> R {
    // REQ-042 behaviour 9 (CR-25D-04): with the timers at 70 s and the wall clock at 85 s of the 100 s span, the deadline
    // is at risk (85 s); with them the other way round, it is not.
    for (now, wall, expected) in [
        (
            "2026-11-07T00:01:10Z",
            "2026-11-07T00:01:25Z",
            vec![risk("deadline_at", json!(85), json!(100), "seconds")],
        ),
        ("2026-11-07T00:01:25Z", "2026-11-07T00:01:10Z", Vec::new()),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        Connection::open(&path)?.execute_batch(&format!(
            "{WORLD}UPDATE runs SET deadline_at = '2026-11-07T00:01:40Z' WHERE run_id = 'R';"
        ))?;
        let context = Context {
            wall: Some(at(wall)?),
            ..context(at(now)?)
        };
        store.pace_run("R", context).await?;
        assert_eq!(risk_events(&path)?, expected, "timers {now}, wall {wall}");
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_01_cr044_real_store_task_attempt_reducer_equivalence() -> R {
    use crate::persistence::{AttemptFacts, Repair, RepairRequest};
    for hold in [false, true] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-reducer-equivalence-")
            .tempdir()?;
        let path = dir.path().join(".hoh/state.db");
        let store = Store::open(
            &path,
            Options {
                wal_probe: Some(selftest::test_probe(None)),
                faults: std::sync::Arc::new(crate::persistence::ui::audit::Enabled),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        let conn = Connection::open(&path)?;
        conn.execute_batch(WORLD.split("INSERT INTO tasks").next().ok_or("world")?)?;
        conn.execute_batch(
            "INSERT INTO requirements VALUES('REQ-X','s1','fixture',1,'required');
            INSERT INTO acceptance_criteria VALUES('AC-X','REQ-X','s1',json_object('id','AC-X','given','g','when','w','then','t','test_id','TEST-X'),'unit');
            INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p1','spec-pass','R','spec_review.reported',json_object('review_id','rv','spec_id','s1','spec_revision',1,'status','PASS','state','CURRENT','reasons',json_array(),'session_id','reviewer','findings',json_array()),'now');",
        )?;
        let verify = || -> R {
            let tasks: i64 = conn.query_row("SELECT count(*) FROM tasks t LEFT JOIN ui_task_heads h ON h.generation=1 AND h.task_id=t.task_id WHERE h.task_id IS NULL OR t.state<>h.state OR t.run_id<>h.run_id",[],|r|r.get(0))?;
            assert_eq!(tasks, 0, "task heads differ after a real Store commit");
            let attempts: i64=conn.query_row("SELECT count(*) FROM attempts a LEFT JOIN ui_attempt_heads h ON h.generation=1 AND h.attempt_id=a.attempt_id WHERE h.attempt_id IS NULL OR a.state<>h.state OR a.task_id<>h.task_id OR a.started_at IS NOT h.started_at",[],|r|r.get(0))?;
            assert_eq!(
                attempts, 0,
                "attempt heads differ after a real Store commit"
            );
            let facts:i64=conn.query_row("SELECT count(*) FROM ui_task_heads h WHERE h.generation=1 AND h.state IS NOT (SELECT f.state FROM ui_task_facts f WHERE f.generation=h.generation AND f.task_id=h.task_id ORDER BY seq DESC LIMIT 1)",[],|r|r.get(0))?;
            assert_eq!(facts, 0, "latest facts differ from heads");
            Ok(())
        };
        store.import_plan("R",json!({"tasks":[{"task_id":"T1","title":"fixture","role":"developer","writer":false,"depends_on":[],"requirement_ids":["REQ-X"]}]})).await?;
        verify()?;
        let now = at("2026-11-07T00:00:00Z")?;
        let round = store.schedule_round("R", context(now)).await?;
        eprintln!("equivalence round: {round:?}");
        let d = round.dispatched.ok_or("dispatch")?;
        verify()?;
        let notice = store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|n| n.attempt_id == d.attempt_id)
            .ok_or("notice")?;
        verify()?;
        assert!(store.runner_received(notice, now).await?);
        verify()?;
        assert!(
            store
                .runner_running(&d.attempt_id, AttemptFacts::default(), json!({}))
                .await?
        );
        verify()?;
        conn.execute_batch("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('sr','pi','researcher','1','{}');
            INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES('R','researcher','pi','sr',1,1,'now');")?;
        let revision: i64 =
            conn.query_row("SELECT revision FROM tasks WHERE task_id='T1'", [], |r| {
                r.get(0)
            })?;
        let request = serde_json::from_value(
            json!({"schema_version":"1.0","message_id":"consult-equivalence","run_id":"R","task_id":"T1","attempt_id":d.attempt_id,"sender_role":"developer","recipient_role":"researcher","role_epoch":1,"correlation_id":"consult-equivalence","causation_id":null,"idempotency_key":"consult-equivalence","expected_revision":revision,"spec_sha256":format!("{:064}",1),"candidate_id":null,"kind":"query","payload":{"intent":"consult","question":"reducer producer audit","budget":{"wall_seconds":100},"deadline":"2099-01-01T00:00:00Z"}}),
        )?;
        let child = store
            .consult_request(request)
            .await?
            .ok_or("consult reply")?;
        let child = child["task_id"]
            .as_str()
            .ok_or_else(|| format!("consult refused: {child}"))?
            .to_owned();
        verify()?;
        let cd = store
            .schedule_round(
                "R",
                Context {
                    now: Some(now),
                    required_capabilities: [("researcher".into(), Default::default())].into(),
                    ..Default::default()
                },
            )
            .await?
            .dispatched
            .ok_or("consult dispatch")?;
        assert_eq!(cd.task_id, child);
        verify()?;
        let notice = store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|n| n.attempt_id == cd.attempt_id)
            .ok_or("consult notice")?;
        assert!(store.runner_received(notice, now).await?);
        verify()?;
        assert!(
            store
                .runner_running(&cd.attempt_id, AttemptFacts::default(), json!({}))
                .await?
        );
        verify()?;
        assert!(
            store
                .runner_effect(
                    &cd.attempt_id,
                    &crate::reconcile::work_key(&cd.attempt_id),
                    crate::reconcile::EffectState::Started,
                    crate::reconcile::EffectState::Observed,
                    json!({"success":true})
                )
                .await?
        );
        let result = json!({"schema_version":"1.0","run_id":"R","task_id":child,"attempt_id":cd.attempt_id,"role":"researcher","role_epoch":1,"status":"COMPLETED","summary":"producer fixture","candidate_id":null,"evidence":[],"issues":[],"next_action":"return"});
        store
            .runner_finished(
                &cd.attempt_id,
                Ending {
                    success: true,
                    detail: "consult done".into(),
                    at: now + Duration::from_secs(1),
                    class: FailureClass::Capability,
                    draw: 0,
                    observed: crate::persistence::Observed {
                        messages: vec![result.to_string()],
                        ..Default::default()
                    },
                    unknown_effect: false,
                },
            )
            .await?;
        verify()?;
        assert_eq!(
            conn.query_row("SELECT state FROM tasks WHERE task_id=?1", [&child], |r| {
                r.get::<_, String>(0)
            })?,
            "IMPLEMENTED"
        );
        let repair_h = crate::persistence::commands::max_seq(&conn)?;
        let repair_ui = store.reader()?.ui_task("R", repair_h)?;
        assert_eq!(repair_ui.as_ref().map(|t| t.task_id.as_str()), Some("T1"));
        store
            .request_repair(RepairRequest {
                run_id: "R".into(),
                task_id: "T1".into(),
                repair: Repair::Local {
                    fingerprint: "F".into(),
                },
                limit: 0,
                detail: "equivalence".into(),
                action_id: Some("repair".into()),
                hold,
            })
            .await?;
        verify()?;
        assert_eq!(
            store.reader()?.ui_task("R", repair_h)?,
            repair_ui,
            "a later repair may block the Task but must not erase its historical winner"
        );
        if hold {
            assert!(
                store
                    .runner_effect(
                        &d.attempt_id,
                        &crate::reconcile::work_key(&d.attempt_id),
                        crate::reconcile::EffectState::Started,
                        crate::reconcile::EffectState::Observed,
                        json!({"success":true})
                    )
                    .await?
            );
            verify()?;
            store
                .runner_finished(
                    &d.attempt_id,
                    Ending {
                        success: true,
                        detail: "done".into(),
                        at: now + Duration::from_secs(2),
                        class: FailureClass::Transient { retry_after: None },
                        draw: 0,
                        observed: Default::default(),
                        unknown_effect: false,
                    },
                )
                .await?;
            verify()?;
        }
        if hold {
            use crate::persistence::{Intent, NewEvent, RunTarget, SubmitCommand};
            let revision =
                conn.query_row("SELECT revision FROM runs WHERE run_id='R'", [], |r| {
                    r.get(0)
                })?;
            store
                .submit_command(SubmitCommand {
                    command_id: "cancel-equivalence".into(),
                    idempotency_key: "cancel-equivalence".into(),
                    kind: "CancelRun".into(),
                    run_id: "R".into(),
                    expected_revision: revision,
                    payload: json!({}),
                    payload_sha256: "1".repeat(64),
                    target: RunTarget::To(crate::protocol::RunState::CancelRequested),
                    event: NewEvent {
                        intent: Intent::Progress,
                        project_id: "p1".into(),
                        event_id: "cancel-equivalence".into(),
                        run_id: Some("R".into()),
                        kind: crate::kinds::ProducedEventKind::RunCancelRequested,
                        payload: json!({"state":"CANCEL_REQUESTED"}),
                    },
                    outbox: None,
                })
                .await?;
            verify()?;
            assert_eq!(
                store
                    .finish_cancel(
                        "R",
                        json!({"workspace":"fixture"}),
                        Default::default(),
                        now + Duration::from_secs(3)
                    )
                    .await?,
                crate::persistence::Finished::Cancelled
            );
            verify()?;
            assert_eq!(
                conn.query_row("SELECT state FROM tasks WHERE task_id=?1", [&child], |r| {
                    r.get::<_, String>(0)
                })?,
                "IMPLEMENTED",
                "completed consult is preserved by cancellation"
            );
        }
        let old = store.reader()?.ui_index_status()?.generation;
        let rebuilt = store.debug_rebuild_ui_index(true).await?;
        assert!(rebuilt.index_ready);
        for table in [
            "ui_task_facts",
            "ui_task_heads",
            "ui_attempt_heads",
            "ui_run_winner_facts",
        ] {
            let sql = format!("SELECT count(*) FROM (SELECT * FROM {table} WHERE generation=?1)");
            let before: i64 = conn.query_row(&sql, [old], |r| r.get(0))?;
            let after: i64 = conn.query_row(&sql, [rebuilt.generation], |r| r.get(0))?;
            assert_eq!(before, after, "{table}");
        }
    }
    Ok(())
}

//! Wakes given Commander turns against a real store (docs/adr/ADR-025.md decision 3): one turn per wake, its tasks'
//! revisions recorded at allocation, the admission, the slot, the order across runs, and a supervision turn that
//! changes neither its run's state nor its revision.

use crate::decision::Context;
use crate::delivery::Clock;
use crate::persistence::{
    Allocated, Commit, Intent, NewEvent, Options, Store, StoreClock, selftest,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct TestClock(std::sync::Mutex<u64>);

impl TestClock {
    fn set(&self, ms: u64) {
        if let Ok(mut now) = self.0.lock() {
            *now = ms;
        }
    }
}

impl Clock for TestClock {
    fn now(&self) -> SystemTime {
        t(self.0.lock().map(|m| *m).unwrap_or(0))
    }
}

fn t(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000) + Duration::from_millis(ms)
}

fn open(dir: &tempfile::TempDir, clock: &std::sync::Arc<TestClock>) -> R<(Store, PathBuf)> {
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        clock: Some(StoreClock(clock.clone())),
        ..Options::new(crate::spawn::Direct::shared())
    };
    Ok((Store::open(&path, options)?, path))
}

/// Runs R and S RUNNING on spec s3, each supervised by its commander's binding (session sc, active), each with a
/// developer task (D of R RUNNING at revision 4, E of S READY at revision 2).
const WORLD: &str = "
INSERT INTO projects(project_id, repo_path, host_epoch, created_at) VALUES ('p1', '/repo', 1, '2026-11-07T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s3', 'p1', printf('%064d', 3), 3);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', 'p1', 's3', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z'),
  ('S', 'p1', 's3', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:01Z');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
  ('sd', 'claude', 'developer', '1', '{}'), ('sc', 'codex', 'commander', '1', '{}'), ('sc2', 'codex', 'commander', '1', '{}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'commander', 'codex', 'sc', 1, 1, '2026-11-07T00:00:00Z'),
  ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z'),
  ('S', 'commander', 'codex', 'sc2', 1, 1, '2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
  ('D', 'R', 's3', 'RUNNING', 4, 'developer', 1, 1),
  ('E', 'S', 's3', 'READY', 2, 'developer', 0, 1);
INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES ('A', 'D', 'RUNNING', 1, 1, 1);
INSERT INTO leases(project_id, kind, attempt_id, epoch, expires_at) VALUES ('p1', 'writer', 'A', 1, '2100-01-01T00:00:00Z');
";

fn context(clock: &TestClock, ms: u64) -> Context {
    clock.set(ms);
    Context {
        now: Some(t(ms)),
        wall: Some(t(ms)),
        ..Context::default()
    }
}

fn exec(path: &PathBuf, sql: &str) -> R {
    Connection::open(path)?.execute_batch(sql)?;
    Ok(())
}

fn value(path: &PathBuf, sql: &str) -> R<Value> {
    let conn = Connection::open(path)?;
    Ok(conn.query_row(sql, [], |r| {
        Ok(match r.get_ref(0)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n),
            rusqlite::types::ValueRef::Text(t) => {
                let text = String::from_utf8_lossy(t).into_owned();
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            }
            other => json!(format!("{other:?}")),
        })
    })?)
}

/// `run`'s event `(kind, payload)`, committed alone.
async fn event(store: &Store, run: &str, id: &str, kind: &str, payload: Value) -> R {
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: "p1".to_owned(),
                event_id: id.to_owned(),
                run_id: Some(run.to_owned()),
                kind: crate::kinds::ProducedEventKind::parse(kind)
                    .unwrap_or_else(|| panic!("unknown event kind {kind}")),
                payload,
            }],
            ..Commit::default()
        })
        .await?;
    Ok(())
}

/// Wake `run` for `task` (a need_decision of fingerprint `fp`) at `ms`: its trigger fires 2 s later; the wake's id.
async fn wake(
    store: &Store,
    clock: &TestClock,
    run: &str,
    task: &str,
    fp: &str,
    ms: u64,
) -> R<String> {
    clock.set(ms);
    event(
        store,
        run,
        &format!("{run}/{fp}"),
        "need_decision",
        json!({"task_id": task, "fingerprint": fp}),
    )
    .await?;
    let fired = store.supervise(run, context(clock, ms + 2000)).await?.fired;
    let [fired] = fired.as_slice() else {
        return Err(format!("{run}/{fp}: fired {fired:?}").into());
    };
    Ok(fired.trigger_id.clone())
}

/// End the supervision turn `attempt` as `state` and free its slot, as an ending does.
fn end(path: &PathBuf, attempt: &str, state: &str) -> R {
    exec(
        path,
        &format!(
            "UPDATE attempts SET state = '{state}', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = '{attempt}';
             UPDATE leases SET expires_at = '2000-01-01T00:00:00Z' WHERE attempt_id = '{attempt}';"
        ),
    )
}

fn run_state(path: &PathBuf, run: &str) -> R<(String, i64)> {
    Ok(Connection::open(path)?.query_row(
        "SELECT state, revision FROM runs WHERE run_id = ?1",
        [run],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

#[tokio::test]
async fn an_owed_wake_is_given_one_commander_turn_with_its_tasks_revisions() -> R {
    // docs/adr/ADR-025.md decision 3: the wake becomes a supervision task `<wake>/turn/<n>` (role commander, LEASED)
    // with a PREPARED attempt on the supervisor slot, a runtime dispatch notice marked origin=supervision, and
    // supervisor.allocated naming the one wake with the revisions of its tasks, the run's and the Commander's epoch;
    // the run's revision does not move; while it is in flight nothing more is allocated.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let before = run_state(&path, "R")?;
    let Some(Allocated {
        wake,
        task_id,
        attempt_id,
        lease,
        ..
    }) = store
        .allocate_supervision("p1", context(&clock, 2500))
        .await?
    else {
        return Err("nothing allocated".into());
    };
    assert_eq!(wake, w);
    assert_eq!(task_id, format!("{w}/turn/0"));
    assert_eq!(lease.kind, "supervisor");
    assert_eq!(
        value(
            &path,
            &format!(
                "SELECT json_array(t.role, t.state, a.state) FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE a.attempt_id = '{attempt_id}'"
            )
        )?,
        json!(["commander", "LEASED", "PREPARED"])
    );
    assert_eq!(
        value(
            &path,
            &format!(
                "SELECT json_array(recipient_role, json_extract(payload_json, '$.origin'), json_extract(payload_json, '$.wake')) FROM outbox WHERE json_extract(payload_json, '$.attempt_id') = '{attempt_id}'"
            )
        )?,
        json!(["commander", "supervision", w])
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_object('wake', json_extract(payload_json, '$.wake'), 'generation', json_extract(payload_json, '$.generation'), \
             'snapshots', json_extract(payload_json, '$.snapshots'), 'run_revision', json_extract(payload_json, '$.run_revision'), \
             'role_epoch', json_extract(payload_json, '$.role_epoch')) FROM events WHERE kind = 'supervisor.allocated'"
        )?,
        json!({"wake": w, "generation": 0, "snapshots": {"D": 4}, "run_revision": 1, "role_epoch": 1})
    );
    assert_eq!(run_state(&path, "R")?, before, "no Touch(Run)");
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3000))
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn one_turn_takes_one_wake_and_the_next_waits_for_the_next_turn() -> R {
    // M2T08D-750 (decision 3): two wakes of one run are two turns; the second is allocated once the first's turn has
    // ended and freed the slot; a settled wake is owed nothing more.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let first = wake(&store, &clock, "R", "D", "f1", 0).await?;
    let second = wake(&store, &clock, "R", "D", "f2", 100).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("first")?;
    assert_eq!(a.wake, first);
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3100))
            .await?
            .is_none()
    );
    end(&path, &a.attempt_id, "SETTLED")?;
    let b = store
        .allocate_supervision("p1", context(&clock, 3200))
        .await?
        .ok_or("second")?;
    assert_eq!(
        (b.wake.as_str(), b.task_id.as_str()),
        (second.as_str(), format!("{second}/turn/1").as_str())
    );
    end(&path, &b.attempt_id, "SETTLED")?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3300))
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn a_wake_is_allocated_only_while_its_run_admits_it_and_its_commander_is_active() -> R {
    // Decision 3 (admission): a PAUSED run's wake waits; a Commander not active (its binding BLOCKED) waits; a budget
    // that stops the run waits; with reserve_supervisor_slot = false the turn takes a reader slot.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    exec(
        &path,
        "UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING' WHERE run_id = 'R';",
    )?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3000))
            .await?
            .is_none()
    );
    exec(
        &path,
        "UPDATE runs SET state = 'RUNNING', resume_state = NULL WHERE run_id = 'R';
         UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH' WHERE run_id = 'R' AND role = 'commander';",
    )?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3100))
            .await?
            .is_none()
    );
    exec(
        &path,
        "UPDATE role_bindings SET state = 'ACTIVE', blocked_reason = NULL WHERE run_id = 'R' AND role = 'commander';
         UPDATE runs SET deadline_at = '2020-01-01T00:00:00Z' WHERE run_id = 'R';",
    )?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3200))
            .await?
            .is_none()
    );
    exec(
        &path,
        "UPDATE runs SET deadline_at = NULL WHERE run_id = 'R';",
    )?;
    let reader = store
        .allocate_supervision(
            "p1",
            Context {
                reserve_supervisor_slot: Some(false),
                ..context(&clock, 3300)
            },
        )
        .await?
        .ok_or("allocated")?;
    assert_eq!(reader.lease.kind, "reader-1");
    Ok(())
}

#[tokio::test]
async fn the_slot_goes_to_the_aged_then_integrity_then_the_rest_turn_about_across_runs() -> R {
    // Decision 3 (allocation order): a wake waiting longer than a turn's limit first, then integrity, then the rest by
    // wake time; within a level the run just allocated goes after the others.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let r_old = wake(&store, &clock, "R", "D", "r-old", 0).await?;
    let r_new = wake(&store, &clock, "R", "D", "r-new", 1000).await?;
    let s_new = wake(&store, &clock, "S", "E", "s-new", 2000).await?;
    // Integrity on S, later still.
    clock.set(5000);
    event(
        &store,
        "S",
        "S/integrity",
        "integrity_violation",
        json!({"task_id": "E", "reason": "x"}),
    )
    .await?;
    let integrity = store.supervise("S", context(&clock, 5000)).await?.fired;
    let integrity = integrity
        .first()
        .ok_or("integrity fired")?
        .trigger_id
        .clone();
    let mut order = Vec::new();
    // Under 15 min: integrity first, then by wake time with R and S taking turns.
    let mut ms = 6000;
    for _ in 0..4 {
        let a = store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .ok_or("allocated")?;
        order.push(a.wake.clone());
        end(&path, &a.attempt_id, "SETTLED")?;
        ms += 100;
    }
    assert_eq!(order, [integrity, r_old, s_new, r_new]);
    // Aged: a wake waiting over 15 min goes before a newer integrity.
    let aged = wake(&store, &clock, "R", "D", "aged", 10_000).await?;
    clock.set(16 * 60_000);
    event(
        &store,
        "R",
        "R/integrity",
        "integrity_violation",
        json!({"task_id": "D", "reason": "y"}),
    )
    .await?;
    store.supervise("R", context(&clock, 16 * 60_000)).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 16 * 60_000 + 100))
        .await?
        .ok_or("allocated")?;
    assert_eq!(a.wake, aged);
    let _ = value(&path, "SELECT 1")?;
    Ok(())
}

#[tokio::test]
async fn a_supervision_turn_moves_neither_its_runs_state_nor_its_revision() -> R {
    // Decision 3 (the invariant) and decision 5: a stalled run is BLOCKED by the pace's claim; its supervision task and
    // attempt are not work: a pace with the turn in flight, and after it ended, leaves the run's state and revision as
    // they were.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             UPDATE attempts SET state = 'FAILED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';
             DELETE FROM leases WHERE attempt_id = 'A';
             UPDATE tasks SET state = 'BLOCKED', blocked_reason = 'NEED_DECISION' WHERE task_id = 'D';"
        ),
    )?;
    crate::persistence::tests::seed_task_question(&path, "D")?;
    store.pace_run("R", context(&clock, 0)).await?;
    let blocked = run_state(&path, "R")?;
    assert_eq!(blocked.0, "BLOCKED");
    // The fixture's real question anchor already supplies the wake.
    assert_eq!(
        store
            .supervise("R", context(&clock, 2100))
            .await?
            .fired
            .len(),
        1
    );
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated on a BLOCKED run")?;
    store.pace_run("R", context(&clock, 3100)).await?;
    assert_eq!(run_state(&path, "R")?, blocked);
    end(&path, &a.attempt_id, "SETTLED")?;
    store.pace_run("R", context(&clock, 3200)).await?;
    assert_eq!(run_state(&path, "R")?, blocked);
    Ok(())
}

/// Take turn `attempt`'s dispatch and end it as the runner does: started, its work committed and settled when
/// `success`; else failed with `class` before it ran (a process that never started can only fail).
async fn run_turn(
    store: &Store,
    clock: &TestClock,
    attempt: &str,
    ms: u64,
    success: bool,
    class: crate::retry::FailureClass,
) -> R {
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no dispatch notice for the turn")?;
    clock.set(ms);
    assert!(store.runner_received(notice, t(ms)).await?);
    if success {
        assert!(
            store
                .runner_running(
                    attempt,
                    crate::persistence::AttemptFacts {
                        pid: Some(4242),
                        ..Default::default()
                    },
                    json!({"kind": "proc"}),
                )
                .await?
        );
        store
            .runner_effect(
                attempt,
                &format!("{attempt}/work"),
                crate::reconcile::EffectState::Started,
                crate::reconcile::EffectState::Committed,
                json!({}),
            )
            .await?;
    }
    assert!(
        store
            .runner_finished(
                attempt,
                crate::persistence::Ending {
                    success,
                    detail: if success { "answered" } else { "failed" }.to_owned(),
                    class,
                    at: t(ms + 500),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    Ok(())
}

fn rearms(path: &PathBuf) -> R<Vec<Value>> {
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT json_object('reason', json_extract(payload_json, '$.reason'), 'failures', \
         json_extract(payload_json, '$.failures'), 'retry_not_before', json_extract(payload_json, '$.retry_not_before'), \
         'role_epoch', json_extract(payload_json, '$.role_epoch')) FROM events WHERE kind = 'supervisor.rearmed' ORDER BY seq",
    )?;
    let rows = s
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.iter().map(|r| Ok(serde_json::from_str(r)?)).collect()
}

const TRANSIENT: crate::retry::FailureClass =
    crate::retry::FailureClass::Transient { retry_after: None };

#[tokio::test]
async fn a_failed_turn_cancels_its_supervision_task_and_rearms_its_wake_after_a_backoff() -> R {
    // Decision 3 (other endings and rearming): a supervision turn that fails is not retried by the task's policy: its
    // task is CANCELLED (no attempt counted, no need_decision); the wake is owed again (supervisor.rearmed, reason
    // failure, failures 1) and allocated again only from its retry_not_before (ADR-020's backoff), as generation 1.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, TRANSIENT).await?;
    assert_eq!(
        value(
            &path,
            &format!(
                "SELECT json_array(state, attempt_count, next_retry_at) FROM tasks WHERE task_id = '{}'",
                a.task_id
            )
        )?,
        json!(["CANCELLED", 0, null])
    );
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'need_decision' AND run_id = 'R'"
        )?,
        json!(1),
        "only the need_decision that woke it"
    );
    // At once: rearmed, but not allocated before its backoff.
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3600))
            .await?
            .is_none()
    );
    let rearmed = rearms(&path)?;
    assert_eq!(rearmed.len(), 1);
    assert_eq!(
        (
            &rearmed[0]["reason"],
            &rearmed[0]["failures"],
            &rearmed[0]["role_epoch"]
        ),
        (&json!("failure"), &json!(1), &json!(1))
    );
    let not_before = rearmed[0]["retry_not_before"]
        .as_str()
        .ok_or("retry_not_before")?;
    let not_before_ms = crate::time::parse_rfc3339(not_before)
        .ok_or("a time")?
        .duration_since(t(0))?
        .as_millis();
    assert!(not_before_ms > 3500, "{not_before}");
    let again = store
        .allocate_supervision("p1", context(&clock, u64::try_from(not_before_ms)?))
        .await?
        .ok_or("allocated after the backoff")?;
    assert_eq!((again.wake.as_str(), again.generation), (w.as_str(), 1));
    Ok(())
}

#[tokio::test]
async fn a_supervision_turn_failed_on_a_quota_waits_for_its_reset_even_after_a_restart() -> R {
    // RA-02 (M2T07R-256 review; the owner's rule for every role, the Commander's too): a supervision turn whose failure
    // carries a Retry-After (a provider's quota reset, as the runner gives it: 7200 s from the end's second) is rearmed
    // not before then, not by ADR-020's bound alone; the wake is not allocated in between, before or after the host
    // restarts (the wait is read from the turn's recorded failure), and is allocated once it is due.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let quota = crate::retry::FailureClass::Transient {
        retry_after: Some(Duration::from_secs(7_200)),
    };
    run_turn(&store, &clock, &a.attempt_id, 3000, false, quota).await?;
    // Past ADR-020's first bound (2 s) and well into the wait: not allocated.
    for ms in [6_000, 3_600_000] {
        assert!(
            store
                .allocate_supervision("p1", context(&clock, ms))
                .await?
                .is_none(),
            "allocated at {ms} ms"
        );
    }
    let rearmed = rearms(&path)?;
    assert_eq!(rearmed.len(), 1);
    // The turn ended at 3.5 s, kept as its second: due 3 s + 7200 s.
    let due = t(3_000) + Duration::from_secs(7_200);
    assert_eq!(
        (
            &rearmed[0]["reason"],
            &rearmed[0]["failures"],
            &rearmed[0]["retry_not_before"]
        ),
        (
            &json!("failure"),
            &json!(1),
            &json!(crate::time::rfc3339_utc(due))
        )
    );
    drop(store);
    let (store, _) = open(&dir, &clock)?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 7_202_999))
            .await?
            .is_none(),
        "allocated before its reset after a restart"
    );
    let again = store
        .allocate_supervision("p1", context(&clock, 7_203_000))
        .await?
        .ok_or("allocated at its reset")?;
    assert_eq!((again.wake.as_str(), again.generation), (w.as_str(), 1));
    Ok(())
}

#[tokio::test]
async fn a_wake_failing_on_a_quota_gets_at_most_eight_retries_probes_included_even_after_a_restart()
-> R {
    // RA-101 (M2T07R-256 review round 2; design correction rule 2): every failure of the wake counts against one
    // persistent budget of MAX_RETRIES retries after the first, the half-open probe's too. Codex's Store probe: a quota
    // failure each time (its reset 7200 s on), the host restarted after the ninth; before the fix the wake was
    // allocated 11 times, 3 of them probes. Now 9 turns (the eighth failure makes the Commander unavailable, the ninth
    // turn is the one probe), and after the ninth failure nothing more, whenever asked and after a restart.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (mut store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "quota-budget", 0).await?;
    let mut ms = 3_000;
    for count in 1..=9 {
        store.supervise("R", context(&clock, ms)).await?;
        let a = store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .ok_or(format!("turn {count} not allocated"))?;
        let quota = crate::retry::FailureClass::Transient { retry_after: None }
            .with_reset(Some(t(ms + 7_200_000)), t(ms + 500));
        run_turn(&store, &clock, &a.attempt_id, ms, false, quota).await?;
        store.supervise("R", context(&clock, ms + 1_000)).await?;
        if count == 8 {
            drop(store);
            store = open(&dir, &clock)?.0;
        }
        ms += 7_200_000;
    }
    for later in [ms, ms + 7_200_000, ms + 86_400_000] {
        store.supervise("R", context(&clock, later)).await?;
        assert!(
            store
                .allocate_supervision("p1", context(&clock, later))
                .await?
                .is_none(),
            "a tenth turn at {later} ms"
        );
    }
    drop(store);
    let (store, _) = open(&dir, &clock)?;
    store
        .supervise("R", context(&clock, ms + 90_000_000))
        .await?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, ms + 90_000_000))
            .await?
            .is_none(),
        "a tenth turn after a restart"
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_array((SELECT count(*) FROM events WHERE kind = 'supervisor.allocated'), \
             (SELECT count(*) FROM events WHERE kind = 'supervisor.probe'), \
             (SELECT state FROM runs WHERE run_id = 'R'))"
        )?,
        json!([9, 1, "BLOCKED"])
    );
    Ok(())
}

#[tokio::test]
async fn a_withdrawn_turn_rearms_without_a_failure_or_a_backoff() -> R {
    // Decision 3: a PREPARED turn withdrawn by a pause: its supervision task CANCELLED (not READY), the wake rearmed
    // (withdrawn) with no failure counted, allocated at once when the run works again.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';
             UPDATE tasks SET state = 'IMPLEMENTED', revision = 5 WHERE task_id = 'D';"
        ),
    )?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    exec(
        &path,
        "UPDATE runs SET state = 'PAUSE_REQUESTED', resume_state = 'RUNNING', revision = revision + 1 WHERE run_id = 'R';",
    )?;
    assert_eq!(
        store.pause_step("R", t(3100)).await?,
        crate::persistence::PauseStep::Paused
    );
    assert_eq!(
        value(
            &path,
            &format!("SELECT state FROM tasks WHERE task_id = '{}'", a.task_id)
        )?,
        json!("CANCELLED")
    );
    exec(
        &path,
        "UPDATE runs SET state = 'RUNNING', resume_state = NULL WHERE run_id = 'R';",
    )?;
    let again = store
        .allocate_supervision("p1", context(&clock, 3200))
        .await?
        .ok_or("allocated at once")?;
    assert_eq!(again.generation, 1);
    let rearmed = rearms(&path)?;
    assert_eq!(
        (
            &rearmed[0]["reason"],
            &rearmed[0]["failures"],
            &rearmed[0]["retry_not_before"]
        ),
        (&json!("withdrawn"), &json!(0), &Value::Null)
    );
    Ok(())
}

#[tokio::test]
async fn a_wakes_failures_count_under_the_current_commander_epoch_only() -> R {
    // M2T08D-950, -1054 (decision 3): failures are the wake's own, under the Commander's current epoch: two failures
    // count 2; after a handover to epoch 2 the next failure counts 1.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let mut ms = 3000;
    for _ in 0..2 {
        let a = store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .ok_or("allocated")?;
        run_turn(&store, &clock, &a.attempt_id, ms, false, TRANSIENT).await?;
        store
            .allocate_supervision("p1", context(&clock, ms + 600))
            .await?;
        ms += 600_000;
    }
    exec(
        &path,
        "UPDATE role_bindings SET role_epoch = 2 WHERE run_id = 'R' AND role = 'commander';",
    )?;
    let a = store
        .allocate_supervision("p1", context(&clock, ms))
        .await?
        .ok_or("allocated at the new epoch")?;
    run_turn(&store, &clock, &a.attempt_id, ms, false, TRANSIENT).await?;
    store
        .allocate_supervision("p1", context(&clock, ms + 600))
        .await?;
    let counted: Vec<(Value, Value)> = rearms(&path)?
        .into_iter()
        .map(|r| (r["failures"].clone(), r["role_epoch"].clone()))
        .collect();
    assert_eq!(
        counted,
        [
            (json!(1), json!(1)),
            (json!(2), json!(1)),
            (json!(1), json!(2))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_settled_attempt_records_task_implemented_for_work_only() -> R {
    // Decision 3 (the shared rule of completion): a work attempt that settles records task.implemented with its
    // task's risk_reduction (intensive's round boundary); a supervision turn that settles leaves its task IMPLEMENTED
    // and records none; the settled wake is owed nothing more.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             UPDATE tasks SET risk_reduction = 4 WHERE task_id = 'E';
             UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING' WHERE run_id = 'R';"
        ),
    )?;
    wake(&store, &clock, "S", "E", "fp", 0).await?;
    let turn = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(&store, &clock, &turn.attempt_id, 3000, true, TRANSIENT).await?;
    assert_eq!(
        value(
            &path,
            &format!("SELECT state FROM tasks WHERE task_id = '{}'", turn.task_id)
        )?,
        json!("IMPLEMENTED")
    );
    // E's own attempt, dispatched by a round.
    exec(
        &path,
        "INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
           ('S', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z');",
    )?;
    let work = store
        .schedule_round(
            "S",
            Context {
                required_capabilities: [("developer".to_owned(), Default::default())].into(),
                ..context(&clock, 4000)
            },
        )
        .await?
        .dispatched
        .ok_or("E dispatched")?;
    run_turn(&store, &clock, &work.attempt_id, 4000, true, TRANSIENT).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(json_object('task_id', json_extract(payload_json, '$.task_id'), \
             'risk_reduction', json_extract(payload_json, '$.risk_reduction'))) FROM events WHERE kind = 'task.implemented'"
        )?,
        json!([{"task_id": "E", "risk_reduction": 4}])
    );
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 5000))
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn a_supervision_task_is_never_ready_and_takes_no_repair() -> R {
    // Appendix: rounds see READY and PENDING tasks only, and a supervision task never is either; request_repair
    // refuses a supervision task.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, TRANSIENT).await?;
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM tasks WHERE role = 'commander' AND state IN ('READY', 'PENDING')"
        )?,
        json!(0)
    );
    let refused = store
        .request_repair(crate::persistence::RepairRequest {
            run_id: "R".to_owned(),
            task_id: a.task_id.clone(),
            repair: crate::persistence::Repair::Local {
                fingerprint: "F".to_owned(),
            },
            limit: 3,
            detail: "a repair of a supervision task".to_owned(),
            action_id: None,
            hold: false,
        })
        .await;
    assert!(refused.is_err(), "{refused:?}");
    Ok(())
}

fn planned(id: &str, role: &str, deps: &[&str]) -> Value {
    json!({"task_id": id, "title": format!("task {id}"), "role": role, "writer": false, "depends_on": deps,
           "requirement_ids": ["REQ-021"]})
}

#[tokio::test]
async fn a_plan_naming_the_commander_or_a_supervision_task_is_refused() -> R {
    // Appendix (-66): the Commander does no work task (CONTRACT 6): a plan task of role commander is refused, and so is
    // one depending on a supervision task; a plain plan still imports.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-021', 's3', 'supervision', 1);"
        ),
    )?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let commander = store
        .import_plan("R", json!({"tasks": [planned("X", "commander", &[])]}))
        .await;
    assert!(
        matches!(
            commander,
            Err(crate::persistence::PersistError::Plan(
                crate::dag::PlanError::Invalid(_)
            ))
        ),
        "{commander:?}"
    );
    let behind = store
        .import_plan(
            "R",
            json!({"tasks": [planned("Y", "developer", &[a.task_id.as_str()])]}),
        )
        .await;
    assert!(
        matches!(
            behind,
            Err(crate::persistence::PersistError::Plan(
                crate::dag::PlanError::Invalid(_)
            ))
        ),
        "{behind:?}"
    );
    store
        .import_plan("R", json!({"tasks": [planned("Z", "developer", &["D"])]}))
        .await?;
    // CR-043 decision 5: a plan imported without a decision names none, so clients read its decision as unknown.
    assert_eq!(
        value(
            &path,
            "SELECT json_type(payload_json, '$.decision_id') IS NULL FROM events WHERE kind = 'plan.imported'"
        )?,
        json!(1)
    );
    Ok(())
}

#[tokio::test]
async fn a_task_result_for_a_supervision_task_is_refused() -> R {
    // Appendix: a Commander turn answers through its outputs (decision 8), not a TaskResult: one of role commander is
    // rejected, named as a supervision task's.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == a.attempt_id)
        .ok_or("notice")?;
    assert!(store.runner_received(notice, t(3000)).await?);
    assert!(
        store
            .runner_running(
                &a.attempt_id,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    let result: crate::protocol::TaskResult = serde_json::from_value(json!({
        "schema_version": "1.0", "run_id": "R", "task_id": a.task_id, "attempt_id": a.attempt_id, "role": "commander",
        "role_epoch": 1, "status": "COMPLETED", "summary": "done", "candidate_id": null, "evidence": [],
        "issues": [], "next_action": "verify"
    }))?;
    let outcome = store.accept_task_result(result).await?;
    let crate::persistence::TaskResultOutcome::Rejected { detail, .. } = &outcome else {
        return Err(format!("{outcome:?}").into());
    };
    assert!(detail.contains("supervision task"), "{detail}");
    let _ = value(&path, "SELECT 1")?;
    Ok(())
}

/// The kinds and seqs of `run`'s supervisor events from `kinds`, in order: `kind wake [target]`.
fn supervisor(path: &PathBuf, run: &str) -> R<Vec<(i64, String)>> {
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT seq, kind || ' ' || coalesce(json_extract(payload_json, '$.wake'), '-') \
         || coalesce(' ' || json_extract(payload_json, '$.target_attempt'), '') \
         FROM events WHERE run_id = ?1 AND kind IN ('supervisor.woken', 'supervisor.preempt') ORDER BY seq",
    )?;
    let rows = s
        .query_map([run], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// An integrity violation on `run` (task `task`) committed and its step run at `ms`: the integrity wake.
async fn integrity(
    store: &Store,
    clock: &TestClock,
    run: &str,
    task: &str,
    tag: &str,
    ms: u64,
) -> R<String> {
    clock.set(ms);
    event(
        store,
        run,
        &format!("{run}/integrity/{tag}"),
        "integrity_violation",
        json!({"task_id": task, "reason": tag, "fingerprint": format!("iv/{tag}")}),
    )
    .await?;
    let fired = store.supervise(run, context(clock, ms)).await?.fired;
    Ok(fired.first().ok_or("integrity fired")?.trigger_id.clone())
}

#[tokio::test]
async fn an_integrity_wake_preempts_its_runs_turn_once_and_takes_the_slot_next() -> R {
    // M2T08D-800, -850, -953, -1056 (decision 3): an integrity wake preempts its own run's turn in flight of a wake never
    // preempted, in the transaction of its woken; once the target has ended the slot goes to the named integrity wake
    // first, before an older aged wake of another run; the preempted wake is rearmed (preempted, no failure) and its
    // next turn is protected: a second integrity wake does not preempt it.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    // S's wake A, older, while S is paused.
    let a_wake = wake(&store, &clock, "S", "E", "a", 0).await?;
    exec(
        &path,
        "UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING' WHERE run_id = 'S';",
    )?;
    let w = wake(&store, &clock, "R", "D", "w", 2500).await?;
    let turn = store
        .allocate_supervision("p1", context(&clock, 5000))
        .await?
        .ok_or("W allocated")?;
    assert_eq!(turn.wake, w);
    exec(
        &path,
        "UPDATE runs SET state = 'RUNNING', resume_state = NULL WHERE run_id = 'S';",
    )?;
    // 16 min later A is aged; an integrity violation on R preempts W's turn in its woken's transaction.
    let i = integrity(&store, &clock, "R", "D", "one", 16 * 60_000).await?;
    let events = supervisor(&path, "R")?;
    let woken_at = events
        .iter()
        .position(|(_, e)| *e == format!("supervisor.woken {i}"))
        .ok_or("woken")?;
    assert_eq!(
        events.get(woken_at + 1).map(|(_, e)| e.clone()),
        Some(format!("supervisor.preempt {i} {}", turn.attempt_id))
    );
    assert_eq!(
        events[woken_at + 1].0,
        events[woken_at].0 + 1,
        "the same commit"
    );
    let stops = store
        .supervision_stops("p1", context(&clock, 16 * 60_000 + 10))
        .await?;
    assert_eq!(
        stops
            .iter()
            .map(|s| (s.attempt_id.as_str(), s.reason))
            .collect::<Vec<_>>(),
        [(turn.attempt_id.as_str(), "preempted")]
    );
    // The host stops it (here: ended); the named integrity wake goes first, before the aged A.
    end(&path, &turn.attempt_id, "FAILED")?;
    let next = store
        .allocate_supervision("p1", context(&clock, 16 * 60_000 + 100))
        .await?
        .ok_or("allocated")?;
    assert_eq!(next.wake, i);
    let rearmed = rearms(&path)?;
    assert_eq!(
        (&rearmed[0]["reason"], &rearmed[0]["failures"]),
        (&json!("preempted"), &json!(0))
    );
    end(&path, &next.attempt_id, "SETTLED")?;
    // Then the aged A (other run), then W again; W's turn is protected now.
    let after = store
        .allocate_supervision("p1", context(&clock, 16 * 60_000 + 200))
        .await?
        .ok_or("allocated")?;
    assert_eq!(after.wake, a_wake);
    end(&path, &after.attempt_id, "SETTLED")?;
    let again = store
        .allocate_supervision("p1", context(&clock, 16 * 60_000 + 300))
        .await?
        .ok_or("allocated")?;
    assert_eq!(again.wake, w);
    integrity(&store, &clock, "R", "D", "two", 16 * 60_000 + 400).await?;
    assert_eq!(
        supervisor(&path, "R")?
            .iter()
            .filter(|(_, e)| e.starts_with("supervisor.preempt"))
            .count(),
        1,
        "a preempted wake's turn is not preempted again"
    );
    Ok(())
}

#[tokio::test]
async fn integrity_does_not_preempt_integrity_nor_another_runs_turn() -> R {
    // Decision 3: an integrity wake does not preempt an integrity wake's turn, nor a turn of another run.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    integrity(&store, &clock, "R", "D", "first", 0).await?;
    let turn = store
        .allocate_supervision("p1", context(&clock, 100))
        .await?
        .ok_or("allocated")?;
    integrity(&store, &clock, "R", "D", "second", 200).await?;
    integrity(&store, &clock, "S", "E", "other", 300).await?;
    end(&path, &turn.attempt_id, "SETTLED")?;
    let preempts: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM events WHERE kind = 'supervisor.preempt'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(preempts, 0);
    Ok(())
}

#[tokio::test]
async fn a_turn_past_its_limit_is_stopped_and_counts_as_a_failure() -> R {
    // Decision 3 (a turn's limit): a supervision turn in flight longer than 15 min is named for the host to stop
    // (turn_limit, recorded once); a PREPARED one is withdrawn in the store (its task CANCELLED, its notice settled,
    // its slot freed) and its wake rearmed as a failure.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let turn = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    assert!(
        store
            .supervision_stops("p1", context(&clock, 3000 + 14 * 60_000))
            .await?
            .is_empty()
    );
    let late = 3000 + 15 * 60_000 + 1;
    let stops = store.supervision_stops("p1", context(&clock, late)).await?;
    assert_eq!(
        stops
            .iter()
            .map(|s| (s.attempt_id.as_str(), s.reason, s.state.as_str()))
            .collect::<Vec<_>>(),
        [(turn.attempt_id.as_str(), "turn_limit", "PREPARED")]
    );
    store
        .supervision_stops("p1", context(&clock, late + 1))
        .await?;
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.turn_limit'"
        )?,
        json!(1)
    );
    assert!(store.withdraw_turn(&turn.attempt_id, t(late + 2)).await?);
    assert_eq!(
        value(
            &path,
            &format!(
                "SELECT json_array(a.state, t.state, (SELECT state FROM outbox WHERE json_extract(payload_json, '$.attempt_id') = a.attempt_id)) \
                 FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE a.attempt_id = '{}'",
                turn.attempt_id
            )
        )?,
        json!(["CANCELLED", "CANCELLED", "ACKED"])
    );
    store
        .allocate_supervision("p1", context(&clock, late + 3))
        .await?;
    let rearmed = rearms(&path)?;
    assert_eq!(
        (&rearmed[0]["reason"], &rearmed[0]["failures"]),
        (&json!("failure"), &json!(1))
    );
    Ok(())
}

/// R's state, blocked reasons and the supervisor's open claims (`reason source`).
fn blocked(path: &PathBuf) -> R<(String, Value, Vec<String>)> {
    let (state, reasons): (String, String) = Connection::open(path)?.query_row(
        "SELECT state, blocked_reasons_json FROM runs WHERE run_id = 'R'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT kind, json_extract(payload_json, '$.reason'), json_extract(payload_json, '$.source') FROM events \
         WHERE run_id = 'R' AND kind IN ('run.blocker_claimed', 'run.blocker_released') ORDER BY seq",
    )?;
    let mut open: Vec<String> = Vec::new();
    for row in s.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (kind, reason, source) = row?;
        let claim = format!("{reason} {source}");
        if kind == "run.blocker_claimed" {
            open.push(claim);
        } else {
            open.retain(|c| *c != claim);
        }
    }
    Ok((state, serde_json::from_str(&reasons)?, open))
}

fn unavailable(path: &PathBuf) -> R<Vec<Value>> {
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT kind, json_extract(payload_json, '$.reasons') FROM events WHERE run_id = 'R' \
         AND kind IN ('supervisor.unavailable', 'supervisor.available') ORDER BY seq",
    )?;
    let rows = s
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(kind, reasons)| {
            Ok(json!([
                kind,
                reasons
                    .map(|r| serde_json::from_str::<Value>(&r))
                    .transpose()?
            ]))
        })
        .collect()
}

#[tokio::test]
async fn a_run_whose_commander_is_unavailable_is_blocked_while_it_owes_a_decision() -> R {
    // M2-T08 done_when; docs/adr/ADR-025.md decision 5: the commander's binding BLOCKED makes it unavailable; with a
    // need_decision wake owed the run is BLOCKED by the supervisor's claims (COMMANDER_UNAVAILABLE, NEED_DECISION) and
    // nothing is allocated; the binding ACTIVE again, the claims are released, the run is back at work and the wake is
    // allocated. Unavailable with nothing owed blocks nothing.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH' WHERE run_id = 'R' AND role = 'commander';"
        ),
    )?;
    store.supervise("R", context(&clock, 0)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING", "nothing owed: not blocked");
    let w = wake(&store, &clock, "R", "D", "fp", 100).await?;
    assert_eq!(
        blocked(&path)?,
        (
            "BLOCKED".to_owned(),
            json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"]),
            vec![
                "COMMANDER_UNAVAILABLE supervisor".to_owned(),
                "NEED_DECISION supervisor".to_owned()
            ]
        )
    );
    assert_eq!(
        unavailable(&path)?,
        [json!(["supervisor.unavailable", ["binding_blocked"]])]
    );
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.blocked'"
        )?,
        json!(1)
    );
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3000))
            .await?
            .is_none()
    );
    exec(
        &path,
        "UPDATE role_bindings SET state = 'ACTIVE', blocked_reason = NULL WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(
        blocked(&path)?,
        ("RUNNING".to_owned(), json!([]), Vec::<String>::new())
    );
    assert_eq!(
        unavailable(&path)?,
        [
            json!(["supervisor.unavailable", ["binding_blocked"]]),
            json!(["supervisor.available", null])
        ]
    );
    let a = store
        .allocate_supervision("p1", context(&clock, 4100))
        .await?
        .ok_or("allocated once available")?;
    assert_eq!(a.wake, w);
    Ok(())
}

/// Staffing unblocks run R's commander binding (docs/adr/ADR-030.md decision 4): its agent's login recovered (a visible
/// transition the registry saw) and its session is fresh. A supervision turn's Auth failure blocks the binding
/// (decision 6, M2T15D-05), and only staffing ends that block.
async fn login_recovered(store: &Store, path: &PathBuf) -> R {
    let binding = value(
        path,
        "SELECT json_array(agent, role_epoch) FROM role_bindings WHERE run_id = 'R' AND role = 'commander'",
    )?;
    assert!(
        store
            .staff(crate::persistence::StaffChange {
                run_id: "R".to_owned(),
                role: "commander".to_owned(),
                role_epoch: binding[1].as_i64().ok_or("an epoch")?,
                agent: binding[0].as_str().ok_or("an agent")?.to_owned(),
                write: crate::persistence::StaffWrite::Unblock,
            })
            .await?,
        "the commander binding was not blocked"
    );
    Ok(())
}

/// Fail the wake's turns until it has `n` failures, each allocated after the previous backoff; the time after.
async fn fail_turns(
    store: &Store,
    clock: &TestClock,
    n: usize,
    mut ms: u64,
    class: crate::retry::FailureClass,
) -> R<u64> {
    for i in 0..n {
        let a = store
            .allocate_supervision("p1", context(clock, ms))
            .await?
            .ok_or(format!("failure {i}: allocated"))?;
        run_turn(store, clock, &a.attempt_id, ms, false, class).await?;
        ms += 301_000;
    }
    Ok(ms)
}

#[tokio::test]
async fn a_wake_failing_up_to_its_cap_blocks_its_run_until_a_probe_of_it_settles() -> R {
    // M2T08D-950, -1054 (decisions 3 and 5): MAX_RETRIES failures of one wake under the current epoch make the
    // Commander unavailable: the run is BLOCKED, no ordinary allocation; past the cooldown one probe is allocated, to
    // the capped wake, on the BLOCKED run; once it settles the supervisor's claims are released and the run works.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let mut ms = fail_turns(&store, &clock, 8, 3000, TRANSIENT).await?;
    // The eighth failure's rearm, then the step that judges it.
    assert!(
        store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .is_none()
    );
    store.supervise("R", context(&clock, ms)).await?;
    assert_eq!(
        blocked(&path)?.1,
        json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"])
    );
    assert_eq!(
        unavailable(&path)?,
        [json!(["supervisor.unavailable", ["failures_capped"]])]
    );
    // Within the cooldown: no probe.
    assert!(
        store
            .allocate_supervision("p1", context(&clock, ms + 1000))
            .await?
            .is_none()
    );
    ms += 300_000;
    let probe = store
        .allocate_supervision("p1", context(&clock, ms))
        .await?
        .ok_or("the probe")?;
    assert_eq!(probe.wake, w);
    assert_eq!(
        blocked(&path)?.0,
        "BLOCKED",
        "the probe runs on the BLOCKED run"
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_extract(payload_json, '$.wake') FROM events WHERE kind = 'supervisor.probe'"
        )?,
        json!(w)
    );
    run_turn(&store, &clock, &probe.attempt_id, ms, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, ms + 1000)).await?;
    assert_eq!(
        blocked(&path)?,
        ("RUNNING".to_owned(), json!([]), Vec::<String>::new())
    );
    Ok(())
}

#[tokio::test]
async fn failures_of_an_earlier_epoch_and_an_auth_failure_are_judged_by_the_current_commander() -> R
{
    // M2T08D-1054a (decision 5): a handover to a new Commander epoch leaves its failures behind: available at once; an
    // Auth failure of a turn makes it unavailable at once (reason auth).
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let ms = fail_turns(&store, &clock, 8, 3000, TRANSIENT).await?;
    store
        .allocate_supervision("p1", context(&clock, ms))
        .await?;
    store.supervise("R", context(&clock, ms)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    exec(
        &path,
        "UPDATE role_bindings SET role_epoch = 2 WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", context(&clock, ms + 1000)).await?;
    assert_eq!(
        blocked(&path)?.0,
        "RUNNING",
        "the new epoch has no failures"
    );
    let a = store
        .allocate_supervision("p1", context(&clock, ms + 2000))
        .await?
        .ok_or("allocated at the new epoch")?;
    run_turn(
        &store,
        &clock,
        &a.attempt_id,
        ms + 2000,
        false,
        crate::retry::FailureClass::Auth,
    )
    .await?;
    store
        .allocate_supervision("p1", context(&clock, ms + 3000))
        .await?;
    store.supervise("R", context(&clock, ms + 3000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    // The turn's Auth failure blocked the commander binding too (docs/adr/ADR-030.md decision 6, M2T15D-05).
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!([
            "supervisor.unavailable",
            ["binding_blocked", "auth"]
        ]))
    );
    Ok(())
}

/// A Commander decision for R answering `wake` (its causation), with the envelope `revision` and `epoch`.
fn decision(
    id: &str,
    wake: &str,
    revision: u64,
    epoch: u64,
    payload: Value,
) -> R<crate::decision::Proposal> {
    let message: crate::protocol::Message = serde_json::from_value(json!({
        "schema_version": "1.0", "message_id": id, "run_id": "R", "task_id": "-", "attempt_id": "-",
        "sender_role": "commander", "recipient_role": "runtime", "role_epoch": epoch, "correlation_id": "c",
        "causation_id": wake, "idempotency_key": format!("k-{id}"), "expected_revision": revision,
        "spec_sha256": format!("{:064}", 3), "candidate_id": null, "kind": "decision", "payload": payload
    }))?;
    Ok(crate::decision::Proposal::from_message(&message)?)
}

fn assumption() -> Value {
    json!({"kind": "record_assumption", "statement": "s", "basis": "b"})
}

fn retriggers(path: &PathBuf) -> R<Vec<Value>> {
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT json_object('decision_id', json_extract(payload_json, '$.decision_id'), 'reason', \
         json_extract(payload_json, '$.reason'), 'base_fingerprint', json_extract(payload_json, '$.base_fingerprint'), \
         'task_ids', json(json_extract(payload_json, '$.task_ids')), 'own_mistake', CASE json_extract(payload_json, '$.own_mistake') WHEN 1 THEN json('true') ELSE json('false') END, \
         'n', json_extract(payload_json, '$.n')) FROM events WHERE kind = 'supervisor.retrigger' ORDER BY seq",
    )?;
    let rows = s
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.iter().map(|r| Ok(serde_json::from_str(r)?)).collect()
}

#[tokio::test]
async fn a_decision_on_a_changed_task_is_stale_and_retriggered_once_with_the_new_revision() -> R {
    // REQ-021 behaviour 6, docs/adr/ADR-025.md decision 6 (the task-snapshot fence): the wake's turn was shown D at
    // revision 4; D moves to 5 before the answer; the answer, at the run's current revision and the Commander's
    // epoch, is REJECTED STALE_REVISION with exactly one supervisor.retrigger naming D; the re-trigger fires after
    // the debounce, its turn is shown D at 5, and its answer is APPLIED.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let first_turn = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    exec(&path, "UPDATE tasks SET revision = 5 WHERE task_id = 'D';")?;
    let first = store
        .decide(
            decision("d1", &w, 1, 1, assumption())?,
            context(&clock, 3100),
        )
        .await?;
    assert!(
        matches!(
            &first,
            crate::persistence::Decided::Rejected {
                reason: crate::protocol::RejectionReason::StaleRevision,
                ..
            }
        ),
        "{first:?}"
    );
    assert_eq!(
        retriggers(&path)?,
        [
            json!({"decision_id": "d1", "reason": "STALE_REVISION", "base_fingerprint": "fp", "task_ids": ["D"],
                "own_mistake": false, "n": 0})
        ]
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_array(json_extract(payload_json, '$.causation_id'), json_extract(payload_json, '$.decided_at') IS NOT NULL) FROM events WHERE kind = 'decision.rejected'"
        )?,
        json!([w, 1])
    );
    let fired = store.supervise("R", context(&clock, 5200)).await?.fired;
    let [again] = fired.as_slice() else {
        return Err(format!("{fired:?}").into());
    };
    assert_eq!(again.fingerprint, "fp#retrigger");
    // The stale answer's turn completed: its wake is answered; the re-trigger carries it on.
    end(&path, &first_turn.attempt_id, "SETTLED")?;
    let turn = store
        .allocate_supervision("p1", context(&clock, 5300))
        .await?
        .ok_or("the re-trigger allocated")?;
    assert_eq!(turn.wake, again.trigger_id);
    // Its subject is D, read from the retrigger's task_ids, and D's acceptance is in its context's scope
    // (docs/adr/ADR-026.md decisions 3 and 11, M2T09D-200).
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == turn.attempt_id)
        .ok_or("no dispatch notice for the re-trigger's turn")?;
    let s = notice
        .assignment
        .supervision
        .as_ref()
        .ok_or("no supervision input")?;
    assert_eq!(s.subject, [("task_id".to_owned(), "D".to_owned())]);
    let facts = notice
        .assignment
        .context
        .as_ref()
        .ok_or("no context facts")?;
    assert!(
        facts
            .scope
            .iter()
            .any(|l| l.contains("D") && l.contains("revision 5")),
        "{:?}",
        facts.scope
    );
    assert_eq!(
        value(
            &path,
            &format!(
                "SELECT json_extract(payload_json, '$.snapshots') FROM events WHERE kind = 'supervisor.allocated' AND json_extract(payload_json, '$.wake') = '{}'",
                turn.wake
            )
        )?,
        json!({"D": 5})
    );
    let second = store
        .decide(
            decision("d2", &turn.wake, 1, 1, assumption())?,
            context(&clock, 5400),
        )
        .await?;
    assert!(
        matches!(second, crate::persistence::Decided::Applied { .. }),
        "{second:?}"
    );
    assert_eq!(retriggers(&path)?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn only_stale_revisions_and_epochs_retrigger_and_a_commanders_own_mistake_is_backed_off() -> R
{
    // Decision 6: STALE_ROLE_EPOCH re-triggers; SPEC_MISMATCH does not. Envelope values that differ from what the
    // turn was given are the Commander's own mistake: n counts them in a row, the re-triggered wake is allocated only
    // from its woken time + retry::bound(n - 1); an APPLIED decision sets n back to 0.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    // Not what it was given: revision 0 (it was given 1).
    store
        .decide(
            decision("d1", &w, 0, 1, assumption())?,
            context(&clock, 3100),
        )
        .await?;
    // A wrong epoch.
    store
        .decide(
            decision("d2", &w, 1, 7, assumption())?,
            context(&clock, 3200),
        )
        .await?;
    // A wrong specification: no re-trigger.
    let mut wrong = decision("d3", &w, 1, 1, assumption())?;
    wrong.spec_sha256 = format!("{:064}", 9);
    store.decide(wrong, context(&clock, 3300)).await?;
    let seen: Vec<(Value, Value, Value)> = retriggers(&path)?
        .into_iter()
        .map(|r| {
            (
                r["reason"].clone(),
                r["own_mistake"].clone(),
                r["n"].clone(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (json!("STALE_REVISION"), json!(true), json!(1)),
            (json!("STALE_ROLE_EPOCH"), json!(true), json!(2))
        ]
    );
    // The re-trigger (both join one trigger: the later backoff, n = 2: 4 s from its woken time).
    end(&path, &a.attempt_id, "SETTLED")?;
    let fired = store.supervise("R", context(&clock, 5300)).await?.fired;
    assert_eq!(fired.len(), 1);
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 5300 + 3999))
            .await?
            .is_none()
    );
    let turn = store
        .allocate_supervision("p1", context(&clock, 5300 + 4000))
        .await?
        .ok_or("allocated after the backoff")?;
    let applied = store
        .decide(
            decision("d4", &turn.wake, 1, 1, assumption())?,
            context(&clock, 9400),
        )
        .await?;
    assert!(
        matches!(applied, crate::persistence::Decided::Applied { .. }),
        "{applied:?}"
    );
    store
        .decide(
            decision("d5", &turn.wake, 0, 1, assumption())?,
            context(&clock, 9500),
        )
        .await?;
    assert_eq!(
        retriggers(&path)?.last().map(|r| r["n"].clone()),
        Some(json!(1))
    );
    Ok(())
}

#[tokio::test]
async fn a_decision_id_seen_again_is_replayed_or_a_key_reuse() -> R {
    // Decision 6: the same decision id with the same content is a replay (nothing written again); with other content a
    // key reuse (nothing written); neither is an integrity violation.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let first = store
        .decide(
            decision("d1", &w, 1, 1, assumption())?,
            context(&clock, 3100),
        )
        .await?;
    assert!(
        matches!(first, crate::persistence::Decided::Applied { .. }),
        "{first:?}"
    );
    let events = value(&path, "SELECT count(*) FROM events")?;
    let again = store
        .decide(
            decision("d1", &w, 1, 1, assumption())?,
            context(&clock, 3200),
        )
        .await?;
    assert_eq!(
        again,
        crate::persistence::Decided::Replayed {
            state: "APPLIED".to_owned()
        }
    );
    let other = store
        .decide(
            decision(
                "d1",
                &w,
                1,
                1,
                json!({"kind": "record_assumption", "statement": "other", "basis": "b"}),
            )?,
            context(&clock, 3300),
        )
        .await?;
    assert_eq!(other, crate::persistence::Decided::KeyReuse);
    assert_eq!(value(&path, "SELECT count(*) FROM events")?, events);
    Ok(())
}

/// sha256 of `text`, lower-case hex.
fn sha256(text: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The nonce turn `attempt`'s dispatch notice carries.
fn nonce_of(path: &PathBuf, attempt: &str) -> R<String> {
    Ok(Connection::open(path)?.query_row(
        "SELECT json_extract(payload_json, '$.nonce') FROM outbox WHERE json_extract(payload_json, '$.attempt_id') = ?1",
        [attempt],
        |r| r.get(0),
    )?)
}

/// One line of the file bridge: `message` wrapped with `nonce`.
fn line(nonce: &str, message: Value) -> String {
    json!({"nonce": nonce, "message": message}).to_string()
}

/// A Commander message of R's turn `attempt` answering `wake`.
fn output(id: &str, kind: &str, wake: &str, attempt: &str, revision: u64, payload: Value) -> Value {
    json!({
        "schema_version": "1.0", "message_id": id, "run_id": "R", "task_id": "-", "attempt_id": attempt,
        "sender_role": "commander", "recipient_role": "runtime", "role_epoch": 1, "correlation_id": "c",
        "causation_id": wake, "idempotency_key": format!("k-{id}"), "expected_revision": revision,
        "spec_sha256": format!("{:064}", 3), "candidate_id": null, "kind": kind, "payload": payload
    })
}

/// Run turn `attempt` to its end with `lines` in its file bridge: OBSERVED with them, then SETTLED or FAILED.
async fn bridged_turn(
    store: &Store,
    clock: &TestClock,
    attempt: &str,
    ms: u64,
    success: bool,
    lines: &[String],
) -> R {
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no dispatch notice for the turn")?;
    clock.set(ms);
    assert!(store.runner_received(notice, t(ms)).await?);
    assert!(
        store
            .runner_running(
                attempt,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    assert!(
        store
            .runner_effect(
                attempt,
                &format!("{attempt}/work"),
                crate::reconcile::EffectState::Started,
                crate::reconcile::EffectState::Observed,
                json!({"success": success, "detail": "turn", "messages": lines}),
            )
            .await?
    );
    assert!(
        store
            .runner_finished(
                attempt,
                crate::persistence::Ending {
                    success,
                    detail: "turn".to_owned(),
                    class: TRANSIENT,
                    at: t(ms + 500),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    Ok(())
}

fn ends(path: &PathBuf) -> R<Vec<(String, String)>> {
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT json_extract(payload_json, '$.output_id'), CASE kind WHEN 'supervisor.output_disposed' \
         THEN json_extract(payload_json, '$.outcome') || coalesce(':' || json_extract(payload_json, '$.reason'), '') \
         ELSE kind END FROM events WHERE json_extract(payload_json, '$.output_id') IS NOT NULL \
         AND kind IN ('supervisor.output_disposed', 'decision.applied', 'decision.rejected') ORDER BY seq",
    )?;
    let rows = s
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[tokio::test]
async fn a_turn_has_a_nonce_and_its_outputs_are_recorded_only_when_it_succeeds() -> R {
    // docs/adr/ADR-025.md decision 8 (-100, -258, -266): the dispatch notice carries the turn's nonce, the allocation
    // only its sha256; a turn that succeeds has each line of its bridge recorded as supervisor.output in the
    // transaction of its OBSERVED work (not repeated in that event's detail); a failed turn's lines are discarded.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    assert_eq!(nonce.len(), 64, "{nonce}");
    assert_eq!(
        value(
            &path,
            "SELECT json_extract(payload_json, '$.nonce_sha256') FROM events WHERE kind = 'supervisor.allocated'"
        )?,
        json!(sha256(&nonce))
    );
    let lines = [
        line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        ),
        line(
            &nonce,
            output("m2", "decision", &w, &a.attempt_id, 1, assumption()),
        ),
    ];
    bridged_turn(&store, &clock, &a.attempt_id, 3000, true, &lines).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(json_extract(payload_json, '$.output_id')) FROM events WHERE kind = 'supervisor.output'"
        )?,
        json!([
            format!("{}/output/0", a.attempt_id),
            format!("{}/output/1", a.attempt_id)
        ])
    );
    assert_eq!(
        value(
            &path,
            &format!(
                "SELECT json_extract(payload_json, '$.detail.messages') IS NULL FROM events WHERE kind = 'effect.observed' AND json_extract(payload_json, '$.attempt_id') = '{}'",
                a.attempt_id
            )
        )?,
        json!(1)
    );
    // A failed turn: its lines discarded.
    let w2 = wake(&store, &clock, "R", "D", "fp2", 4000).await?;
    let b = store
        .allocate_supervision("p1", context(&clock, 6100))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &b.attempt_id)?;
    bridged_turn(
        &store,
        &clock,
        &b.attempt_id,
        6100,
        false,
        &[line(
            &nonce,
            output("m1", "decision", &w2, &b.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.output'"
        )?,
        json!(2)
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_extract(payload_json, '$.count') FROM events WHERE kind = 'supervisor.output_discarded'"
        )?,
        json!(1)
    );
    Ok(())
}

#[tokio::test]
async fn each_output_of_a_turn_ends_exactly_once() -> R {
    // Decision 8 (-109, -150, -206, -263a): the supervisor's step disposes of each recorded output once, in order: a
    // decision through decide in the output's transaction (its decision event names the output), the same message again
    // a replay, its id with other content a key reuse, another kind deferred, a wrong nonce or causation invalid, a
    // request for a person past decide's fences (at the revision the applied m1 left) unsupported with NEED_DECISION
    // claimed for it (commander:<decision id>), its decisions row PROPOSED, the same request again a replay (v13,
    // M2T08R-02); a later step writes nothing more.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    let at = a.attempt_id.as_str();
    let ask = json!({"kind": "request_user_decision", "question_id": "q1", "question": "which?", "requires_user": true});
    let lines = [
        line(&nonce, output("m1", "decision", &w, at, 1, assumption())),
        line(&nonce, output("m1", "decision", &w, at, 1, assumption())),
        line(
            &nonce,
            output(
                "m1",
                "decision",
                &w,
                at,
                1,
                json!({"kind": "record_assumption", "statement": "x", "basis": "y"}),
            ),
        ),
        line(
            &nonce,
            output("m2", "steer", &w, at, 1, json!({"text": "go on"})),
        ),
        line(
            "not-the-nonce",
            output("m3", "decision", &w, at, 1, assumption()),
        ),
        line(
            &nonce,
            output("m4", "decision", "another-wake", at, 1, assumption()),
        ),
        "not json".to_owned(),
        line(&nonce, output("m5", "decision", &w, at, 2, ask.clone())),
        line(&nonce, output("m5", "decision", &w, at, 2, ask)),
    ];
    bridged_turn(&store, &clock, at, 3000, true, &lines).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    let o = |n: usize| format!("{at}/output/{n}");
    assert_eq!(
        ends(&path)?,
        [
            (o(0), "decision.applied".to_owned()),
            (o(1), "replay".to_owned()),
            (o(2), "invalid:KEY_REUSE".to_owned()),
            (o(3), "deferred".to_owned()),
            (o(4), "invalid:NONCE".to_owned()),
            (o(5), "invalid:CAUSATION".to_owned()),
            (o(6), "invalid:FORMAT".to_owned()),
            (o(7), "unsupported".to_owned()),
            (o(8), "replay".to_owned()),
        ]
    );
    assert_eq!(
        value(
            &path,
            &format!("SELECT state FROM decisions WHERE decision_id = '{at}/m5'")
        )?,
        json!("PROPOSED")
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_extract(payload_json, '$.decision_id') FROM events WHERE kind = 'decision.applied'"
        )?,
        json!(format!("{at}/m1"))
    );
    assert_eq!(
        blocked(&path)?,
        (
            "BLOCKED".to_owned(),
            json!(["NEED_DECISION"]),
            vec![format!("NEED_DECISION commander:{at}/m5")]
        )
    );
    let count = value(&path, "SELECT count(*) FROM events")?;
    store.supervise("R", context(&clock, 5000)).await?;
    assert_eq!(value(&path, "SELECT count(*) FROM events")?, count);
    Ok(())
}

#[tokio::test]
async fn a_turns_plan_is_applied_with_its_decision_and_an_invalid_one_is_disposed_of_as_plan() -> R
{
    // docs/adr/ADR-031.md decision 2 (Q2 (a)), 测试计划 "create_tasks": a turn's create_tasks is applied with its
    // decision, its tasks in, the run's revision moved once, so the turn's next decision at that revision plus one is
    // applied too (M2T13D-51); a plan with a cycle, a missing dependency, a duplicate id or a requirement outside the
    // run's specification ends invalid PLAN with its code (null for the last) and leaves no decisions row; one with a
    // score out of range ends invalid PAYLOAD, before any plan check.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    exec(
        &path,
        "INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-1', 's3', 'one', 1);",
    )?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    let at = a.attempt_id.as_str();
    let task = |id: &str, depends_on: &[&str], requirements: &[&str]| {
        json!({"task_id": id, "title": id, "role": "developer", "writer": true, "depends_on": depends_on,
            "requirement_ids": requirements})
    };
    let plan = |tasks: Value| json!({"kind": "create_tasks", "plan": {"tasks": tasks}});
    let lines = [
        line(
            &nonce,
            output(
                "m1",
                "decision",
                &w,
                at,
                1,
                plan(json!([
                    task("P1", &[], &["REQ-1"]),
                    task("P2", &["P1"], &["REQ-1"])
                ])),
            ),
        ),
        line(&nonce, output("m2", "decision", &w, at, 2, assumption())),
        line(
            &nonce,
            output(
                "m3",
                "decision",
                &w,
                at,
                3,
                plan(json!([task("Q1", &["Q2"], &[]), task("Q2", &["Q1"], &[])])),
            ),
        ),
        line(
            &nonce,
            output(
                "m4",
                "decision",
                &w,
                at,
                3,
                plan(json!([task("Q1", &["Q9"], &[])])),
            ),
        ),
        line(
            &nonce,
            output(
                "m5",
                "decision",
                &w,
                at,
                3,
                plan(json!([task("D", &[], &[])])),
            ),
        ),
        line(
            &nonce,
            output(
                "m6",
                "decision",
                &w,
                at,
                3,
                plan(json!([task("Q1", &[], &["REQ-9"])])),
            ),
        ),
        // A score out of range: the message's payload is not a DecisionPayload (its PlanProposal bounds the scores),
        // so it never gets to the plan's check.
        line(
            &nonce,
            output(
                "m7",
                "decision",
                &w,
                at,
                3,
                plan(
                    json!([{"task_id": "Q1", "title": "Q1", "role": "developer", "writer": true,
                    "depends_on": [], "requirement_ids": [], "user_value": 7}]),
                ),
            ),
        ),
    ];
    bridged_turn(&store, &clock, at, 3000, true, &lines).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    let o = |n: usize| format!("{at}/output/{n}");
    assert_eq!(
        ends(&path)?,
        [
            (o(0), "decision.applied".to_owned()),
            (o(1), "decision.applied".to_owned()),
            (o(2), "invalid:PLAN".to_owned()),
            (o(3), "invalid:PLAN".to_owned()),
            (o(4), "invalid:PLAN".to_owned()),
            (o(5), "invalid:PLAN".to_owned()),
            (o(6), "invalid:PAYLOAD".to_owned()),
        ]
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(c) FROM (SELECT json_extract(payload_json, '$.code') AS c FROM events \
             WHERE kind = 'supervisor.output_disposed' ORDER BY seq)"
        )?,
        json!([
            "DAG_CYCLE",
            "DAG_MISSING_DEPENDENCY",
            "DAG_DUPLICATE_TASK",
            null,
            null
        ])
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(d) FROM (SELECT decision_id || ':' || state AS d FROM decisions ORDER BY rowid)"
        )?,
        json!([format!("{at}/m1:APPLIED"), format!("{at}/m2:APPLIED")])
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(t) FROM (SELECT task_id || ':' || state AS t FROM tasks WHERE run_id = 'R' \
             AND role <> 'commander' ORDER BY created_seq)"
        )?,
        json!(["D:RUNNING", "P1:READY", "P2:PENDING"])
    );
    assert_eq!(
        value(&path, "SELECT revision FROM runs WHERE run_id = 'R'")?,
        json!(3)
    );
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'plan.imported'"
        )?,
        json!(1)
    );
    Ok(())
}

#[tokio::test]
async fn outputs_wait_while_their_run_is_paused_and_are_superseded_when_it_is_cancelled() -> R {
    // Decision 6 (non-working states): a paused run's outputs are not disposed of; a cancelled run's are superseded.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    bridged_turn(
        &store,
        &clock,
        &a.attempt_id,
        3000,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    exec(
        &path,
        "UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING' WHERE run_id = 'R';",
    )?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert!(ends(&path)?.is_empty());
    exec(
        &path,
        "UPDATE runs SET state = 'CANCEL_REQUESTED' WHERE run_id = 'R';",
    )?;
    store.supervise("R", context(&clock, 5000)).await?;
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "superseded".to_owned()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_turns_assignment_carries_its_wake_its_nonce_and_a_bounded_summary() -> R {
    // Decision 7 (-05, -110, -262, -852): a supervision turn's dispatch gives the executor what the Commander is shown:
    // the one wake it answers (its events, most severe first, at most 50, each payload bounded), the revisions of its
    // tasks and the run and the Commander's epoch it is to name, the run's specification and candidate, the other wakes
    // still owed (id and fingerprint only), the roles' bindings, the run's recent rejected answers, and the turn's
    // nonce.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    store
        .commit(Commit {
            events: (0..60)
                .map(|i| NewEvent {
                    intent: Intent::Progress,
                    project_id: "p1".to_owned(),
                    event_id: format!("nd/{i}"),
                    run_id: Some("R".to_owned()),
                    kind: crate::kinds::ProducedEventKind::NeedDecision,
                    payload: json!({"task_id": "D", "fingerprint": "fp", "n": i, "detail": "x".repeat(10_000)}),
                })
                .collect(),
            ..Commit::default()
        })
        .await?;
    let w = store.supervise("R", context(&clock, 2000)).await?.fired[0]
        .trigger_id
        .clone();
    let other = wake(&store, &clock, "R", "D", "other", 2100).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 4200))
        .await?
        .ok_or("allocated")?;
    assert_eq!(a.wake, w);
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == a.attempt_id)
        .ok_or("no dispatch notice")?;
    let s = notice
        .assignment
        .supervision
        .ok_or("no supervision input")?;
    assert_eq!(s.wake, w);
    assert_eq!(s.nonce, nonce_of(&path, &a.attempt_id)?);
    assert_eq!((s.run_revision, s.role_epoch), (1, 1));
    let summary = &s.summary;
    assert_eq!(summary["wake"]["id"], json!(w));
    assert_eq!(summary["snapshots"], json!({"D": 4}));
    assert_eq!(summary["run"]["spec_sha256"], json!(format!("{:064}", 3)));
    let events = summary["events"].as_array().ok_or("events")?;
    assert_eq!(events.len(), 50);
    assert_eq!(summary["events_total"], json!(60));
    // Each payload whole: the context packer bounds what goes in, with a summary and a reference for the rest
    // (docs/adr/ADR-026.md decision 11; until M2-T09 each was cut to 2 000 bytes).
    assert!(
        events
            .iter()
            .all(|e| e["payload"]["detail"].as_str().map(str::len) == Some(10_000)),
        "whole payloads"
    );
    // Its wake's subject and the facts its context is packed from (docs/adr/ADR-026.md decisions 3 and 11).
    assert!(
        s.subject.contains(&("task_id".to_owned(), "D".to_owned())),
        "{:?}",
        s.subject
    );
    let facts = notice
        .assignment
        .context
        .as_ref()
        .ok_or("no context facts")?;
    assert!(facts.question.as_deref().is_some_and(|q| q.contains(&w)));
    assert!(
        facts
            .header
            .contains(&("nonce".to_owned(), s.nonce.clone()))
    );
    assert_eq!(facts.spec, Some((format!("{:064}", 3), 3)));
    assert!(
        facts
            .scope
            .iter()
            .any(|l| l.contains("D") && l.contains("revision 4")),
        "{:?}",
        facts.scope
    );
    let event_entries: Vec<&crate::context::Entry> = facts
        .entries
        .iter()
        .filter(|e| e.path.starts_with("events/"))
        .collect();
    assert_eq!(event_entries.len(), 50);
    assert!(
        event_entries
            .iter()
            .all(|e| e.summary.is_some() && e.causal == 2),
        "every event names D, the subject"
    );
    assert_eq!(
        summary["other_wakes"],
        json!([{"id": other, "fingerprint": "other", "severity": "high"}])
    );
    let roles: Vec<&str> = summary["roles"]
        .as_array()
        .ok_or("roles")?
        .iter()
        .filter_map(|r| r["role"].as_str())
        .collect();
    assert_eq!(roles, ["commander", "developer"]);
    assert!(summary["recent_rejections"].is_array());
    // A work task's assignment has none.
    let work = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .all(|d| d.attempt_id == a.attempt_id || d.assignment.supervision.is_none());
    assert!(work);
    Ok(())
}

fn deferred(path: &PathBuf) -> R<Vec<String>> {
    let conn = Connection::open(path)?;
    let mut s = conn.prepare(
        "SELECT json_extract(payload_json, '$.reason') FROM events WHERE kind = 'supervisor.deferred' ORDER BY seq",
    )?;
    let rows = s
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[tokio::test]
async fn a_commander_with_no_session_is_deferred_once_then_unavailable_past_the_limit() -> R {
    // Decision 3 ("not active yet"): an owed wake whose Commander has no session waits, with one
    // supervisor.deferred{NO_SESSION}; past DEFER_LIMIT (30 min) still so, the Commander is unavailable (inactive) and
    // the run BLOCKED; once it has its session it is available and the wake allocated.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} UPDATE role_bindings SET session_id = NULL WHERE run_id = 'R' AND role = 'commander';"
        ),
    )?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 3000))
            .await?
            .is_none()
    );
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 4000))
            .await?
            .is_none()
    );
    assert_eq!(deferred(&path)?, ["NO_SESSION"]);
    store
        .supervise("R", context(&clock, 3000 + 29 * 60_000))
        .await?;
    assert_eq!(blocked(&path)?.0, "RUNNING", "within the limit");
    store
        .supervise("R", context(&clock, 3000 + 30 * 60_000 + 1))
        .await?;
    assert_eq!(
        blocked(&path)?.1,
        json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"])
    );
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!(["supervisor.unavailable", ["inactive"]]))
    );
    exec(
        &path,
        "UPDATE role_bindings SET session_id = 'sc' WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store
        .supervise("R", context(&clock, 31 * 60_000 + 5000))
        .await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    let a = store
        .allocate_supervision("p1", context(&clock, 31 * 60_000 + 6000))
        .await?
        .ok_or("allocated")?;
    assert_eq!(a.wake, w);
    Ok(())
}

#[tokio::test]
async fn a_turn_on_a_reader_slot_waits_while_work_holds_them_all() -> R {
    // Decision 3: with reserve_supervisor_slot = false, an owed wake waits while work holds every reader slot, with
    // one supervisor.deferred{NO_SLOT}.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
               ('W1', 'R', 's3', 'RUNNING', 2, 'developer', 0, 5), ('W2', 'R', 's3', 'RUNNING', 2, 'developer', 0, 6);
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
               ('AW1', 'W1', 'RUNNING', 1, 1, 1), ('AW2', 'W2', 'RUNNING', 1, 1, 1);
             INSERT INTO leases(project_id, kind, attempt_id, epoch, expires_at) VALUES
               ('p1', 'reader-1', 'AW1', 1, '2100-01-01T00:00:00Z'), ('p1', 'reader-2', 'AW2', 1, '2100-01-01T00:00:00Z');"
        ),
    )?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let readers = |ms| Context {
        reserve_supervisor_slot: Some(false),
        ..context(&clock, ms)
    };
    assert!(
        store
            .allocate_supervision("p1", readers(3000))
            .await?
            .is_none()
    );
    assert!(
        store
            .allocate_supervision("p1", readers(4000))
            .await?
            .is_none()
    );
    assert_eq!(deferred(&path)?, ["NO_SLOT"]);
    Ok(())
}

#[tokio::test]
async fn a_commander_session_is_given_its_own_directory_outside_the_project_once() -> R {
    // M2T08D-551, -652, -955, -1057 (decision 3): with the host's base directory for Commanders, the first turn of a
    // Commander session records commander.workdir{session_id, path}: <base>/<project digest>/<session>; its later turns
    // use the recorded path (no second record) and are told it.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let base = dir.path().join("state/hoh/commander");
    let with_base = |ms| Context {
        commander_dir: Some(base.clone()),
        ..context(&clock, ms)
    };
    wake(&store, &clock, "R", "D", "f1", 0).await?;
    let a = store
        .allocate_supervision("p1", with_base(3000))
        .await?
        .ok_or("allocated")?;
    end(&path, &a.attempt_id, "SETTLED")?;
    wake(&store, &clock, "R", "D", "f2", 4000).await?;
    let b = store
        .allocate_supervision("p1", with_base(7000))
        .await?
        .ok_or("allocated")?;
    let recorded = value(
        &path,
        "SELECT json_group_array(json_object('session', json_extract(payload_json, '$.session_id'), 'path', \
         json_extract(payload_json, '$.path'))) FROM events WHERE kind = 'commander.workdir'",
    )?;
    let digest = &sha256("p1")[..16];
    let expected = base.join(digest).join("sc").display().to_string();
    assert_eq!(recorded, json!([{"session": "sc", "path": expected}]));
    let told = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == b.attempt_id)
        .and_then(|d| d.assignment.supervision)
        .and_then(|s| s.workdir);
    assert_eq!(told.as_deref(), Some(expected.as_str()));
    Ok(())
}

#[tokio::test]
async fn a_commander_whose_agent_the_registry_finds_unavailable_waits_for_a_newer_look() -> R {
    // Decision 5 (-306, -355): the registry's last look at the Commander's agent finding it unavailable (or not logged
    // in) makes the Commander unavailable, the look's identity recorded with the agent it is of (v16, M2T08R-200); a host that has not looked yet leaves it so;
    // only a later look (by its identity, host epoch first) finding it available ends it.
    use crate::decision::Observation;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let seen = |ms, looks: Vec<(&str, Observation)>| Context {
        observations: Some(looks.into_iter().map(|(a, o)| (a.to_owned(), o)).collect()),
        ..context(&clock, ms)
    };
    let look = |epoch, n, available, logged_in| Observation {
        host_epoch: epoch,
        n,
        available,
        logged_in,
        verified: false,
    };
    store
        .supervise("R", seen(3000, vec![("codex", look(1, 4, true, false))]))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    assert_eq!(
        value(
            &path,
            "SELECT json_object('reasons', json(json_extract(payload_json, '$.reasons')), 'observation', json(json_extract(payload_json, '$.observation'))) FROM events WHERE kind = 'supervisor.unavailable'"
        )?,
        json!({"reasons": ["login_missing"], "observation": {"agent": "codex", "host_epoch": 1, "n": 4}})
    );
    // A new host that has not looked yet: still unavailable.
    store.supervise("R", seen(4000, vec![])).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    // The same look again: still.
    store
        .supervise("R", seen(5000, vec![("codex", look(1, 4, true, true))]))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    // A later look (the new host's first) finding it available and logged in: available.
    store
        .supervise("R", seen(6000, vec![("codex", look(2, 1, true, true))]))
        .await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    Ok(())
}

// Implementation review round 1 (docs/adr/ADR-025.md v13: one verdict per step, before firing).

#[tokio::test]
async fn a_probe_in_flight_keeps_its_run_blocked_until_it_settles() -> R {
    // M2T08R-01, -50 (decisions 3 and 5, v13): the capped wake whose probe turn is in flight is still capped and
    // still owed a decision: a step during the probe keeps the supervisor's claims, the run BLOCKED at its revision,
    // and records no availability; only the probe's SETTLED releases them.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let mut ms = fail_turns(&store, &clock, 8, 3000, TRANSIENT).await?;
    store
        .allocate_supervision("p1", context(&clock, ms))
        .await?;
    store.supervise("R", context(&clock, ms)).await?;
    let before = run_state(&path, "R")?;
    assert_eq!(before.0, "BLOCKED");
    ms += 300_000;
    let probe = store
        .allocate_supervision("p1", context(&clock, ms))
        .await?
        .ok_or("the probe")?;
    store.supervise("R", context(&clock, ms + 100)).await?;
    assert_eq!(run_state(&path, "R")?, before, "a step during the probe");
    assert_eq!(
        unavailable(&path)?,
        [json!(["supervisor.unavailable", ["failures_capped"]])]
    );
    run_turn(&store, &clock, &probe.attempt_id, ms + 200, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, ms + 1000)).await?;
    assert_eq!(
        blocked(&path)?,
        ("RUNNING".to_owned(), json!([]), Vec::<String>::new())
    );
    Ok(())
}

#[tokio::test]
async fn an_auth_unavailable_commander_probed_again_and_again_keeps_its_run_blocked() -> R {
    // M2T08R-51 (decision 5, v13): an Auth failure makes the Commander unavailable; probe after probe failing for
    // Auth keeps the run BLOCKED in one blocking episode (one supervisor.blocked), and every step succeeds.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let auth = crate::retry::FailureClass::Auth;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, auth).await?;
    login_recovered(&store, &path).await?;
    store
        .allocate_supervision("p1", context(&clock, 4000))
        .await?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    let mut ms = 4000;
    for n in 0..3 {
        ms += 301_000;
        let probe = store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .ok_or(format!("probe {n}"))?;
        store.supervise("R", context(&clock, ms + 100)).await?;
        assert_eq!(blocked(&path)?.0, "BLOCKED", "probe {n} in flight");
        run_turn(&store, &clock, &probe.attempt_id, ms + 200, false, auth).await?;
        login_recovered(&store, &path).await?;
        store
            .allocate_supervision("p1", context(&clock, ms + 1000))
            .await?;
        store.supervise("R", context(&clock, ms + 1000)).await?;
        assert_eq!(blocked(&path)?.0, "BLOCKED", "probe {n} failed");
    }
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.blocked'"
        )?,
        json!(1)
    );
    Ok(())
}

#[tokio::test]
async fn an_overdue_routine_trigger_is_superseded_not_woken_while_the_commander_is_unavailable() -> R
{
    // M2T08R-05 (decision 5, v13): the verdict comes before firing: with the Commander unavailable a routine
    // trigger is superseded however late the step that finds it due, never woken into an obligation that blocks
    // the run.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH' WHERE run_id = 'R' AND role = 'commander';"
        ),
    )?;
    clock.set(0);
    event(
        &store,
        "R",
        "R/iteration",
        "iteration.completed",
        json!({"iteration": 1}),
    )
    .await?;
    store.supervise("R", context(&clock, 3000)).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_array((SELECT count(*) FROM events WHERE kind = 'supervisor.woken'), \
             (SELECT state FROM supervisor_triggers))"
        )?,
        json!([0, "SUPERSEDED"])
    );
    assert_eq!(blocked(&path)?.0, "RUNNING");
    Ok(())
}

#[tokio::test]
async fn an_unavailable_commander_is_not_preempted_for() -> R {
    // M2T08R-08 (decision 3, v13): the preempt's condition is the replacement's allocation as the verdict judges it:
    // with the registry finding the Commander's agent unavailable, an integrity wake does not preempt the turn in
    // flight (its replacement could not be given a turn). The look finds the agent verified, so only its
    // unavailability can stop the preempt (an unverified agent is docs/adr/ADR-030.md decision 11's own cause,
    // `an_unverified_commander_is_not_preempted_for`).
    use crate::decision::Observation;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "w", 0).await?;
    store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    clock.set(4000);
    event(
        &store,
        "R",
        "R/integrity",
        "integrity_violation",
        json!({"task_id": "D", "reason": "x", "fingerprint": "iv/x"}),
    )
    .await?;
    let gone = Observation {
        host_epoch: 1,
        n: 1,
        available: false,
        logged_in: false,
        verified: true,
    };
    store
        .supervise(
            "R",
            Context {
                observations: Some([("codex".to_owned(), gone)].into_iter().collect()),
                ..context(&clock, 4000)
            },
        )
        .await?;
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.preempt'"
        )?,
        json!(0)
    );
    Ok(())
}

#[tokio::test]
async fn a_stale_request_for_a_person_is_rejected_and_retriggered_and_claims_nothing() -> R {
    // M2T08R-02 (decision 8, v13): request_user_decision goes through decide's fences like every decision: answered
    // by an old Commander epoch it is REJECTED (STALE_ROLE_EPOCH, its decision event names the output), re-triggered
    // once, and claims nothing.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    let ask = json!({"kind": "request_user_decision", "question_id": "q1", "question": "which?", "requires_user": true});
    bridged_turn(
        &store,
        &clock,
        &a.attempt_id,
        3000,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, ask),
        )],
    )
    .await?;
    exec(
        &path,
        "UPDATE role_bindings SET role_epoch = 2 WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "decision.rejected".to_owned()
        )]
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_array(state, reason_code) FROM decisions"
        )?,
        json!(["REJECTED", "STALE_ROLE_EPOCH"])
    );
    assert_eq!(retriggers(&path)?.len(), 1);
    assert_eq!(
        blocked(&path)?,
        ("RUNNING".to_owned(), json!([]), Vec::<String>::new())
    );
    Ok(())
}

#[tokio::test]
async fn a_failure_rearmed_after_a_handover_counts_under_its_turns_epoch() -> R {
    // M2T08R-53 (decision 3, v13): a turn's failure is recorded under the epoch of the attempt that failed, not the
    // binding's epoch at the rearm: a failure of epoch 1 rearmed after a handover to epoch 2 is epoch 1's.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, TRANSIENT).await?;
    exec(
        &path,
        "UPDATE role_bindings SET role_epoch = 2 WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store
        .allocate_supervision("p1", context(&clock, 4000))
        .await?;
    let rearmed = rearms(&path)?;
    assert_eq!(
        (&rearmed[0]["failures"], &rearmed[0]["role_epoch"]),
        (&json!(1), &json!(1))
    );
    Ok(())
}

#[tokio::test]
async fn an_ended_runs_owed_wake_is_stepped_superseded_and_closed() -> R {
    // M2T08R-06, -54 (decision 3, v13): a run that ended with a wake owed has its wake superseded, supervisor.closed
    // written once nothing is left, and the run is no longer stepped. docs/adr/ADR-031.md decision 4 ("实施时受影响的既有
    // 测试"): that is folded into the commit that ends it, before its run.result, no longer a later step's.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    exec(
        &path,
        "UPDATE runs SET state = 'VERIFYING' WHERE run_id = 'R';",
    )?;
    let revision = run_state(&path, "R")?.1;
    store
        .commit(Commit {
            cas: vec![crate::persistence::StateCas {
                id: "R".to_owned(),
                expected_revision: revision,
                change: crate::persistence::Change::Run(crate::protocol::RunState::Completed),
            }],
            ..Commit::default()
        })
        .await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(kind || ' ' || coalesce(json_extract(payload_json, '$.wake'), '-') ORDER BY seq) \
             FROM events WHERE kind IN ('supervisor.superseded', 'supervisor.closed', 'run.result')"
        )?,
        json!([
            format!("supervisor.superseded {w}"),
            "supervisor.closed -",
            "run.result -"
        ])
    );
    assert!(
        !store
            .runner_waiting("p1")
            .await?
            .supervised
            .contains(&"R".to_owned()),
        "closed"
    );
    Ok(())
}

#[tokio::test]
async fn a_turns_summary_bounds_its_tasks_and_other_wakes_and_keeps_every_snapshot() -> R {
    // M2T08R-57 (decision 7, v13): at most 50 tasks and 50 other owed wakes are shown, with their totals; the
    // snapshots are never cut.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let tasks: String = (0..60)
        .map(|i| {
            format!(
                "('T{i}', 'R', 's3', 'PENDING', 1, 'developer', 0, {})",
                10 + i
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    exec(
        &path,
        &format!(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES {tasks};"
        ),
    )?;
    clock.set(0);
    store
        .commit(Commit {
            events: (0..60)
                .map(|i| NewEvent {
                    intent: Intent::Progress,
                    project_id: "p1".to_owned(),
                    event_id: format!("nd/{i}"),
                    run_id: Some("R".to_owned()),
                    kind: crate::kinds::ProducedEventKind::NeedDecision,
                    payload: json!({"task_id": format!("T{i}"), "fingerprint": "many"}),
                })
                .chain((0..55).map(|i| NewEvent {
                    intent: Intent::Progress,
                    project_id: "p1".to_owned(),
                    event_id: format!("other/{i}"),
                    run_id: Some("R".to_owned()),
                    kind: crate::kinds::ProducedEventKind::NeedDecision,
                    payload: json!({"task_id": "D", "fingerprint": format!("other-{i}")}),
                }))
                .collect(),
            ..Commit::default()
        })
        .await?;
    store.supervise("R", context(&clock, 2000)).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 2100))
        .await?
        .ok_or("allocated")?;
    let s = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == a.attempt_id)
        .and_then(|d| d.assignment.supervision)
        .ok_or("no supervision input")?;
    let summary = &s.summary;
    let many = summary["wake"]["fingerprint"] == json!("many");
    let (tasks_shown, others) = if many { (50, 50) } else { (1, 50) };
    assert_eq!(summary["tasks"].as_array().map(Vec::len), Some(tasks_shown));
    assert_eq!(
        summary["other_wakes"].as_array().map(Vec::len),
        Some(others)
    );
    assert_eq!(summary["other_wakes_total"], json!(55));
    if many {
        assert_eq!(summary["tasks_total"], json!(60));
        assert_eq!(summary["snapshots"].as_object().map(|o| o.len()), Some(60));
    }
    Ok(())
}

/// Fault hooks that fail the `n`-th commit from when they are armed (1: the next one), and every one after it until
/// disarmed.
#[derive(Debug, Default)]
struct FailCommits {
    armed: std::sync::atomic::AtomicBool,
    n: std::sync::atomic::AtomicUsize,
    seen: std::sync::atomic::AtomicUsize,
}

impl FailCommits {
    fn arm(&self, n: usize) {
        use std::sync::atomic::Ordering::SeqCst;
        self.n.store(n, SeqCst);
        self.seen.store(0, SeqCst);
        self.armed.store(true, SeqCst);
    }

    fn disarm(&self) {
        self.armed.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl crate::persistence::FaultHooks for FailCommits {
    fn before_commit(&self) -> Result<(), crate::persistence::PersistError> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.armed.load(SeqCst) && self.seen.fetch_add(1, SeqCst) + 1 >= self.n.load(SeqCst) {
            return Err(crate::persistence::PersistError::Storage(
                "the test failed this commit".to_owned(),
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn an_integrity_edges_woken_and_its_preempt_are_one_commit() -> R {
    // M2T08D-1056, M2T08R-56 (decision 3): the integrity edge's woken and its preempt are one commit: the step's first
    // commit failing leaves neither (and the cursor where it was); its second commit failing leaves both (they were in
    // the first, nothing of them waits for a second); the next step after a failure writes both, adjacent.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let hooks = std::sync::Arc::new(FailCommits::default());
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            clock: Some(StoreClock(clock.clone())),
            faults: hooks.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "w", 0).await?;
    let turn = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    clock.set(4000);
    event(
        &store,
        "R",
        "R/integrity",
        "integrity_violation",
        json!({"task_id": "D", "reason": "x", "fingerprint": "iv/x"}),
    )
    .await?;
    let cursor = value(&path, "SELECT last_handled_seq FROM supervisor_cursor")?;
    hooks.arm(1);
    assert!(store.supervise("R", context(&clock, 4000)).await.is_err());
    hooks.disarm();
    assert_eq!(
        supervisor(&path, "R")?.len(),
        1,
        "only the first wake's woken"
    );
    assert_eq!(
        value(&path, "SELECT last_handled_seq FROM supervisor_cursor")?,
        cursor
    );
    hooks.arm(2);
    let _ = store.supervise("R", context(&clock, 4100)).await;
    hooks.disarm();
    let events = supervisor(&path, "R")?;
    let [_, (woken, _), (preempt, what)] = events.as_slice() else {
        return Err(format!("{events:?}").into());
    };
    assert_eq!(*preempt, woken + 1);
    assert!(what.ends_with(&turn.attempt_id), "{what}");
    Ok(())
}

// Implementation review round 2 (docs/adr/ADR-025.md v14: the ended turns folded before the verdict; recovery only by
// its facts; an obligation until its turn's outputs are disposed). Steps run in the host's order: supervise, then
// allocate.

#[tokio::test]
async fn an_auth_unavailability_outlasts_a_probe_that_fails_for_another_reason() -> R {
    // M2T08R-100 (decision 5, v14): an Auth failure makes the Commander unavailable until a turn of its epoch settles
    // (or its epoch changes); a probe that fails for another reason only restarts the cooldown: the run stays BLOCKED
    // and no availability is recorded.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(
        &store,
        &clock,
        &a.attempt_id,
        3000,
        false,
        crate::retry::FailureClass::Auth,
    )
    .await?;
    login_recovered(&store, &path).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    store
        .allocate_supervision("p1", context(&clock, 4000))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    store.supervise("R", context(&clock, 305_000)).await?;
    let probe = store
        .allocate_supervision("p1", context(&clock, 305_000))
        .await?
        .ok_or("the probe")?;
    run_turn(&store, &clock, &probe.attempt_id, 305_100, false, TRANSIENT).await?;
    store.supervise("R", context(&clock, 306_000)).await?;
    store
        .allocate_supervision("p1", context(&clock, 306_000))
        .await?;
    assert_eq!(
        blocked(&path)?.0,
        "BLOCKED",
        "a failed probe is no recovery"
    );
    assert_eq!(
        unavailable(&path)?,
        [json!(["supervisor.unavailable", ["auth"]])]
    );
    Ok(())
}

#[tokio::test]
async fn the_step_counts_an_ended_turns_failure_before_its_verdict() -> R {
    // M2T08R-102 (decisions 3 and 5, v14): the step folds the ended turns (their rearms) before its verdict, as the
    // allocation does: right after the eighth failure, the host's next step already finds the Commander unavailable,
    // supersedes a routine trigger due then, and blocks the run.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let ms = fail_turns(&store, &clock, 8, 3000, TRANSIENT).await?;
    clock.set(ms);
    event(
        &store,
        "R",
        "R/iteration",
        "iteration.completed",
        json!({"iteration": 1}),
    )
    .await?;
    store.supervise("R", context(&clock, ms + 3000)).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_array((SELECT count(*) FROM events WHERE kind = 'supervisor.woken' \
             AND json_extract(payload_json, '$.severity') = 'normal'), \
             (SELECT state FROM supervisor_triggers WHERE fingerprint LIKE 'iteration.completed%'))"
        )?,
        json!([0, "SUPERSEDED"])
    );
    assert_eq!(
        blocked(&path)?.1,
        json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"])
    );
    Ok(())
}

/// A context at `ms` whose registry's look finds the Commander's agent (codex) unavailable.
fn agent_gone(clock: &TestClock, ms: u64) -> Context {
    Context {
        observations: Some(
            [(
                "codex".to_owned(),
                crate::decision::Observation {
                    host_epoch: 1,
                    n: 1,
                    available: false,
                    logged_in: true,
                    verified: false,
                },
            )]
            .into_iter()
            .collect(),
        ),
        ..context(clock, ms)
    }
}

#[tokio::test]
async fn a_turn_in_flight_when_its_commander_becomes_unavailable_is_answered_and_blocks_nothing()
-> R {
    // M2T08R-150 (decision 3, v15): an ordinary turn, allocated while its Commander was available, is answering its
    // wake: the Commander becoming unavailable mid-turn does not block the run (state and revision unchanged), the
    // turn's answer is APPLIED, nothing is re-triggered; a new decision owed while it is still unavailable blocks.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    store.supervise("R", agent_gone(&clock, 3100)).await?;
    assert_eq!(run_state(&path, "R")?, ("RUNNING".to_owned(), 1));
    let nonce = nonce_of(&path, &a.attempt_id)?;
    bridged_turn(
        &store,
        &clock,
        &a.attempt_id,
        3200,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    store.supervise("R", agent_gone(&clock, 4000)).await?;
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "decision.applied".to_owned()
        )]
    );
    assert!(retriggers(&path)?.is_empty());
    assert_eq!(blocked(&path)?.0, "RUNNING");
    clock.set(5000);
    event(
        &store,
        "R",
        "R/second",
        "need_decision",
        json!({"task_id": "D", "fingerprint": "second"}),
    )
    .await?;
    store.supervise("R", agent_gone(&clock, 7000)).await?;
    assert_eq!(
        blocked(&path)?.1,
        json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"])
    );
    Ok(())
}

// Implementation review round 3 (docs/adr/ADR-025.md v16: each unavailability reason judged on its own subject).

#[tokio::test]
async fn a_registry_fault_of_the_old_agent_does_not_hold_a_commander_handed_to_another() -> R {
    // M2T08R-200 (decision 5, v16): the registry's looks are counted per agent; an unavailability it recorded for the
    // Commander's old agent (codex, look 100) does not apply once the role is held by another agent (claude), whose
    // own look (2) finds it available: the run works again.
    use crate::decision::Observation;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let look = |agent: &str, n, available, ms| Context {
        observations: Some(
            [(
                agent.to_owned(),
                Observation {
                    host_epoch: 1,
                    n,
                    available,
                    logged_in: true,
                    verified: false,
                },
            )]
            .into_iter()
            .collect(),
        ),
        ..context(&clock, ms)
    };
    store
        .supervise("R", look("codex", 100, false, 3000))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    exec(
        &path,
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sc3', 'claude', 'commander', '1', '{}');
         UPDATE role_bindings SET agent = 'claude', session_id = 'sc3', role_epoch = 2
           WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", look("claude", 2, true, 4000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING", "the new agent's own look");
    Ok(())
}

#[tokio::test]
async fn a_commander_without_a_session_is_timed_from_its_own_epochs_deferral() -> R {
    // M2T08R-200's class (decision 3, v16): how long a Commander has been without a session is measured from the
    // deferral of its own epoch, not from an earlier holder's: a holder that has lacked one for 6 minutes is not
    // unavailable because the one before it lacked one 31 minutes ago.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} UPDATE role_bindings SET session_id = NULL WHERE run_id = 'R' AND role = 'commander';"
        ),
    )?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    store.supervise("R", context(&clock, 3000)).await?;
    store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?;
    assert_eq!(deferred(&path)?, ["NO_SESSION"]);
    exec(
        &path,
        "UPDATE role_bindings SET role_epoch = 2 WHERE run_id = 'R' AND role = 'commander';",
    )?;
    let handed = 3000 + 25 * 60_000;
    store.supervise("R", context(&clock, handed)).await?;
    store
        .allocate_supervision("p1", context(&clock, handed))
        .await?;
    let later = 3000 + 31 * 60_000;
    store.supervise("R", context(&clock, later)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING", "6 minutes without a session");
    // M2T08R-353: the new holder's own deferral (at the handover) counts: past DEFER_LIMIT from it, unavailable.
    let past = handed + 30 * 60_000 + 1;
    store.supervise("R", context(&clock, past)).await?;
    assert_eq!(
        blocked(&path)?.1,
        json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"]),
        "its own 30 minutes without a session"
    );
    Ok(())
}

#[tokio::test]
async fn a_turns_outputs_are_disposed_of_at_most_fifty_per_writer_job() -> R {
    // M2T08R-201 (decision 2's jobs table, v16): one disposal job ends at most 50 outputs and says more are left; the
    // store's step submits job after job until all 120 of the turn's outputs have ended, in order.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let lines: Vec<String> = (0..120).map(|_| "not json".to_owned()).collect();
    bridged_turn(&store, &clock, &a.attempt_id, 3000, true, &lines).await?;
    let mut conn = Connection::open(&path)?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    assert!(super::super::supervise::dispose(
        &mut conn,
        "R",
        i64::MAX,
        &context(&clock, 4000),
        &ctx
    )?);
    assert_eq!(ends(&path)?.len(), 50);
    store.supervise("R", context(&clock, 4100)).await?;
    let ended = ends(&path)?;
    assert_eq!(ended.len(), 120);
    assert!(
        ended.iter().enumerate().all(|(n, (id, end))| *id
            == format!("{}/output/{n}", a.attempt_id)
            && end == "invalid:FORMAT"),
        "{ended:?}"
    );
    Ok(())
}

// Implementation review round 3, Claude (docs/adr/ADR-025.md v17: every action only on facts the step's verdict saw).

/// Run R to a capped Commander, BLOCKED, with its probe allocated past the cooldown: the probe and the time.
async fn probing(store: &Store, clock: &TestClock, path: &PathBuf) -> R<(Allocated, String, u64)> {
    let w = wake(store, clock, "R", "D", "fp", 0).await?;
    let mut ms = fail_turns(store, clock, 8, 3000, TRANSIENT).await?;
    store.supervise("R", context(clock, ms)).await?;
    store.allocate_supervision("p1", context(clock, ms)).await?;
    assert_eq!(blocked(path)?.0, "BLOCKED");
    ms += 300_000;
    store.supervise("R", context(clock, ms)).await?;
    let probe = store
        .allocate_supervision("p1", context(clock, ms))
        .await?
        .ok_or("the probe")?;
    Ok((probe, w, ms))
}

/// Take turn `attempt`'s dispatch and run it to its OBSERVED work with `lines` in its bridge, not settled yet.
async fn observed(store: &Store, clock: &TestClock, attempt: &str, ms: u64, lines: &[String]) -> R {
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no dispatch notice for the turn")?;
    clock.set(ms);
    assert!(store.runner_received(notice, t(ms)).await?);
    assert!(
        store
            .runner_running(
                attempt,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    assert!(
        store
            .runner_effect(
                attempt,
                &format!("{attempt}/work"),
                crate::reconcile::EffectState::Started,
                crate::reconcile::EffectState::Observed,
                json!({"success": true, "detail": "turn", "messages": lines}),
            )
            .await?
    );
    Ok(())
}

/// End turn `attempt` (OBSERVED before) as SETTLED.
async fn settled(store: &Store, attempt: &str, ms: u64) -> R {
    assert!(
        store
            .runner_finished(
                attempt,
                crate::persistence::Ending {
                    success: true,
                    detail: "turn".to_owned(),
                    class: TRANSIENT,
                    at: t(ms),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn a_probes_answer_waits_for_its_turn_to_settle_and_is_judged_on_the_working_run() -> R {
    // M2T08R-250 (decisions 2 and 5, v17): a probe's outputs are recorded at its OBSERVED work but disposed of only once
    // the step's verdict has seen the probe SETTLED; a step in between leaves its answer (a dispatch, refused on a
    // BLOCKED run) waiting and the run BLOCKED; once settled the claims are released first and the answer, made at the
    // BLOCKED revision, is stale by construction and re-triggered once (never lost as ILLEGAL_TRANSITION).
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
               ('F', 'R', 's3', 'READY', 1, 'developer', 0, 50);"
        ),
    )?;
    let (probe, w, ms) = probing(&store, &clock, &path).await?;
    let revision = u64::try_from(run_state(&path, "R")?.1)?;
    let nonce = nonce_of(&path, &probe.attempt_id)?;
    let dispatch = json!({"kind": "dispatch", "task_id": "F", "role": "developer"});
    observed(
        &store,
        &clock,
        &probe.attempt_id,
        ms + 100,
        &[line(
            &nonce,
            output("m1", "decision", &w, &probe.attempt_id, revision, dispatch),
        )],
    )
    .await?;
    store.supervise("R", context(&clock, ms + 200)).await?;
    assert!(ends(&path)?.is_empty(), "its turn has not settled");
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    settled(&store, &probe.attempt_id, ms + 300).await?;
    store.supervise("R", context(&clock, ms + 400)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    assert_eq!(
        value(
            &path,
            "SELECT json_array(state, reason_code) FROM decisions"
        )?,
        json!(["REJECTED", "STALE_REVISION"])
    );
    assert_eq!(retriggers(&path)?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_allocation_waits_for_the_step_when_its_facts_changed_since_the_verdict() -> R {
    // M2T08R-251 (decision 5, v17): a probe that settled after the step's verdict (still unavailable, claims held) and
    // before the allocation makes the allocation's own view disagree with the recorded verdict: it allocates nothing;
    // the next step records the Commander available and releases the claims, and only then is another wake allocated.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let (probe, _w, ms) = probing(&store, &clock, &path).await?;
    let w2 = wake(&store, &clock, "R", "D", "two", ms + 10).await?;
    run_turn(
        &store,
        &clock,
        &probe.attempt_id,
        ms + 3000,
        true,
        TRANSIENT,
    )
    .await?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, ms + 4000))
            .await?
            .is_none(),
        "the verdict recorded is still unavailable"
    );
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    store.supervise("R", context(&clock, ms + 5000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    let next = store
        .allocate_supervision("p1", context(&clock, ms + 5000))
        .await?
        .ok_or("allocated after the step")?;
    assert_eq!(next.wake, w2);
    Ok(())
}

#[tokio::test]
async fn an_ordinary_answer_overtaken_by_its_run_blocking_for_another_decision_is_retriggered_once()
-> R {
    // M2T08R-252 (decision 3, v17, the exception stated): an ordinary turn in flight when its Commander becomes
    // unavailable and another decision is owed: the run blocks for that one, the turn's answer is stale by
    // construction and re-triggered exactly once; the run stays BLOCKED, nothing is lost.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    wake(&store, &clock, "R", "D", "other", 3100).await?;
    store.supervise("R", agent_gone(&clock, 5200)).await?;
    assert_eq!(
        blocked(&path)?.0,
        "BLOCKED",
        "blocked for the other decision"
    );
    let nonce = nonce_of(&path, &a.attempt_id)?;
    bridged_turn(
        &store,
        &clock,
        &a.attempt_id,
        5300,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    store.supervise("R", agent_gone(&clock, 6000)).await?;
    store.supervise("R", agent_gone(&clock, 9000)).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_array(state, reason_code) FROM decisions"
        )?,
        json!(["REJECTED", "STALE_REVISION"])
    );
    assert_eq!(retriggers(&path)?.len(), 1);
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    Ok(())
}

#[tokio::test]
async fn an_auth_unavailability_ends_by_a_settled_turn_and_not_by_a_withdrawn_one() -> R {
    // M2T08R-253 (decision 5's reasons table): after an Auth failure a withdrawn probe recovers nothing (still
    // BLOCKED for auth); the next probe that settles ends it (RUNNING, supervisor.available).
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let auth = crate::retry::FailureClass::Auth;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, auth).await?;
    login_recovered(&store, &path).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    store
        .allocate_supervision("p1", context(&clock, 4000))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    store.supervise("R", context(&clock, 305_000)).await?;
    let first = store
        .allocate_supervision("p1", context(&clock, 305_000))
        .await?
        .ok_or("the first probe")?;
    assert!(store.withdraw_turn(&first.attempt_id, t(305_100)).await?);
    store.supervise("R", context(&clock, 306_000)).await?;
    store
        .allocate_supervision("p1", context(&clock, 306_000))
        .await?;
    assert_eq!(
        blocked(&path)?.0,
        "BLOCKED",
        "a withdrawn probe recovers nothing"
    );
    store.supervise("R", context(&clock, 606_000)).await?;
    let second = store
        .allocate_supervision("p1", context(&clock, 606_000))
        .await?
        .ok_or("the second probe")?;
    run_turn(&store, &clock, &second.attempt_id, 606_100, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, 607_000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!(["supervisor.available", null]))
    );
    Ok(())
}

#[tokio::test]
async fn an_auth_unavailability_ends_with_its_commanders_epoch() -> R {
    // M2T08R-253 (decision 5's reasons table): a handover to a new Commander epoch ends an Auth unavailability of the
    // old one.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(
        &store,
        &clock,
        &a.attempt_id,
        3000,
        false,
        crate::retry::FailureClass::Auth,
    )
    .await?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    exec(
        &path,
        // The handover makes the new epoch's binding ACTIVE, the turn's block of the old one gone with it
        // (docs/adr/ADR-030.md decisions 5 and 6).
        "UPDATE role_bindings SET role_epoch = 2, state = 'ACTIVE', blocked_reason = NULL, missing_json = '[]' \
         WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", context(&clock, 5000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    Ok(())
}

#[tokio::test]
async fn a_disposal_job_leaves_the_outputs_of_a_turn_its_step_did_not_see_settle() -> R {
    // M2T08R-250 (decision 2's jobs table, v17): the disposal jobs of a step dispose of the outputs of turns whose end
    // its verdict saw (at or below its cursor); a turn that settled after that cursor waits for the next step.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    observed(
        &store,
        &clock,
        &a.attempt_id,
        3100,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    let before: i64 =
        Connection::open(&path)?.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    settled(&store, &a.attempt_id, 3200).await?;
    let mut conn = Connection::open(&path)?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    assert!(!super::super::supervise::dispose(
        &mut conn,
        "R",
        before,
        &context(&clock, 3300),
        &ctx
    )?);
    assert!(ends(&path)?.is_empty(), "its end is past the step's cursor");
    store.supervise("R", context(&clock, 3400)).await?;
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "decision.applied".to_owned()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_turn_reconciled_to_an_unknown_effect_has_ended_and_its_wake_is_rearmed() -> R {
    // Decision 3 (other endings; found by the developer's audit after round 3): a supervision turn whose host died with
    // its work begun is reconciled to UNKNOWN_EFFECT; that ends the turn (no answer was recorded), so its wake is
    // rearmed (a failure) and given another turn, and the run's supervision goes on.
    use crate::reconcile::{Disposition, Process};
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == a.attempt_id)
        .ok_or("no dispatch")?;
    assert!(store.runner_received(notice, t(3000)).await?);
    assert!(
        store
            .runner_running(
                &a.attempt_id,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    let rows = store.reconcile_scan("p1", t(3000 + 3_600_000)).await?;
    let row = rows
        .into_iter()
        .find(|r| r.attempt_id == a.attempt_id)
        .ok_or("the turn is unfinished")?;
    store
        .reconcile_apply(
            row,
            Disposition::UnknownEffect {
                effects: Vec::new(),
                unknown: vec![crate::reconcile::work_key(&a.attempt_id)],
            },
            Process::Gone {
                basis: "no_process".to_owned(),
            },
            "reconcile",
            t(3000 + 3_600_000),
            0,
        )
        .await?;
    let ms = 3000 + 3_600_000 + 10_000;
    store.supervise("R", context(&clock, ms)).await?;
    let next = store
        .allocate_supervision("p1", context(&clock, ms))
        .await?
        .ok_or("the wake is given another turn")?;
    assert_eq!(next.wake, w);
    assert_eq!(rearms(&path)?[0]["reason"], json!("failure"));
    Ok(())
}

// Implementation review round 4 (docs/adr/ADR-025.md v18: the two tables item by item).

#[tokio::test]
async fn a_registry_fault_recorded_follows_its_agent_through_a_handover_under_the_same_reason() -> R
{
    // M2T08R-300 (decision 5's reasons table, v18): codex unavailable blocks the run; handed to claude, also
    // unavailable, the record is rewritten for claude though the reason's name is the same; a new host with no look
    // yet keeps the run BLOCKED (the recorded fault is the current agent's).
    use crate::decision::Observation;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let look = |agent: &str, n, ms| Context {
        observations: Some(
            [(
                agent.to_owned(),
                Observation {
                    host_epoch: 1,
                    n,
                    available: false,
                    logged_in: true,
                    verified: false,
                },
            )]
            .into_iter()
            .collect(),
        ),
        ..context(&clock, ms)
    };
    store.supervise("R", look("codex", 100, 3000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    exec(
        &path,
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sc3', 'claude', 'commander', '1', '{}');
         UPDATE role_bindings SET agent = 'claude', session_id = 'sc3', role_epoch = 2
           WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", look("claude", 2, 4000)).await?;
    store
        .allocate_supervision("p1", look("claude", 2, 4000))
        .await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_extract(payload_json, '$.observation.agent') FROM events \
             WHERE kind = 'supervisor.unavailable' ORDER BY seq DESC LIMIT 1"
        )?,
        json!("claude")
    );
    store.supervise("R", context(&clock, 5000)).await?;
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 5000))
            .await?
            .is_none()
    );
    assert_eq!(
        blocked(&path)?.0,
        "BLOCKED",
        "no look of claude found it available"
    );
    Ok(())
}

#[tokio::test]
async fn a_disposal_job_is_budgeted_by_the_snapshots_its_decisions_compare() -> R {
    // M2T08R-301 (decision 2's jobs table, v18): a turn shown 12 000 tasks answers with three decisions; one disposal
    // job compares one decision's 12 000 snapshots and stops (more left); the step's jobs dispose of all three.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    exec(
        &path,
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 11999)
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq)
         SELECT 'T' || i, 'R', 's3', 'PENDING', 1, 'developer', 0, 10 + i FROM n;",
    )?;
    clock.set(0);
    for c in 0..12 {
        store
            .commit(Commit {
                events: (0..1000)
                    .map(|i| NewEvent {
                        intent: Intent::Progress,
                        project_id: "p1".to_owned(),
                        event_id: format!("nd/{c}/{i}"),
                        run_id: Some("R".to_owned()),
                        kind: crate::kinds::ProducedEventKind::NeedDecision,
                        payload: json!({"task_id": format!("T{}", c * 1000 + i), "fingerprint": "many"}),
                    })
                    .collect(),
                ..Commit::default()
            })
            .await?;
    }
    let w = store.supervise("R", context(&clock, 2000)).await?.fired[0]
        .trigger_id
        .clone();
    let a = store
        .allocate_supervision("p1", context(&clock, 2100))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    let lines: Vec<String> = (0..3)
        .map(|i| {
            line(
                &nonce,
                output(
                    &format!("m{i}"),
                    "decision",
                    &w,
                    &a.attempt_id,
                    1,
                    assumption(),
                ),
            )
        })
        .collect();
    observed(&store, &clock, &a.attempt_id, 2200, &lines).await?;
    settled(&store, &a.attempt_id, 2300).await?;
    let mut conn = Connection::open(&path)?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    assert!(super::super::supervise::dispose(
        &mut conn,
        "R",
        i64::MAX,
        &context(&clock, 2400),
        &ctx
    )?);
    assert_eq!(ends(&path)?.len(), 1);
    store.supervise("R", context(&clock, 2500)).await?;
    assert_eq!(ends(&path)?.len(), 3);
    Ok(())
}

// Implementation review round 4, Claude (docs/adr/ADR-025.md v19).

#[tokio::test]
async fn a_probe_settled_while_its_commander_is_unavailable_otherwise_is_owed_until_its_outputs_are_disposed_of()
-> R {
    // M2T08R-103, -350 (decisions 3 and 5, v19): a probe settled while its Commander is unavailable for another reason
    // (the registry lost its agent meanwhile): its wake stays owed and its answer (a dispatch, refused on a BLOCKED run)
    // waits; once a step finds the Commander available the claims are released first and the answer, stale by
    // construction, is re-triggered once (never lost as ILLEGAL_TRANSITION); a new obligation later is a second
    // blocking episode.
    use crate::decision::Observation;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
               ('F', 'R', 's3', 'READY', 1, 'developer', 0, 50);"
        ),
    )?;
    let (probe, w, ms) = probing(&store, &clock, &path).await?;
    let revision = u64::try_from(run_state(&path, "R")?.1)?;
    let nonce = nonce_of(&path, &probe.attempt_id)?;
    let dispatch = json!({"kind": "dispatch", "task_id": "F", "role": "developer"});
    bridged_turn(
        &store,
        &clock,
        &probe.attempt_id,
        ms + 100,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &probe.attempt_id, revision, dispatch),
        )],
    )
    .await?;
    store.supervise("R", agent_gone(&clock, ms + 1000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED", "its outputs are owed");
    assert!(
        ends(&path)?.is_empty(),
        "its answer waits for the Commander"
    );
    store.supervise("R", agent_gone(&clock, ms + 2000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    let back = |ms| Context {
        observations: Some(
            [(
                "codex".to_owned(),
                Observation {
                    host_epoch: 1,
                    n: 2,
                    available: true,
                    logged_in: true,
                    verified: false,
                },
            )]
            .into_iter()
            .collect(),
        ),
        ..context(&clock, ms)
    };
    store.supervise("R", back(ms + 3000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    assert_eq!(
        value(
            &path,
            "SELECT json_array(state, reason_code) FROM decisions"
        )?,
        json!(["REJECTED", "STALE_REVISION"])
    );
    assert_eq!(retriggers(&path)?.len(), 1);
    // The re-trigger, then another decision while the agent is gone again: a second blocking episode.
    store.supervise("R", agent_gone(&clock, ms + 9000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.blocked'"
        )?,
        json!(2)
    );
    Ok(())
}

#[tokio::test]
async fn a_pending_retrigger_is_owed_and_keeps_its_run_blocked() -> R {
    // M2T08R-254 (decision 3): an ordinary turn, in flight when its Commander becomes unavailable, answers with its
    // own stale envelope: the answer is re-triggered, and the step that takes the re-trigger in (a PENDING trigger,
    // not due yet) blocks the run for it.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    store.supervise("R", agent_gone(&clock, 3100)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING", "its turn is answering");
    let nonce = nonce_of(&path, &a.attempt_id)?;
    bridged_turn(
        &store,
        &clock,
        &a.attempt_id,
        3200,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 0, assumption()),
        )],
    )
    .await?;
    store.supervise("R", agent_gone(&clock, 4000)).await?;
    assert_eq!(retriggers(&path)?.len(), 1);
    store.supervise("R", agent_gone(&clock, 4100)).await?;
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM supervisor_triggers WHERE state = 'PENDING'"
        )?,
        json!(1),
        "the re-trigger is taken in, not due yet"
    );
    assert_eq!(blocked(&path)?.0, "BLOCKED", "a PENDING trigger is owed");
    Ok(())
}

#[tokio::test]
async fn a_runs_closed_wakes_stay_behind_its_horizon() -> R {
    // M2T08R-352 (decision 2's jobs table, v19, v20's readers table): once its wakes are answered and their outputs
    // disposed of, a step records the run's horizon past them, keeping only the wake of the current epoch's last
    // SETTLED turn (the recovery facts read it); the wakes rebuilt from then on are that one and those after it, so a
    // tick's work does not grow with the run's history.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let mut ms = 0;
    let mut last = String::new();
    for n in 0..3 {
        last = wake(&store, &clock, "R", "D", &format!("fp{n}"), ms).await?;
        let a = store
            .allocate_supervision("p1", context(&clock, ms + 2100))
            .await?
            .ok_or("allocated")?;
        run_turn(&store, &clock, &a.attempt_id, ms + 2200, true, TRANSIENT).await?;
        ms += 10_000;
    }
    store.supervise("R", context(&clock, ms)).await?;
    assert!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.horizon'"
        )?
        .as_i64()
        .is_some_and(|n| n >= 1)
    );
    let conn = Connection::open(&path)?;
    let kept: Vec<String> = super::of_run(&conn, "R")?
        .into_iter()
        .map(|w| w.id)
        .collect();
    assert_eq!(
        kept,
        [last.clone()],
        "only the last settled turn's wake is kept"
    );
    let w = wake(&store, &clock, "R", "D", "after", ms + 100).await?;
    let open: Vec<String> = super::of_run(&Connection::open(&path)?, "R")?
        .into_iter()
        .map(|w| w.id)
        .collect();
    assert_eq!(open, [last, w]);
    Ok(())
}

#[tokio::test]
async fn an_output_of_a_turn_that_ended_without_settling_is_discarded() -> R {
    // M2T08R-355 (decision 2's jobs table, v17): outputs recorded at a turn's successful OBSERVED work whose attempt
    // then ended otherwise (FAILED) are discarded, not judged; the wake is asked again.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    observed(
        &store,
        &clock,
        &a.attempt_id,
        3100,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    assert!(
        store
            .runner_finished(
                &a.attempt_id,
                crate::persistence::Ending {
                    success: false,
                    detail: "stopped".to_owned(),
                    class: TRANSIENT,
                    at: t(3200),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "discarded:TURN_NOT_SETTLED".to_owned()
        )]
    );
    assert!(value(&path, "SELECT count(*) FROM decisions")? == json!(0));
    Ok(())
}

/// Fault hooks that hold the writer after the first supervisor step job's commit until released.
#[derive(Debug, Default)]
struct HoldAfterStep {
    armed: std::sync::atomic::AtomicBool,
    held: std::sync::atomic::AtomicBool,
    released: std::sync::atomic::AtomicBool,
}

impl crate::persistence::FaultHooks for HoldAfterStep {
    fn at(&self, job: &'static str, point: crate::persistence::WritePoint) {
        use std::sync::atomic::Ordering::SeqCst;
        if job == "Supervise"
            && point == crate::persistence::WritePoint::Committed
            && self.armed.swap(false, SeqCst)
        {
            self.held.store(true, SeqCst);
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while !self.released.load(SeqCst) && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[tokio::test]
async fn a_turn_settled_after_its_steps_verdict_waits_for_the_next_step() -> R {
    // M2T08R-354 (decisions 2 and 5, v17): the turn of a probe settles between its step's commit and that step's
    // disposal job; the disposal leaves its answer (its end is past the step's cursor) and the next step judges it on
    // the working run: stale by construction, re-triggered once.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let hooks = std::sync::Arc::new(HoldAfterStep::default());
    let path = dir.path().join(".hoh/state.db");
    let store = std::sync::Arc::new(Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            clock: Some(StoreClock(clock.clone())),
            faults: hooks.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?);
    exec(
        &path,
        &format!(
            "{WORLD} INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
               ('F', 'R', 's3', 'READY', 1, 'developer', 0, 50);"
        ),
    )?;
    let (probe, w, ms) = probing(&store, &clock, &path).await?;
    let revision = u64::try_from(run_state(&path, "R")?.1)?;
    let nonce = nonce_of(&path, &probe.attempt_id)?;
    let dispatch = json!({"kind": "dispatch", "task_id": "F", "role": "developer"});
    observed(
        &store,
        &clock,
        &probe.attempt_id,
        ms + 100,
        &[line(
            &nonce,
            output("m1", "decision", &w, &probe.attempt_id, revision, dispatch),
        )],
    )
    .await?;
    hooks.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let stepping = {
        let store = store.clone();
        let at = context(&clock, ms + 200);
        tokio::spawn(async move { store.supervise("R", at).await })
    };
    while !hooks.held.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let settling = {
        let store = store.clone();
        let attempt = probe.attempt_id.clone();
        tokio::spawn(async move {
            settled(&store, &attempt, ms + 300)
                .await
                .map_err(|e| e.to_string())
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    hooks
        .released
        .store(true, std::sync::atomic::Ordering::SeqCst);
    stepping.await??;
    settling.await??;
    assert!(ends(&path)?.is_empty(), "settled after its step's verdict");
    store.supervise("R", context(&clock, ms + 400)).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_array(state, reason_code) FROM decisions"
        )?,
        json!(["REJECTED", "STALE_REVISION"])
    );
    assert_eq!(retriggers(&path)?.len(), 1);
    Ok(())
}

// Implementation review round 5 (docs/adr/ADR-025.md v20: the horizon pinned by every reader of what lies behind it).

#[tokio::test]
async fn an_auth_recovery_by_a_closed_wakes_turn_survives_the_horizon() -> R {
    // M2T08R-400 (decisions 2 and 5, v20): A's turn fails (transient), B's (integrity) fails for Auth: BLOCKED. Past
    // the cooldown, both aged, the probe goes to the older A and settles: available again. A is closed while B is still
    // owed; the horizon must not leave A's settled turn behind, or the next steps would find B's Auth failure with no
    // recovery after it and block again.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "a", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("A allocated")?;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, TRANSIENT).await?;
    let b = integrity(&store, &clock, "R", "D", "b", 3600).await?;
    store.supervise("R", context(&clock, 3700)).await?;
    let bt = store
        .allocate_supervision("p1", context(&clock, 3700))
        .await?
        .ok_or("B allocated")?;
    assert_eq!(bt.wake, b);
    run_turn(
        &store,
        &clock,
        &bt.attempt_id,
        3800,
        false,
        crate::retry::FailureClass::Auth,
    )
    .await?;
    login_recovered(&store, &path).await?;
    store.supervise("R", context(&clock, 4500)).await?;
    store
        .allocate_supervision("p1", context(&clock, 4500))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    let ms = 17 * 60_000;
    store.supervise("R", context(&clock, ms)).await?;
    let probe = store
        .allocate_supervision("p1", context(&clock, ms))
        .await?
        .ok_or("the probe")?;
    assert_ne!(probe.wake, b, "the older wake is probed");
    run_turn(&store, &clock, &probe.attempt_id, ms + 100, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, ms + 1000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    store
        .allocate_supervision("p1", context(&clock, ms + 1000))
        .await?;
    store.supervise("R", context(&clock, ms + 2000)).await?;
    store.supervise("R", context(&clock, ms + 3000)).await?;
    assert_eq!(
        blocked(&path)?.0,
        "RUNNING",
        "no new failure, no new blocking"
    );
    Ok(())
}

#[tokio::test]
async fn a_superseded_wakes_waiting_output_holds_the_horizon_until_it_is_disposed_of() -> R {
    // M2T08R-401 (decisions 2, 3 and 8, v20): a turn's output recorded at its OBSERVED work, then its run cancelled and
    // the turn ended without settling: the step supersedes the wake but the horizon stays before the waiting output, so
    // a disposal after a restart (a fresh job) still gives it its one end (superseded) before the run is closed.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    observed(
        &store,
        &clock,
        &a.attempt_id,
        3100,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    exec(
        &path,
        &format!(
            "UPDATE runs SET state = 'CANCEL_REQUESTED' WHERE run_id = 'R';
             UPDATE attempts SET state = 'CANCELLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = '{}';",
            a.attempt_id
        ),
    )?;
    let mut conn = Connection::open(&path)?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    super::super::supervise::step(&mut conn, "R", &context(&clock, 4000), &ctx)?;
    assert_eq!(
        super::super::outputs::waiting(&conn, "R")?.len(),
        1,
        "the output still waits for its end"
    );
    store.supervise("R", context(&clock, 5000)).await?;
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "superseded".to_owned()
        )]
    );
    Ok(())
}

// Implementation review round 6 (the converged round's small fixes).

#[tokio::test]
async fn a_recent_invalid_answer_stays_in_the_summary_after_the_horizon_passes_it() -> R {
    // M2T08R-501, -551 (decision 7): a turn's invalid answer (not JSON) is among the recent rejections the next turns are
    // shown, also once later turns have settled and the horizon has moved past its wake.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let mut ms = 0;
    let mut shown = Vec::new();
    for n in 0..3 {
        wake(&store, &clock, "R", "D", &format!("fp{n}"), ms).await?;
        let a = store
            .allocate_supervision("p1", context(&clock, ms + 2100))
            .await?
            .ok_or("allocated")?;
        let s = store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|d| d.attempt_id == a.attempt_id)
            .and_then(|d| d.assignment.supervision)
            .ok_or("no supervision input")?;
        shown.push(
            s.summary["recent_rejections"]
                .as_array()
                .map_or(0, Vec::len),
        );
        let lines = if n == 0 {
            vec!["not json".to_owned()]
        } else {
            Vec::new()
        };
        bridged_turn(&store, &clock, &a.attempt_id, ms + 2200, true, &lines).await?;
        store.supervise("R", context(&clock, ms + 3000)).await?;
        ms += 10_000;
    }
    assert!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.horizon'"
        )?
        .as_i64()
        .is_some_and(|n| n >= 1)
    );
    assert_eq!(shown, [0, 1, 1], "the invalid answer stays recent");
    Ok(())
}

#[tokio::test]
async fn the_last_settled_turns_wake_is_kept_not_the_latest_woken_wake_with_one() -> R {
    // M2T08R-553 (v20's readers table): X (integrity) settles first, S fails, Y fails for Auth, the probe of the older S
    // settles: the wake kept is S's (the last SETTLED turn's), not X's (woken later): no new blocking after recovery.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let s = wake(&store, &clock, "R", "D", "s", 0).await?;
    let x = integrity(&store, &clock, "R", "D", "x", 2100).await?;
    clock.set(2200);
    event(
        &store,
        "R",
        "R/y",
        "need_decision",
        json!({"task_id": "D", "fingerprint": "y"}),
    )
    .await?;
    store.supervise("R", context(&clock, 4200)).await?;
    let xt = store
        .allocate_supervision("p1", context(&clock, 4300))
        .await?
        .ok_or("X allocated")?;
    assert_eq!(xt.wake, x);
    run_turn(&store, &clock, &xt.attempt_id, 4300, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, 4400)).await?;
    let st = store
        .allocate_supervision("p1", context(&clock, 4400))
        .await?
        .ok_or("S allocated")?;
    assert_eq!(st.wake, s);
    run_turn(&store, &clock, &st.attempt_id, 4400, false, TRANSIENT).await?;
    store.supervise("R", context(&clock, 4500)).await?;
    let yt = store
        .allocate_supervision("p1", context(&clock, 4500))
        .await?
        .ok_or("Y allocated")?;
    run_turn(
        &store,
        &clock,
        &yt.attempt_id,
        4500,
        false,
        crate::retry::FailureClass::Auth,
    )
    .await?;
    login_recovered(&store, &path).await?;
    store.supervise("R", context(&clock, 5000)).await?;
    store
        .allocate_supervision("p1", context(&clock, 5000))
        .await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    let ms = 17 * 60_000;
    store.supervise("R", context(&clock, ms)).await?;
    let probe = store
        .allocate_supervision("p1", context(&clock, ms))
        .await?
        .ok_or("the probe")?;
    assert_eq!(probe.wake, s, "the older S is probed");
    run_turn(&store, &clock, &probe.attempt_id, ms + 100, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, ms + 1000)).await?;
    store
        .allocate_supervision("p1", context(&clock, ms + 1000))
        .await?;
    store.supervise("R", context(&clock, ms + 2000)).await?;
    store.supervise("R", context(&clock, ms + 3000)).await?;
    assert_eq!(
        blocked(&path)?.0,
        "RUNNING",
        "no new failure, no new blocking"
    );
    Ok(())
}

#[tokio::test]
async fn an_output_whose_disposal_fails_three_times_ends_internal() -> R {
    // M2T08R-554 (decision 8): a disposal failing for a reason other than the data is counted (output_failed n 1, 2,
    // 3) and the third ends the output invalid INTERNAL; the run's steps go on.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    bridged_turn(
        &store,
        &clock,
        &a.attempt_id,
        3100,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w, &a.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    exec(&path, "ALTER TABLE decisions RENAME TO decisions_away;")?;
    for n in 0..3 {
        store
            .supervise("R", context(&clock, 4000 + n * 1000))
            .await?;
    }
    exec(&path, "ALTER TABLE decisions_away RENAME TO decisions;")?;
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(json_extract(payload_json, '$.n')) FROM events WHERE kind = 'supervisor.output_failed'"
        )?,
        json!([1, 2, 3])
    );
    assert_eq!(
        ends(&path)?,
        [(
            format!("{}/output/0", a.attempt_id),
            "invalid:INTERNAL".to_owned()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_supervision_turn_refused_for_its_context_makes_its_commander_unavailable_at_once() -> R {
    // docs/adr/ADR-026.md decision 9 (M2T09D-01, -52): a turn the executor refused deterministically (class Decision:
    // CONTEXT_BUDGET_TOO_SMALL) is not retried by backoff: its Commander is unavailable at once for `context`, the run
    // BLOCKED; a half-open probe is allowed as for a capability failure, and a turn of the epoch that settles recovers.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(
        &store,
        &clock,
        &a.attempt_id,
        3000,
        false,
        crate::retry::FailureClass::Decision,
    )
    .await?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!(["supervisor.unavailable", ["context"]]))
    );
    // The record names the refused turn (M2T09R-05, -55).
    let refused: String = Connection::open(&path)?.query_row(
        "SELECT json_extract(payload_json, '$.refused_attempt') FROM events WHERE kind = 'supervisor.unavailable' \
         ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(refused, a.attempt_id);
    // No turn by backoff meanwhile; past the cooldown one probe, which settles and recovers.
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 5000))
            .await?
            .is_none()
    );
    let later = 4000 + crate::retry::CAP.as_millis() as u64 + 1000;
    let probe = store
        .allocate_supervision("p1", context(&clock, later))
        .await?
        .ok_or("a probe past the cooldown")?;
    run_turn(
        &store,
        &clock,
        &probe.attempt_id,
        later,
        true,
        crate::retry::FailureClass::Decision,
    )
    .await?;
    store.supervise("R", context(&clock, later + 1000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    // Unavailable later for another reason: the record names no refused turn (it was cleared by the settle, -159).
    exec(
        &path,
        "UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'AGENT_UNAVAILABLE' WHERE run_id = 'R' AND role = 'commander';",
    )?;
    wake(&store, &clock, "R", "D", "fp2", later + 2000).await?;
    store.supervise("R", context(&clock, later + 9000)).await?;
    let (reasons, refused): (String, Option<String>) = Connection::open(&path)?.query_row(
        "SELECT json_extract(payload_json, '$.reasons'), json_extract(payload_json, '$.refused_attempt') FROM events \
         WHERE kind = 'supervisor.unavailable' ORDER BY seq DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((reasons.as_str(), refused), ("[\"binding_blocked\"]", None));
    Ok(())
}

#[tokio::test]
async fn a_probe_refused_again_is_the_turn_its_records_unavailability_names() -> R {
    // M2T09R-101 (docs/adr/ADR-026.md decision 9): the record names the latest refused turn, so its diagnosis leads to
    // the refusal (and its required and available) that holds the Commander now.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    run_turn(
        &store,
        &clock,
        &a.attempt_id,
        3000,
        false,
        crate::retry::FailureClass::Decision,
    )
    .await?;
    store.supervise("R", context(&clock, 4000)).await?;
    let later = 4000 + crate::retry::CAP.as_millis() as u64 + 1000;
    let probe = store
        .allocate_supervision("p1", context(&clock, later))
        .await?
        .ok_or("a probe past the cooldown")?;
    run_turn(
        &store,
        &clock,
        &probe.attempt_id,
        later,
        false,
        crate::retry::FailureClass::Decision,
    )
    .await?;
    store.supervise("R", context(&clock, later + 1000)).await?;
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    let refused: String = Connection::open(&path)?.query_row(
        "SELECT json_extract(payload_json, '$.refused_attempt') FROM events WHERE kind = 'supervisor.unavailable' \
         ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(refused, probe.attempt_id);
    Ok(())
}

// docs/adr/ADR-030.md decision 11 (Commander, M2T15D-05, -51, -53): the supervision class table's `model`, and the
// allocation deferred while the Commander's agent is not verified.

/// Staffing unblocks run R's commander binding at its epoch (docs/adr/ADR-030.md decision 4): its agent usable again
/// and its session fresh, as under a revision its exclusion record does not apply to (decision 6).
async fn staffing_unblocks(store: &Store, path: &PathBuf) -> R {
    let binding = value(
        path,
        "SELECT json_array(agent, role_epoch) FROM role_bindings WHERE run_id = 'R' AND role = 'commander'",
    )?;
    assert!(
        store
            .staff(crate::persistence::StaffChange {
                run_id: "R".to_owned(),
                role: "commander".to_owned(),
                role_epoch: binding[1].as_i64().ok_or("an epoch")?,
                agent: binding[0].as_str().ok_or("an agent")?.to_owned(),
                write: crate::persistence::StaffWrite::Unblock,
            })
            .await?,
        "the commander binding was not blocked"
    );
    Ok(())
}

#[tokio::test]
async fn a_model_failure_holds_its_commander_unavailable_until_a_turn_of_its_epoch_settles() -> R {
    // docs/adr/ADR-030.md decision 11 (the supervision class table): a supervision turn failing for its model holds
    // `model` on the current epoch, as `capability` does. The failure blocks the binding too (decision 6, M2T15D-05),
    // so both reasons stand; staffing unblocking the binding leaves `model`, the run BLOCKED and no ordinary turn;
    // past the cooldown a probe is allowed, and its SETTLED turn recovers.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let model = crate::retry::FailureClass::Model;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, model).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(
        blocked(&path)?.1,
        json!(["COMMANDER_UNAVAILABLE", "NEED_DECISION"])
    );
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!([
            "supervisor.unavailable",
            ["binding_blocked", "model"]
        ]))
    );
    staffing_unblocks(&store, &path).await?;
    store.supervise("R", context(&clock, 5000)).await?;
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!(["supervisor.unavailable", ["model"]])),
        "held on the epoch after its binding is unblocked"
    );
    assert_eq!(blocked(&path)?.0, "BLOCKED");
    assert!(
        store
            .allocate_supervision("p1", context(&clock, 6000))
            .await?
            .is_none(),
        "no turn within the cooldown"
    );
    let later = 5000 + crate::retry::CAP.as_millis() as u64 + 1000;
    let probe = store
        .allocate_supervision("p1", context(&clock, later))
        .await?
        .ok_or("a probe past the cooldown")?;
    run_turn(&store, &clock, &probe.attempt_id, later, true, TRANSIENT).await?;
    store.supervise("R", context(&clock, later + 1000)).await?;
    assert_eq!(
        blocked(&path)?,
        ("RUNNING".to_owned(), json!([]), Vec::<String>::new())
    );
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!(["supervisor.available", null]))
    );
    Ok(())
}

#[tokio::test]
async fn a_model_unavailability_ends_with_its_commanders_epoch() -> R {
    // docs/adr/ADR-030.md decision 11: `model` is the current epoch's; a switch to another agent at the next epoch
    // (staffing's fallback, decision 5) ends it, and the wake is given a turn at the new epoch.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let model = crate::retry::FailureClass::Model;
    run_turn(&store, &clock, &a.attempt_id, 3000, false, model).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!([
            "supervisor.unavailable",
            ["binding_blocked", "model"]
        ]))
    );
    exec(
        &path,
        // The switch: the next epoch bound to another agent, ACTIVE, with its own session (decisions 4 and 5).
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sc3', 'claude', 'commander', '1', '{}');
         UPDATE role_bindings SET agent = 'claude', session_id = 'sc3', role_epoch = 2, state = 'ACTIVE',
           blocked_reason = NULL, missing_json = '[]' WHERE run_id = 'R' AND role = 'commander';",
    )?;
    store.supervise("R", context(&clock, 5000)).await?;
    assert_eq!(blocked(&path)?.0, "RUNNING");
    assert_eq!(
        unavailable(&path)?.last().cloned(),
        Some(json!(["supervisor.available", null]))
    );
    let next = store
        .allocate_supervision("p1", context(&clock, 6000))
        .await?
        .ok_or("allocated at the new epoch")?;
    assert_eq!(next.wake, w);
    Ok(())
}

/// A context at `ms` whose registry's look finds codex (the Commander's agent in [`WORLD`]) available and logged in,
/// verified by its compat suite or not.
fn codex_looked(clock: &TestClock, ms: u64, verified: bool) -> Context {
    Context {
        observations: Some(
            [(
                "codex".to_owned(),
                crate::decision::Observation {
                    host_epoch: 1,
                    n: 1,
                    available: true,
                    logged_in: true,
                    verified,
                },
            )]
            .into_iter()
            .collect(),
        ),
        ..context(clock, ms)
    }
}

#[tokio::test]
async fn compat_deferral_does_not_count_toward_the_limit() -> R {
    // docs/adr/ADR-030.md decision 11 (-53, -51): with its agent not verified, an active Commander's owed wake is not
    // allocated: one supervisor.deferred{COMPAT_UNVERIFIED} (once per reason and epoch since the last allocation). It
    // waits for something that resolves itself, so it is not `inactive`: 31 minutes on, the Commander is still
    // available and the run not BLOCKED for it; once verified, the wake is allocated.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    for ms in [3000, 4000] {
        assert!(
            store
                .allocate_supervision("p1", codex_looked(&clock, ms, false))
                .await?
                .is_none()
        );
    }
    assert_eq!(deferred(&path)?, ["COMPAT_UNVERIFIED"]);
    let past = 3000 + 31 * 60_000;
    store
        .supervise("R", codex_looked(&clock, past, false))
        .await?;
    assert!(
        store
            .allocate_supervision("p1", codex_looked(&clock, past, false))
            .await?
            .is_none()
    );
    assert_eq!(deferred(&path)?, ["COMPAT_UNVERIFIED"], "exactly one");
    assert_eq!(
        blocked(&path)?,
        ("RUNNING".to_owned(), json!([]), Vec::<String>::new())
    );
    assert!(
        unavailable(&path)?.is_empty(),
        "not inactive, nor unavailable otherwise"
    );
    let a = store
        .allocate_supervision("p1", codex_looked(&clock, past + 1000, true))
        .await?
        .ok_or("allocated once verified")?;
    assert_eq!(a.wake, w);
    Ok(())
}

#[tokio::test]
async fn a_commander_whose_agent_the_looks_lack_is_deferred_and_one_without_looks_is_not() -> R {
    // docs/adr/ADR-030.md decision 11 (-53): observations given without the Commander's agent (not looked at, so not
    // known verified) defer its wake as an unverified one; a host with no registry (observations None, no gate) does
    // not defer.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let unlooked = Context {
        observations: Some(Default::default()),
        ..context(&clock, 3000)
    };
    assert!(store.allocate_supervision("p1", unlooked).await?.is_none());
    assert_eq!(deferred(&path)?, ["COMPAT_UNVERIFIED"]);
    let a = store
        .allocate_supervision("p1", context(&clock, 4000))
        .await?
        .ok_or("allocated without observations")?;
    assert_eq!(a.wake, w);
    Ok(())
}

#[tokio::test]
async fn an_unverified_commander_is_not_preempted_for() -> R {
    // docs/adr/ADR-030.md decision 11 with docs/adr/ADR-025.md decision 3 (M2T08R-08: the preempt's condition is the
    // replacement's allocation): while the Commander's agent is not verified the integrity wake could not be given a
    // turn, so it does not preempt the turn in flight.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    wake(&store, &clock, "R", "D", "w", 0).await?;
    store
        .allocate_supervision("p1", codex_looked(&clock, 3000, true))
        .await?
        .ok_or("allocated")?;
    clock.set(4000);
    event(
        &store,
        "R",
        "R/integrity",
        "integrity_violation",
        json!({"task_id": "D", "reason": "x", "fingerprint": "iv/x"}),
    )
    .await?;
    store
        .supervise("R", codex_looked(&clock, 4000, false))
        .await?;
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.preempt'"
        )?,
        json!(0)
    );
    Ok(())
}

#[tokio::test]
async fn a_judge_that_blocks_before_the_horizon_moves_still_ends_its_step_with_the_run_result() -> R
{
    // docs/adr/ADR-031.md decision 3 (M2T13D-201): the run.result is the last event of its transaction whatever writes
    // after the move into E. Three wakes answered and closed, the horizon not yet past them; a fourth owed while the
    // Commander's agent is gone: one step's transaction judges the run BLOCKED (COMMANDER_UNAVAILABLE) and then moves
    // the horizon (BLOCKED holds nothing back), and its run.result comes last, after supervisor.horizon.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let mut ms = 0;
    for n in 0..3 {
        wake(&store, &clock, "R", "D", &format!("fp{n}"), ms).await?;
        let a = store
            .allocate_supervision("p1", context(&clock, ms + 2100))
            .await?
            .ok_or("allocated")?;
        run_turn(&store, &clock, &a.attempt_id, ms + 2200, true, TRANSIENT).await?;
        ms += 10_000;
    }
    clock.set(ms);
    event(
        &store,
        "R",
        "R/fp3",
        "need_decision",
        json!({"task_id": "D", "fingerprint": "fp3"}),
    )
    .await?;
    let before = value(&path, "SELECT max(seq) FROM events")?;
    store.supervise("R", agent_gone(&clock, ms + 2000)).await?;
    let conn = Connection::open(&path)?;
    let mut statement = conn.prepare("SELECT kind FROM events WHERE seq > ?1 ORDER BY seq")?;
    let kinds: Vec<String> = statement
        .query_map([before.as_i64().unwrap_or(0)], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let at = |kind: &str| kinds.iter().position(|k| k == kind);
    let (blocked, judged, horizon, result) = (
        at("run.blocked"),
        at("supervisor.blocked"),
        at("supervisor.horizon"),
        at("run.result"),
    );
    assert!(
        blocked.is_some() && judged.is_some() && blocked.max(judged) < horizon && horizon < result,
        "{kinds:?}"
    );
    assert_eq!(result, Some(kinds.len() - 1), "{kinds:?}");
    let state: String = conn.query_row(
        "SELECT json_extract(payload_json, '$.state') || '/' || json_extract(payload_json, '$.blocked_reason') \
         FROM events WHERE kind = 'run.result'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(state, "BLOCKED/COMMANDER_UNAVAILABLE");
    Ok(())
}

/// R's two generations of wakes (docs/adr/ADR-031.md M2T13D-04): W1 answered, its output disposed of; W2's turn SETTLED
/// with two outputs still to dispose of; no step since, so the horizon is not past W1. The output ids of W2.
async fn two_generations(store: &Store, clock: &TestClock, path: &PathBuf) -> R<Vec<String>> {
    let w1 = wake(store, clock, "R", "D", "fp1", 0).await?;
    let a1 = store
        .allocate_supervision("p1", context(clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(path, &a1.attempt_id)?;
    bridged_turn(
        store,
        clock,
        &a1.attempt_id,
        3200,
        true,
        &[line(
            &nonce,
            output("m1", "decision", &w1, &a1.attempt_id, 1, assumption()),
        )],
    )
    .await?;
    store.supervise("R", context(clock, 4000)).await?;
    let w2 = wake(store, clock, "R", "D", "fp2", 10_000).await?;
    let a2 = store
        .allocate_supervision("p1", context(clock, 13_000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(path, &a2.attempt_id)?;
    bridged_turn(
        store,
        clock,
        &a2.attempt_id,
        13_200,
        true,
        &[
            line(
                &nonce,
                output("m2", "decision", &w2, &a2.attempt_id, 1, assumption()),
            ),
            line(
                &nonce,
                output("m3", "decision", &w2, &a2.attempt_id, 1, assumption()),
            ),
        ],
    )
    .await?;
    Ok(vec![
        format!("{}/output/0", a2.attempt_id),
        format!("{}/output/1", a2.attempt_id),
    ])
}

#[tokio::test]
async fn a_held_runs_steps_never_move_its_horizon_past_an_answered_wake() -> R {
    // docs/adr/ADR-031.md decision 4 (M2T13D-04), the test plan's guard (e): with two generations of wakes, a run that
    // goes INCOMPLETE (its result published), PAUSE_REQUESTED or PAUSED has steps and disposals that write nothing of
    // supervision: no supervisor.horizon past W1, W2's outputs still to dispose of, over this and three more ticks.
    use crate::persistence::{Change, StateCas};
    use crate::protocol::RunState;
    for through in [
        vec![RunState::Incomplete],
        vec![RunState::PauseRequested],
        vec![RunState::PauseRequested, RunState::Paused],
    ] {
        let dir = tempfile::tempdir()?;
        let clock = std::sync::Arc::new(TestClock::default());
        let (store, path) = open(&dir, &clock)?;
        exec(&path, WORLD)?;
        exec(
            &path,
            "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';",
        )?;
        let waiting = two_generations(&store, &clock, &path).await?;
        let horizons = value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.horizon'",
        )?;
        for to in &through {
            let revision = run_state(&path, "R")?.1;
            store
                .commit(Commit {
                    cas: vec![StateCas {
                        id: "R".to_owned(),
                        expected_revision: revision,
                        change: Change::Run(*to),
                    }],
                    ..Commit::default()
                })
                .await?;
        }
        let stopped = value(&path, "SELECT max(seq) FROM events")?;
        for tick in 0..4 {
            let stepped = store
                .supervise("R", context(&clock, 20_000 + tick * 1000))
                .await;
            assert!(stepped.is_ok(), "{through:?}: {stepped:?}");
        }
        assert_eq!(
            value(
                &path,
                &format!(
                    "SELECT json_group_array(kind) FROM events WHERE run_id = 'R' AND seq > {stopped} \
                     AND kind LIKE 'supervisor.%'"
                )
            )?,
            json!([]),
            "{through:?}"
        );
        assert_eq!(
            value(
                &path,
                "SELECT count(*) FROM events WHERE kind = 'supervisor.horizon'"
            )?,
            horizons,
            "{through:?}"
        );
        let conn = Connection::open(&path)?;
        let still: Vec<String> = crate::persistence::outputs::waiting(&conn, "R")?
            .into_iter()
            .map(|w| w.output_id)
            .collect();
        assert_eq!(still, waiting, "{through:?}");
    }
    Ok(())
}

/// R's run state moved by the store's writer through `through`, each move a commit of its own.
async fn move_run(store: &Store, path: &PathBuf, through: &[crate::protocol::RunState]) -> R {
    for to in through {
        let revision = run_state(path, "R")?.1;
        store
            .commit(Commit {
                cas: vec![crate::persistence::StateCas {
                    id: "R".to_owned(),
                    expected_revision: revision,
                    change: crate::persistence::Change::Run(*to),
                }],
                ..Commit::default()
            })
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_end_folds_the_runs_supervision_into_its_commit_and_nothing_follows() -> R {
    // docs/adr/ADR-031.md decision 4 ("尾部并入终态的提交"; the test plan's guard): a run with Commander turns, a PENDING
    // trigger and outputs of its last turn still waiting ends COMPLETED, FAILED or CANCELLED: the end commit holds, in
    // order, its own events, supervisor.superseded, the outputs' output_disposed{superseded}, supervisor.closed and its
    // run.result last; then no step picks it, nothing more of it is written, and its close is no longer due. A run never
    // supervised ends with no supervisor.closed.
    use crate::protocol::RunState;
    for (from, through) in [
        ("VERIFYING", vec![RunState::Completed]),
        ("RUNNING", vec![RunState::Failed]),
        (
            "RUNNING",
            vec![RunState::CancelRequested, RunState::Cancelled],
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let clock = std::sync::Arc::new(TestClock::default());
        let (store, path) = open(&dir, &clock)?;
        exec(&path, WORLD)?;
        exec(
            &path,
            "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';",
        )?;
        let waiting = two_generations(&store, &clock, &path).await?;
        // A wake taken in by a step, not due yet: a PENDING trigger, the cursor past it (no disposal since).
        clock.set(30_000);
        event(
            &store,
            "R",
            "R/fp3",
            "need_decision",
            json!({"task_id": "D", "fingerprint": "fp3"}),
        )
        .await?;
        exec(
            &path,
            "INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, spec_id, severity, event_seqs_json, \
             first_seq, last_seq, due_at, state, created_at) SELECT 'R/trigger/fp3', 'R', 'fp3', 's3', 'normal', \
             json_array(seq), seq, seq, '2100-01-01T00:00:00.000Z', 'PENDING', '2027-01-15T08:00:30.000Z' \
             FROM events WHERE event_id = 'R/fp3';
             INSERT INTO supervisor_cursor(run_id, last_handled_seq) SELECT 'R', seq FROM events WHERE event_id = 'R/fp3'
               ON CONFLICT(run_id) DO UPDATE SET last_handled_seq = excluded.last_handled_seq;",
        )?;
        assert_eq!(
            value(
                &path,
                "SELECT count(*) FROM supervisor_triggers WHERE state = 'PENDING'"
            )?,
            json!(1)
        );
        exec(
            &path,
            &format!("UPDATE runs SET state = '{from}' WHERE run_id = 'R';"),
        )?;
        let (last, ending) = through.split_last().ok_or("a move")?;
        move_run(&store, &path, ending).await?;
        let before = value(&path, "SELECT max(seq) FROM events")?;
        move_run(&store, &path, std::slice::from_ref(last)).await?;
        let commit = value(
            &path,
            &format!(
                "SELECT json_group_array(kind || coalesce(':' || json_extract(payload_json, '$.outcome'), '')) \
                 FROM (SELECT * FROM events WHERE seq > {before} ORDER BY seq)"
            ),
        )?;
        assert_eq!(
            commit,
            json!([
                "supervisor.superseded",
                "supervisor.output_disposed:superseded",
                "supervisor.output_disposed:superseded",
                "supervisor.closed",
                "run.result"
            ]),
            "{last:?}"
        );
        let disposed: Vec<String> = Connection::open(&path)?
            .prepare(&format!(
                "SELECT json_extract(payload_json, '$.output_id') FROM events WHERE seq > {before} \
                 AND kind = 'supervisor.output_disposed' ORDER BY seq"
            ))?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(disposed, waiting, "{last:?}");
        let after = value(&path, "SELECT max(seq) FROM events")?;
        for tick in 0..3 {
            let supervised = store.runner_waiting("p1").await?.supervised;
            assert!(!supervised.contains(&"R".to_owned()), "{last:?}");
            for run in supervised {
                store
                    .supervise(&run, context(&clock, 40_000 + tick * 1000))
                    .await?;
            }
            store
                .allocate_supervision("p1", context(&clock, 40_000 + tick * 1000))
                .await?;
        }
        assert_eq!(
            value(&path, "SELECT max(seq) FROM events")?,
            after,
            "{last:?}"
        );
        let mut conn = Connection::open(&path)?;
        let tx = conn.transaction()?;
        assert_eq!(crate::persistence::supervise::close_due(&tx, "R")?, None);
    }
    // Never supervised: no close.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    move_run(&store, &path, &[RunState::Failed]).await?;
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(kind) FROM events WHERE run_id = 'R'"
        )?,
        json!(["run.result"])
    );
    Ok(())
}

#[tokio::test]
async fn a_disposal_batch_stops_after_the_commit_that_ends_its_run() -> R {
    // docs/adr/ADR-031.md decision 4 (M2T13D-06; the test plan's guard (f)): a turn's three outputs in one batch, the
    // first the Commander's transition_run to FAILED while the run is quiet: the disposal returns Ok; the end commit
    // supersedes the other two and closes the supervision, its run.result last; nothing of the run follows, no Held,
    // no event id twice. The first an INCOMPLETE instead: the other two stay to dispose of (Hold), and no horizon.
    for to in ["FAILED", "INCOMPLETE"] {
        let dir = tempfile::tempdir()?;
        let clock = std::sync::Arc::new(TestClock::default());
        let (store, path) = open(&dir, &clock)?;
        exec(&path, WORLD)?;
        exec(
            &path,
            "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';",
        )?;
        let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
        let a = store
            .allocate_supervision("p1", context(&clock, 3000))
            .await?
            .ok_or("allocated")?;
        let nonce = nonce_of(&path, &a.attempt_id)?;
        bridged_turn(
            &store,
            &clock,
            &a.attempt_id,
            3200,
            true,
            &[
                line(
                    &nonce,
                    output(
                        "m1",
                        "decision",
                        &w,
                        &a.attempt_id,
                        1,
                        json!({"kind": "transition_run", "to_state": to}),
                    ),
                ),
                line(
                    &nonce,
                    output("m2", "decision", &w, &a.attempt_id, 1, assumption()),
                ),
                line(
                    &nonce,
                    output("m3", "decision", &w, &a.attempt_id, 1, assumption()),
                ),
            ],
        )
        .await?;
        let horizons = value(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.horizon'",
        )?;
        let disposed = store.supervise("R", context(&clock, 4000)).await;
        assert!(disposed.is_ok(), "{to}: {disposed:?}");
        assert_eq!(run_state(&path, "R")?.0, to);
        let tail = value(
            &path,
            "SELECT json_group_array(kind || coalesce(':' || json_extract(payload_json, '$.outcome'), '')) \
             FROM (SELECT * FROM events WHERE seq >= (SELECT seq FROM events WHERE kind = 'decision.applied') ORDER BY seq)",
        )?;
        let tail: Vec<String> = serde_json::from_value(tail)?;
        if to == "FAILED" {
            assert_eq!(
                tail.iter().rev().take(4).rev().cloned().collect::<Vec<_>>(),
                [
                    "supervisor.output_disposed:superseded",
                    "supervisor.output_disposed:superseded",
                    "supervisor.closed",
                    "run.result"
                ],
                "{tail:?}"
            );
            assert_eq!(
                ends(&path)?,
                [
                    (
                        format!("{}/output/0", a.attempt_id),
                        "decision.applied".to_owned()
                    ),
                    (
                        format!("{}/output/1", a.attempt_id),
                        "superseded".to_owned()
                    ),
                    (
                        format!("{}/output/2", a.attempt_id),
                        "superseded".to_owned()
                    )
                ]
            );
        } else {
            assert_eq!(
                tail.last().map(String::as_str),
                Some("run.result"),
                "{tail:?}"
            );
            let conn = Connection::open(&path)?;
            assert_eq!(crate::persistence::outputs::waiting(&conn, "R")?.len(), 2);
        }
        let after = value(&path, "SELECT max(seq) FROM events")?;
        store.supervise("R", context(&clock, 5000)).await?;
        assert_eq!(value(&path, "SELECT max(seq) FROM events")?, after, "{to}");
        assert_eq!(
            value(
                &path,
                "SELECT count(*) FROM events WHERE kind = 'supervisor.horizon'"
            )?,
            horizons,
            "{to}"
        );
    }
    Ok(())
}

/// The store's hook that lowers how many unread wake events an end takes in (docs/adr/ADR-031.md decision 4's bound).
#[derive(Debug)]
struct UnreadLimit(i64);

impl crate::persistence::FaultHooks for UnreadLimit {
    fn unread_limit(&self) -> Option<i64> {
        Some(self.0)
    }
}

/// R's end (its run.result's seq) and the triggers whose seqs hold `seq`: (state, superseded before the result).
fn ended_with(path: &PathBuf, seq: i64) -> R<(i64, Value, Value)> {
    let result = value(
        &path.clone(),
        "SELECT max(seq) FROM events WHERE run_id = 'R' AND kind = 'run.result'",
    )?;
    let result = result.as_i64().ok_or("no run.result")?;
    let triggers = value(
        path,
        &format!(
            "SELECT json_group_array(json_array(t.state, (SELECT e.seq < {result} FROM events e \
             WHERE e.event_id = t.trigger_id || '/superseded'))) FROM supervisor_triggers t, json_each(t.event_seqs_json) s \
             WHERE s.value = {seq}"
        ),
    )?;
    let cursor = value(
        path,
        "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'",
    )?;
    Ok((result, triggers, cursor))
}

#[tokio::test]
async fn an_end_takes_in_what_its_supervisor_had_not_and_sets_the_cursor_to_its_result() -> R {
    // docs/adr/ADR-031.md decision 4's (0) and (4) (M2T13D-603, -652; the test plan's 停住之后的写入口 (9)): a wake event
    // the supervisor has not taken in when the run ends — written while it was PAUSED, or in the end commit itself —
    // lands in a trigger SUPERSEDED in the end commit, before its run.result, with no supervisor.woken; the cursor is
    // exactly the run.result's seq; a restart and more steps change nothing.
    use crate::protocol::RunState;
    for paused in [true, false] {
        let dir = tempfile::tempdir()?;
        let clock = std::sync::Arc::new(TestClock::default());
        let (store, path) = open(&dir, &clock)?;
        exec(&path, WORLD)?;
        exec(
            &path,
            "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';",
        )?;
        store.supervise("R", context(&clock, 0)).await?;
        let seq = if paused {
            move_run(&store, &path, &[RunState::PauseRequested, RunState::Paused]).await?;
            event(
                &store,
                "R",
                "R/answered",
                "need_decision",
                json!({"task_id": "D", "fingerprint": "answered"}),
            )
            .await?;
            move_run(&store, &path, &[RunState::CancelRequested]).await?;
            let finished = store
                .finish_cancel("R", json!({}), Default::default(), t(1000))
                .await?;
            assert_eq!(finished, crate::persistence::Finished::Cancelled);
            value(
                &path,
                "SELECT seq FROM events WHERE event_id = 'R/answered'",
            )?
        } else {
            // The end commit's own wake event.
            exec(
                &path,
                "UPDATE runs SET state = 'VERIFYING' WHERE run_id = 'R';",
            )?;
            let revision = run_state(&path, "R")?.1;
            store
                .commit(Commit {
                    cas: vec![crate::persistence::StateCas {
                        id: "R".to_owned(),
                        expected_revision: revision,
                        change: crate::persistence::Change::Run(RunState::Failed),
                    }],
                    events: vec![NewEvent {
                        intent: Intent::Progress,
                        project_id: "p1".to_owned(),
                        event_id: "R/own".to_owned(),
                        run_id: Some("R".to_owned()),
                        kind: crate::kinds::ProducedEventKind::NeedDecision,
                        payload: json!({"task_id": "D", "fingerprint": "own"}),
                    }],
                    ..Commit::default()
                })
                .await?;
            value(&path, "SELECT seq FROM events WHERE event_id = 'R/own'")?
        };
        let seq = seq.as_i64().ok_or("no seq")?;
        let (result, triggers, cursor) = ended_with(&path, seq)?;
        assert_eq!(triggers, json!([["SUPERSEDED", 1]]), "paused {paused}");
        assert_eq!(cursor, json!(result), "paused {paused}");
        assert_eq!(
            value(
                &path,
                &format!(
                    "SELECT count(*) FROM events WHERE kind = 'supervisor.woken' AND seq > {seq}"
                )
            )?,
            json!(0)
        );
        let after = value(&path, "SELECT max(seq) FROM events")?;
        let triggers_after = value(&path, "SELECT count(*) FROM supervisor_triggers")?;
        drop(store);
        let (store, _) = open(&dir, &clock)?;
        for tick in 0..3 {
            for run in store.runner_waiting("p1").await?.supervised {
                store
                    .supervise(&run, context(&clock, 5000 + tick * 1000))
                    .await?;
            }
        }
        assert_eq!(value(&path, "SELECT max(seq) FROM events")?, after);
        assert_eq!(
            value(&path, "SELECT count(*) FROM supervisor_triggers")?,
            triggers_after
        );
        assert_eq!(
            value(
                &path,
                "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'"
            )?,
            json!(result)
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_cancel_with_more_unread_wake_events_than_its_commit_takes_in_waits_for_the_steps() -> R {
    // docs/adr/ADR-031.md decision 4 (M2T13D-700; (9)'s last case, the bound lowered to 1 by the store's hook): two
    // wake events unread, the cancel's last step answers Recovering, writes nothing and leaves the run CANCEL_REQUESTED;
    // once a step has taken them in, the next one ends it, the cursor its run.result's seq.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            clock: Some(StoreClock(clock.clone())),
            faults: std::sync::Arc::new(UnreadLimit(1)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    exec(&path, WORLD)?;
    exec(
        &path,
        "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';",
    )?;
    store.supervise("R", context(&clock, 0)).await?;
    for fp in ["x", "y"] {
        event(
            &store,
            "R",
            &format!("R/{fp}"),
            "need_decision",
            json!({"task_id": "D", "fingerprint": fp}),
        )
        .await?;
    }
    move_run(&store, &path, &[crate::protocol::RunState::CancelRequested]).await?;
    let before = value(&path, "SELECT max(seq) FROM events")?;
    let waiting = store
        .finish_cancel("R", json!({}), Default::default(), t(1000))
        .await?;
    assert_eq!(waiting, crate::persistence::Finished::Recovering);
    assert_eq!(value(&path, "SELECT max(seq) FROM events")?, before);
    assert_eq!(run_state(&path, "R")?.0, "CANCEL_REQUESTED");
    store.supervise("R", context(&clock, 2000)).await?;
    let finished = store
        .finish_cancel("R", json!({}), Default::default(), t(3000))
        .await?;
    assert_eq!(finished, crate::persistence::Finished::Cancelled);
    let result = value(
        &path,
        "SELECT max(seq) FROM events WHERE kind = 'run.result'",
    )?;
    assert_eq!(
        value(
            &path,
            "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'"
        )?,
        result
    );
    Ok(())
}

/// A PENDING trigger of R, due at `due`, as a step that took in `R/<fp>` leaves it (its cursor past the event).
async fn pending_trigger(
    store: &Store,
    clock: &TestClock,
    path: &PathBuf,
    fp: &str,
    due: &str,
) -> R {
    event(
        store,
        "R",
        &format!("R/{fp}"),
        "need_decision",
        json!({"task_id": "D", "fingerprint": fp}),
    )
    .await?;
    let _ = clock;
    exec(
        path,
        &format!(
            "INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, spec_id, severity, event_seqs_json, \
             first_seq, last_seq, due_at, state, created_at) SELECT 'R/trigger/{fp}', 'R', '{fp}', 's3', 'normal', \
             json_array(seq), seq, seq, '{due}', 'PENDING', '2027-01-15T08:00:30.000Z' FROM events WHERE event_id = 'R/{fp}';
             INSERT INTO supervisor_cursor(run_id, last_handled_seq) SELECT 'R', seq FROM events WHERE event_id = 'R/{fp}'
               ON CONFLICT(run_id) DO UPDATE SET last_handled_seq = excluded.last_handled_seq;"
        ),
    )
}

#[tokio::test]
async fn an_incomplete_run_keeps_its_trigger_and_outputs_while_supervision_and_pace_tick() -> R {
    // docs/adr/ADR-031.md test plan, the guard's (a): a run with a PENDING trigger (due) and outputs still to dispose of
    // goes INCOMPLETE (published); three ticks of the supervisor (its step, its disposal and close) and the pace write
    // nothing of it: the trigger stays PENDING, the outputs stay to dispose of.
    use crate::protocol::RunState;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    exec(
        &path,
        "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';",
    )?;
    let waiting = two_generations(&store, &clock, &path).await?;
    pending_trigger(&store, &clock, &path, "fp3", "2000-01-01T00:00:00.000Z").await?;
    move_run(&store, &path, &[RunState::Incomplete]).await?;
    let after = value(&path, "SELECT max(seq) FROM events")?;
    for tick in 0..3 {
        let at = 40_000 + tick * 1000;
        store.pace_run("R", context(&clock, at)).await?;
        store.supervise("R", context(&clock, at)).await?;
        store
            .allocate_supervision("p1", context(&clock, at))
            .await?;
    }
    assert_eq!(value(&path, "SELECT max(seq) FROM events")?, after);
    assert_eq!(
        value(
            &path,
            "SELECT state FROM supervisor_triggers WHERE trigger_id = 'R/trigger/fp3'"
        )?,
        json!("PENDING")
    );
    let conn = Connection::open(&path)?;
    let still: Vec<String> = crate::persistence::outputs::waiting(&conn, "R")?
        .into_iter()
        .map(|w| w.output_id)
        .collect();
    assert_eq!(still, waiting);
    Ok(())
}

#[tokio::test]
async fn a_pause_lets_the_attempt_in_flight_end_and_holds_the_supervision_until_paused() -> R {
    // docs/adr/ADR-031.md test plan, the guard's (g) (M2T13D-102): Developer attempt A runs when the run goes
    // PAUSE_REQUESTED; it then ends as usual (its effect, its end, its task's move are written), while the supervisor's
    // ticks write nothing of supervision (no horizon, no disposal, no trigger fired); pause_step then writes run.paused
    // and PAUSED's run.result.
    use crate::protocol::RunState;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let waiting = two_generations(&store, &clock, &path).await?;
    pending_trigger(&store, &clock, &path, "fp3", "2000-01-01T00:00:00.000Z").await?;
    move_run(&store, &path, &[RunState::PauseRequested]).await?;
    let paused_at = value(&path, "SELECT max(seq) FROM events")?;
    assert_eq!(
        store.pause_step("R", t(40_000)).await?,
        crate::persistence::PauseStep::Running(1)
    );
    store
        .runner_effect(
            "A",
            "A/work",
            crate::reconcile::EffectState::Started,
            crate::reconcile::EffectState::Committed,
            json!({}),
        )
        .await?;
    assert!(
        store
            .runner_finished(
                "A",
                crate::persistence::Ending {
                    success: true,
                    detail: "done".to_owned(),
                    class: TRANSIENT,
                    at: t(41_000),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    for tick in 0..3 {
        store
            .supervise("R", context(&clock, 42_000 + tick * 1000))
            .await?;
    }
    assert_eq!(
        store.pause_step("R", t(46_000)).await?,
        crate::persistence::PauseStep::Paused
    );
    let kinds: Vec<String> = serde_json::from_value(value(
        &path,
        &format!(
            "SELECT json_group_array(kind) FROM (SELECT kind FROM events WHERE run_id = 'R' AND seq > {paused_at} ORDER BY seq)"
        ),
    )?)?;
    assert!(kinds.iter().any(|k| k == "attempt.moved"), "{kinds:?}");
    assert!(kinds.iter().any(|k| k.starts_with("task.")), "{kinds:?}");
    assert!(
        !kinds.iter().any(|k| k.starts_with("supervisor.")),
        "{kinds:?}"
    );
    assert_eq!(
        kinds
            .iter()
            .rev()
            .take(2)
            .rev()
            .cloned()
            .collect::<Vec<_>>(),
        ["run.paused", "run.result"],
        "{kinds:?}"
    );
    assert_eq!(
        value(
            &path,
            "SELECT state FROM supervisor_triggers WHERE trigger_id = 'R/trigger/fp3'"
        )?,
        json!("PENDING")
    );
    let conn = Connection::open(&path)?;
    assert_eq!(
        crate::persistence::outputs::waiting(&conn, "R")?.len(),
        waiting.len()
    );
    Ok(())
}

/// R's command `id` of `kind` with `target`, at R's revision now.
fn r_command(
    path: &PathBuf,
    id: &str,
    kind: &str,
    event: &str,
    target: crate::persistence::RunTarget,
) -> R<crate::persistence::SubmitCommand> {
    Ok(crate::persistence::SubmitCommand {
        command_id: id.to_owned(),
        idempotency_key: format!("k-{id}"),
        kind: kind.to_owned(),
        run_id: "R".to_owned(),
        expected_revision: run_state(path, "R")?.1,
        payload: json!({}),
        payload_sha256: crate::context::sha256_hex(id.as_bytes()),
        target,
        event: NewEvent {
            intent: Intent::Progress,
            project_id: "p1".to_owned(),
            event_id: format!("e-{id}"),
            run_id: Some("R".to_owned()),
            kind: crate::kinds::ProducedEventKind::parse(event)
                .unwrap_or_else(|| panic!("unknown event kind {event}")),
            payload: json!({"command_id": id}),
        },
        outbox: None,
    })
}

#[tokio::test]
async fn an_answer_taken_by_an_incomplete_run_is_folded_into_its_cancel() -> R {
    // The test plan's 停住之后的写入口 (9), its AnswerQuestion variant (docs/adr/ADR-031.md decisions 4 and 7): R stopped
    // INCOMPLETE as its Commander decided (published; the supervisor does not pick it) with the Commander's question
    // open. An AnswerQuestion is accepted and writes need_decision{answered}, not taken in; a CancelRun and the cancel's
    // step end the run before any supervisor step: in the CANCELLED commit a trigger holds that need_decision's seq,
    // SUPERSEDED before the run.result, with no supervisor.woken, and the cursor is exactly the run.result's seq.
    use crate::persistence::{Input, RunTarget};
    use crate::protocol::RunState;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    exec(
        &path,
        "UPDATE attempts SET state = 'SETTLED', ended_at = '2027-01-15T08:00:00Z' WHERE attempt_id = 'A';
         UPDATE runs SET blocked_reason = 'NEED_DECISION', blocked_reasons_json = '[\"NEED_DECISION\"]'
           WHERE run_id = 'R';
         INSERT INTO decisions(decision_id, run_id, role_epoch, expected_revision, payload_json, state) VALUES
           ('D1', 'R', 1, 0, '{\"kind\": \"request_user_decision\", \"question_id\": \"q\", \"question\": \"?\",
             \"requires_user\": true}', 'PROPOSED');
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES ('p1', 'R/blocker/0',
           'R', 'run.blocker_claimed', '{\"reason\": \"NEED_DECISION\", \"source\": \"commander:D1\",
             \"open\": [[\"commander:D1\", \"NEED_DECISION\"]], \"n\": 0}', '2027-01-15T08:00:00Z');",
    )?;
    store.supervise("R", context(&clock, 0)).await?;
    move_run(&store, &path, &[RunState::Incomplete]).await?;
    assert_eq!(
        value(
            &path,
            "SELECT kind || '/' || json_extract(payload_json, '$.state') FROM events WHERE run_id = 'R' \
             ORDER BY seq DESC LIMIT 1"
        )?,
        json!("run.result/INCOMPLETE")
    );
    store
        .submit_command(r_command(
            &path,
            "c1",
            "AnswerQuestion",
            "question.answer_accepted",
            RunTarget::Input(Input::Answer {
                question_id: "D1".to_owned(),
                answer: "好".to_owned(),
                choice_id: None,
            }),
        )?)
        .await?;
    assert_eq!(run_state(&path, "R")?.0, "INCOMPLETE");
    let seq = value(
        &path,
        "SELECT seq FROM events WHERE kind = 'need_decision' AND json_extract(payload_json, '$.reason') = 'answered'",
    )?
    .as_i64()
    .ok_or("the answer's need_decision")?;
    store
        .submit_command(r_command(
            &path,
            "c2",
            "CancelRun",
            "run.cancel_requested",
            RunTarget::To(RunState::CancelRequested),
        )?)
        .await?;
    let finished = store
        .finish_cancel("R", json!({}), Default::default(), t(1000))
        .await?;
    assert_eq!(finished, crate::persistence::Finished::Cancelled);
    let (result, triggers, cursor) = ended_with(&path, seq)?;
    assert_eq!(triggers, json!([["SUPERSEDED", 1]]));
    assert_eq!(cursor, json!(result));
    assert_eq!(
        value(
            &path,
            &format!("SELECT count(*) FROM events WHERE kind = 'supervisor.woken' AND seq > {seq}")
        )?,
        json!(0)
    );
    Ok(())
}

#[tokio::test]
async fn a_budget_at_risk_wakes_the_commander_and_gets_a_turn_while_the_budget_admits_one() -> R {
    // REQ-042 behaviour 9 and REQ-021 behaviour 1 (CR-025): the pace writes R's budget.risk (iterations at 80 of 100);
    // the supervisor takes it in as a high trigger, fires its wake, and the wake is given a Commander turn. With R's
    // deadline past as well (its stop holds; D still runs, so R is not INCOMPLETE yet) the iterations' risk is written
    // and woken the same, but no turn is given: the supervision's budget rule is unchanged. A host that ended after the
    // pace's commit and before its supervisor took the event in (the store opened again) still wakes it: taken in after
    // the restart, its trigger is due 2 s after the step that took it in.
    for (deadline_past, reopened) in [(false, false), (true, false), (false, true)] {
        let case = format!("deadline past {deadline_past}, reopened {reopened}");
        let dir = tempfile::tempdir()?;
        let clock = std::sync::Arc::new(TestClock::default());
        let (store, path) = open(&dir, &clock)?;
        let deadline = if deadline_past {
            "UPDATE runs SET deadline_at = '2026-11-08T00:00:00Z' WHERE run_id = 'R';"
        } else {
            ""
        };
        exec(
            &path,
            &format!(
                "{WORLD}{deadline}
                 INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES ('run', 'R', 'iterations', 100, 80);"
            ),
        )?;
        store.pace_run("R", context(&clock, 0)).await?;
        assert_eq!(
            value(
                &path,
                "SELECT json_group_array(json_extract(payload_json, '$.kind')) FROM events WHERE kind = 'budget.risk'"
            )?,
            json!(["max_iterations"]),
            "{case}"
        );
        let store = if reopened {
            drop(store);
            open(&dir, &clock)?.0
        } else {
            store
        };
        let mut fired = store.supervise("R", context(&clock, 2000)).await?.fired;
        if reopened {
            assert!(fired.is_empty(), "{case}: {fired:?}");
            fired = store.supervise("R", context(&clock, 4000)).await?.fired;
        }
        let [fired] = fired.as_slice() else {
            return Err(format!("{case}: fired {fired:?}").into());
        };
        assert_eq!(
            value(
                &path,
                "SELECT json_group_array(json_extract(payload_json, '$.wake_severity')) FROM events WHERE kind = 'supervisor.woken'"
            )?,
            json!(["high"]),
            "{case}"
        );
        let turn = store
            .allocate_supervision("p1", context(&clock, if reopened { 4500 } else { 2500 }))
            .await?;
        assert_eq!(
            turn.map(|t| t.wake),
            (!deadline_past).then(|| fired.trigger_id.clone()),
            "{case}"
        );
    }
    Ok(())
}

async fn delivered_ask(store: &Store, clock: &TestClock, id: &str) -> R {
    use crate::persistence::{Claimed, NewInput, Settlement};
    store
        .enqueue_input(NewInput {
            input_id: id.into(),
            run_id: "R".into(),
            kind: "ASK".into(),
            target_role: None,
            payload: json!({"text":"progress?"}),
        })
        .await?;
    let row = store
        .claim_inputs(clock.now(), vec!["commander".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim ask")?;
    assert_eq!(row.message_id, id);
    assert!(
        store
            .consume_input(row.clone(), clock.now())
            .await?
            .is_some()
    );
    store
        .settle_outbox(id, row.attempt_count, Settlement::Delivered, 5)
        .await?;
    Ok(())
}

#[tokio::test]
async fn test_017_01_commander_input_rejects_only_after_the_last_retry() -> R {
    use crate::lifecycle::InputState;
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (mut store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    delivered_ask(&store, &clock, "ask").await?;
    let mut ms = 3_000;
    for count in 0..=crate::retry::MAX_RETRIES {
        store.supervise("R", context(&clock, ms)).await?;
        let a = store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .ok_or(format!("turn {count}"))?;
        run_turn(&store, &clock, &a.attempt_id, ms, false, TRANSIENT).await?;
        store.supervise("R", context(&clock, ms + 1000)).await?;
        assert_eq!(
            store.reader()?.input("ask")?.ok_or("ask")?.state,
            if count == crate::retry::MAX_RETRIES {
                InputState::Rejected
            } else {
                InputState::Delivered
            },
            "only the last failed turn may terminate the input, count={count}"
        );
        ms += 601_000;
    }
    assert_eq!(
        store.reader()?.input("ask")?.ok_or("ask")?.payload["reason"],
        "commander_retries_exhausted"
    );
    drop(store);
    store = open(&dir, &clock)?.0;
    for at in [ms, ms + 90_000_000] {
        store.supervise("R", context(&clock, at)).await?;
        assert!(
            store
                .allocate_supervision("p1", context(&clock, at))
                .await?
                .is_none()
        );
        assert_eq!(
            run_state(&path, "R")?.0,
            "BLOCKED",
            "input rejection must not clear capped Commander failures"
        );
    }
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM events WHERE kind='input.rejected'"
        )?,
        json!(1)
    );
    assert_eq!(
        value(
            &path,
            "SELECT count(*) FROM receipts WHERE message_id='ask'"
        )?,
        json!(1)
    );
    Ok(())
}

/// S5B-F1 (REQ-015): the store's own facts of an accepted ASK carried by three Commander turns: the first refused before
/// it started, the second started and failed, the third started and answered. The text's block is in the timelines of
/// the two that got it, from each one's start on; every page at an H is the same after the later turns and after a
/// rebuild of the UI index.
#[cfg(debug_assertions)] // the rebuild is a debug seam
#[tokio::test]
async fn s5b_f1_an_ask_is_in_the_timeline_of_each_turn_that_carried_it_before_and_after_a_rebuild()
-> R {
    use crate::persistence::{
        Claimed, Input, RunTarget, Settlement, SubmitCommand, TimelineFilter,
    };
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    // The Commander's session as a dispatch grants it: the Timeline names a turn's session from this fact, not from the
    // Attempt's row (R-100).
    exec(
        &path,
        "UPDATE role_bindings SET session_id=NULL WHERE run_id='R' AND role='commander'",
    )?;
    let granted = store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R".into(),
            role: "commander".into(),
            role_epoch: 1,
            agent: "codex".into(),
            agent_version: "1".into(),
            capabilities: json!({}),
            identity: crate::staffing::AgentIdentity {
                launcher_path: "/opt/agent/bin/agent".into(),
                launcher_sha256: "1".repeat(64),
                implementation_path: "/opt/agent/lib/agent".into(),
                implementation_sha256: "2".repeat(64),
            },
        })
        .await?;
    assert!(granted, "the binding had no session");
    let session = value(
        &path,
        "SELECT session_id FROM role_bindings WHERE run_id='R' AND role='commander'",
    )?;
    let session = session.as_str().ok_or("session")?.to_owned();
    let revision = value(&path, "SELECT revision FROM runs WHERE run_id='R'")?
        .as_i64()
        .ok_or("revision")?;
    let accepted = store
        .submit_command(SubmitCommand {
            command_id: "ask".into(),
            idempotency_key: "k-ask".into(),
            kind: "SendInput".into(),
            run_id: "R".into(),
            expected_revision: revision,
            payload: json!({}),
            payload_sha256: crate::context::sha256_hex(b"ask"),
            target: RunTarget::Input(Input::Send {
                text: "progress?".into(),
                target_role: None,
                input_kind: "ASK".into(),
            }),
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p1".into(),
                event_id: "e-ask".into(),
                run_id: Some("R".into()),
                kind: crate::kinds::ProducedEventKind::InputAccepted,
                payload: json!({"command_id": "ask"}),
            },
            outbox: None,
        })
        .await?;
    assert!(
        matches!(
            accepted,
            crate::persistence::CommandOutcome::Accepted { .. }
        ),
        "{accepted:?}"
    );
    let input = crate::ids::child_id("ask", "input");
    let block = crate::ids::child_id(&input, "public");
    let row = store
        .claim_inputs(clock.now(), vec!["commander".into()], 5)
        .await?
        .and_then(Claimed::start)
        .ok_or("claim ask")?;
    assert!(
        store
            .consume_input(row.clone(), clock.now())
            .await?
            .is_some()
    );
    store
        .settle_outbox(&input, row.attempt_count, Settlement::Delivered, 5)
        .await?;
    let shown = |attempt: &str, h: i64| -> R<Vec<(String, Option<String>)>> {
        let page = store
            .reader()?
            .timeline_page(
                "run_timeline",
                &TimelineFilter {
                    run_id: Some("R".into()),
                    level: Some(crate::kinds::Layer::Agent),
                    role: Some("commander".into()),
                    role_epoch: Some(1),
                    attempt_id: Some(attempt.into()),
                    session_id: Some(session.clone()),
                    watermark: Some(h),
                    limit: 100,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("{attempt} at {h}: {e:?}"))?;
        assert!(page.next_cursor.is_none());
        Ok(page
            .items
            .into_iter()
            .filter(|b| b.kind == "public.message")
            .map(|b| (b.block_id, b.attempt_id))
            .collect())
    };
    let max = || -> R<i64> { Ok(store.reader()?.max_seq()?) };
    let (mut ms, mut turns, mut watermarks) = (3_000, Vec::new(), vec![max()?]);
    for outcome in ["refused", "failed", "answered"] {
        store.supervise("R", context(&clock, ms)).await?;
        let turn = store
            .allocate_supervision("p1", context(&clock, ms))
            .await?
            .ok_or(outcome)?
            .attempt_id;
        watermarks.push(max()?);
        if outcome == "failed" {
            // RUNNING, then the end of a turn that got its prompt.
            let notice = store
                .runner_waiting("p1")
                .await?
                .dispatches
                .into_iter()
                .find(|d| d.attempt_id == turn)
                .ok_or("no dispatch notice for the turn")?;
            clock.set(ms);
            assert!(store.runner_received(notice, t(ms)).await?);
            let facts = crate::persistence::AttemptFacts {
                pid: Some(4242),
                ..Default::default()
            };
            assert!(
                store
                    .runner_running(&turn, facts, json!({"kind": "proc"}))
                    .await?
            );
            watermarks.push(max()?);
            assert!(
                store
                    .runner_finished(
                        &turn,
                        crate::persistence::Ending {
                            success: false,
                            detail: "failed".to_owned(),
                            class: TRANSIENT,
                            at: t(ms + 500),
                            draw: 0,
                            observed: Default::default(),
                            unknown_effect: false,
                        },
                    )
                    .await?
            );
        } else {
            run_turn(&store, &clock, &turn, ms, outcome == "answered", TRANSIENT).await?;
        }
        store.supervise("R", context(&clock, ms + 1000)).await?;
        turns.push(turn);
        watermarks.push(max()?);
        ms += 601_000;
    }
    let h = max()?;
    let own = |turn: &String| vec![(block.clone(), Some(turn.clone()))];
    assert_eq!(shown(&turns[0], h)?, [], "refused before it started");
    assert_eq!(shown(&turns[1], h)?, own(&turns[1]), "started, then failed");
    assert_eq!(shown(&turns[2], h)?, own(&turns[2]), "started, answered");
    let all = || -> R<Vec<_>> {
        let mut out = Vec::new();
        for turn in &turns {
            for at in &watermarks {
                out.push((turn.clone(), *at, shown(turn, *at)?));
            }
        }
        Ok(out)
    };
    let before = all()?;
    // Queued, delivered to the role, allocated and not started: in no turn's timeline.
    for (turn, at, blocks) in &before {
        let started = value(
            &path,
            &format!(
                "SELECT count(*) FROM events WHERE seq<={at} AND kind='attempt.moved' AND \
                 json_extract(payload_json,'$.attempt_id')='{turn}' AND json_extract(payload_json,'$.to')='RUNNING'"
            ),
        )?;
        assert_eq!(
            blocks.len() as u64,
            started.as_u64().ok_or("count")?,
            "{turn} at {at}"
        );
    }
    let generation = store.reader()?.ui_index_status()?.generation;
    let rebuilt = store.debug_rebuild_ui_index(true).await?;
    assert!(
        rebuilt.index_ready && rebuilt.generation > generation,
        "{rebuilt:?}"
    );
    assert_eq!(all()?, before, "the same H, the same pages after a rebuild");
    Ok(())
}

#[tokio::test]
async fn test_017_01_dropped_commander_wake_rejects_input_but_withdrawal_retries() -> R {
    use crate::lifecycle::InputState;
    for cancel_run in [false, true] {
        let dir = tempfile::tempdir()?;
        let clock = std::sync::Arc::new(TestClock::default());
        let (store, path) = open(&dir, &clock)?;
        exec(&path, WORLD)?;
        delivered_ask(&store, &clock, "ask").await?;
        store.supervise("R", context(&clock, 3000)).await?;
        let turn = store
            .allocate_supervision("p1", context(&clock, 3000))
            .await?
            .ok_or("turn")?;
        end(&path, &turn.attempt_id, "CANCELLED")?;
        store.supervise("R", context(&clock, 4000)).await?;
        assert_eq!(
            store.reader()?.input("ask")?.ok_or("ask")?.state,
            InputState::Delivered
        );
        if cancel_run {
            exec(
                &path,
                "UPDATE runs SET state='CANCEL_REQUESTED' WHERE run_id='R'",
            )?;
        } else {
            // A routine user-input trigger is superseded while the Commander is unavailable.
            delivered_ask(&store, &clock, "dropped").await?;
            exec(
                &path,
                "UPDATE role_bindings SET state='BLOCKED',blocked_reason='unavailable' WHERE run_id='R' AND role='commander'",
            )?;
        }
        store.supervise("R", context(&clock, 7000)).await?;
        let id = if cancel_run { "ask" } else { "dropped" };
        let row = store.reader()?.input(id)?.ok_or("input")?;
        assert_eq!(row.state, InputState::Rejected);
        assert_eq!(
            row.payload["reason"],
            if cancel_run {
                "commander_wake_closed"
            } else {
                "commander_unavailable"
            }
        );
        store.supervise("R", context(&clock, 9000)).await?;
        assert_eq!(store.reader()?.input(id)?, Some(row));
    }
    Ok(())
}

#[tokio::test]
async fn a_decision_whose_basis_is_out_of_its_bound_is_an_invalid_output_and_records_no_decision()
-> R {
    // CR-043 decision 2: the Runtime holds a Commander's basis to 1..=4096 characters on the way in, like every
    // DecisionPayload field: a request whose basis is longer, or empty, is disposed of invalid PAYLOAD with no decisions
    // row, no question and no claim; the same request with a basis of exactly 4096 characters is past decide's fences.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let w = wake(&store, &clock, "R", "D", "fp", 0).await?;
    let a = store
        .allocate_supervision("p1", context(&clock, 3000))
        .await?
        .ok_or("allocated")?;
    let nonce = nonce_of(&path, &a.attempt_id)?;
    let at = a.attempt_id.as_str();
    let ask = |question_id: &str, basis: String| {
        json!({"kind": "request_user_decision", "question_id": question_id, "question": "which?",
            "requires_user": true, "basis": basis})
    };
    let lines = [
        line(
            &nonce,
            output("m1", "decision", &w, at, 1, ask("q1", "依".repeat(4097))),
        ),
        line(
            &nonce,
            output("m2", "decision", &w, at, 1, ask("q2", String::new())),
        ),
        line(
            &nonce,
            output("m3", "decision", &w, at, 1, ask("q3", "依".repeat(4096))),
        ),
    ];
    bridged_turn(&store, &clock, at, 3000, true, &lines).await?;
    store.supervise("R", context(&clock, 4000)).await?;
    let o = |n: usize| format!("{at}/output/{n}");
    assert_eq!(
        ends(&path)?,
        [
            (o(0), "invalid:PAYLOAD".to_owned()),
            (o(1), "invalid:PAYLOAD".to_owned()),
            (o(2), "unsupported".to_owned()),
        ]
    );
    assert_eq!(
        value(&path, "SELECT json_group_array(decision_id) FROM decisions")?,
        json!([format!("{at}/m3")])
    );
    assert_eq!(
        value(
            &path,
            "SELECT json_group_array(json_extract(payload_json, '$.commander_question_id')) FROM events \
             WHERE kind = 'question.asked'"
        )?,
        json!(["q3"])
    );
    Ok(())
}

//! The supervisor's triggers and cursor against a real store (docs/adr/ADR-025.md decision 2), with a test clock.

use crate::decision::Context;
use crate::delivery::Clock;
use crate::persistence::{Commit, Intent, NewEvent, Options, Store, StoreClock, selftest};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The test's clock, set by the test: the store stamps commits with it and the supervisor steps at it.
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

fn open(dir: &tempfile::TempDir, clock: &std::sync::Arc<TestClock>) -> R<(Store, PathBuf)> {
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        clock: Some(StoreClock(clock.clone())),
        ..Options::new(crate::spawn::Direct::shared())
    };
    Ok((Store::open(&path, options)?, path))
}

/// Run R RUNNING on spec s3 (revision 3; s4 is revision 4), supervised by its commander's binding, the delivery
/// world's developer task D with its candidate.
const WORLD: &str = "
INSERT INTO projects(project_id, repo_path, host_epoch, created_at) VALUES ('p1', '/repo', 1, '2026-11-07T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s3', 'p1', printf('%064d', 3), 3), ('s4', 'p1', printf('%064d', 4), 4);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES ('R', 'p1', 's3', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-021', 's3', 'supervision', 1);
INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES ('AC-021-01', 'REQ-021', 's3', 'storm', 'unit');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
  ('sd', 'claude', 'developer', '1', '{}'), ('sq', 'pi', 'qa', '1', '{}'), ('sr', 'codex', 'reviewer', '1', '{}'),
  ('sc', 'codex', 'commander', '1', '{}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'commander', 'codex', 'sc', 1, 1, '2026-11-07T00:00:00Z'),
  ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z'),
  ('R', 'qa', 'pi', 'sq', 1, 1, '2026-11-07T00:00:00Z'),
  ('R', 'reviewer', 'codex', 'sr', 1, 1, '2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
  ('D', 'R', 's3', 'RUNNING', 4, 'developer', 1, 1);
INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES ('D', 'REQ-021', 's3');
INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES ('A', 'D', 'RUNNING', 1, 1, 1);
INSERT INTO leases(project_id, kind, attempt_id, epoch, expires_at) VALUES ('p1', 'writer', 'A', 1, '2100-01-01T00:00:00Z');
INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at) VALUES
  ('C1', 'R', printf('%040d', 1), printf('%040d', 11), printf('%064d', 3), printf('%064d', 5), printf('%064d', 6), '/c1', 'FROZEN', '2026-11-07T00:00:01Z');
";

/// `ms` milliseconds into the test's time.
fn t(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000) + Duration::from_millis(ms)
}

/// The test's clock moved to `ms`, and the supervisor's context then.
fn at(clock: &TestClock, ms: u64) -> Context {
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

fn rows(path: &PathBuf, sql: &str) -> R<Vec<Vec<Value>>> {
    use rusqlite::types::ValueRef;
    let conn = Connection::open(path)?;
    let mut statement = conn.prepare(sql)?;
    let width = statement.column_count();
    let rows = statement
        .query_map([], |r| {
            (0..width)
                .map(|i| {
                    Ok(match r.get_ref(i)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => json!(n),
                        ValueRef::Real(x) => json!(x),
                        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                        ValueRef::Blob(b) => json!(b),
                    })
                })
                .collect()
        })?
        .collect::<Result<Vec<Vec<Value>>, _>>()?;
    Ok(rows)
}

fn count(path: &PathBuf, sql: &str) -> R<i64> {
    Ok(Connection::open(path)?.query_row(sql, [], |r| r.get(0))?)
}

/// Run R's events `(kind, payload)` committed in order, one commit; their seqs.
async fn events(store: &Store, tag: &str, list: &[(&str, Value)]) -> R<Vec<i64>> {
    let committed = store
        .commit(Commit {
            events: list
                .iter()
                .enumerate()
                .map(|(i, (kind, payload))| NewEvent {
                    intent: Intent::Progress,
                    project_id: "p1".to_owned(),
                    event_id: format!("{tag}/{i}"),
                    run_id: Some("R".to_owned()),
                    kind: crate::kinds::ProducedEventKind::parse(kind)
                        .unwrap_or(crate::kinds::ProducedEventKind::PublicActivity),
                    payload: payload.clone(),
                })
                .collect(),
            ..Commit::default()
        })
        .await?;
    Ok(committed.event_seqs)
}

fn developer_result() -> R<crate::protocol::TaskResult> {
    Ok(serde_json::from_value(json!({
        "schema_version": "1.0", "run_id": "R", "task_id": "D", "attempt_id": "A", "role": "developer",
        "role_epoch": 1, "status": "COMPLETED", "summary": "done", "candidate_id": "C1", "evidence": [],
        "issues": [], "next_action": "verify"
    }))?)
}

#[tokio::test]
async fn test_021_01_ten_thousand_deltas_wake_nothing_and_candidate_ready_hands_to_qa_and_reviewer()
-> R {
    // AC-021-01 (balanced): one run streams 10000 token.delta, 500 tool.output, 60 heartbeat and 3 medium issues, and
    // its developer's result makes one candidate_ready; the clock then runs 3600 s with the supervisor's step every
    // second. No trigger, no wake, no decision; exactly one handoff each to qa and reviewer; the cursor passes them all.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let decisions = count(&path, "SELECT count(*) FROM decisions")?;
    let mut stream: Vec<(&str, Value)> = Vec::new();
    for i in 0..10_000 {
        stream.push((
            "token.delta",
            json!({"attempt_id": "A", "text": format!("t{i}")}),
        ));
    }
    for i in 0..500 {
        stream.push((
            "tool.output",
            json!({"attempt_id": "A", "line": format!("o{i}")}),
        ));
    }
    for _ in 0..60 {
        stream.push(("heartbeat", json!({"attempt_id": "A"})));
    }
    for i in 0..3 {
        stream.push((
            "issue.opened",
            json!({"severity": "medium", "fingerprint": format!("m{i}")}),
        ));
    }
    let mut seqs = Vec::new();
    for (n, chunk) in stream.chunks(1000).enumerate() {
        seqs.extend(events(&store, &format!("storm/{n}"), chunk).await?);
    }
    let outcome = store.accept_task_result(developer_result()?).await?;
    assert!(
        matches!(
            outcome,
            crate::persistence::TaskResultOutcome::Accepted { .. }
        ),
        "{outcome:?}"
    );
    let mut woken = 0;
    for second in 0..=3600 {
        let step = store.supervise("R", at(&clock, second * 1000)).await?;
        woken += step.fired.len();
    }
    assert_eq!(woken, 0);
    assert_eq!(count(&path, "SELECT count(*) FROM supervisor_triggers")?, 0);
    assert_eq!(count(&path, "SELECT count(*) FROM decisions")?, decisions);
    assert_eq!(
        rows(
            &path,
            "SELECT recipient_role, count(*) FROM outbox WHERE json_extract(payload_json, '$.kind') = 'handoff' \
             GROUP BY recipient_role ORDER BY recipient_role"
        )?,
        [[json!("qa"), json!(1)], [json!("reviewer"), json!(1)]]
    );
    let last = count(&path, "SELECT max(seq) FROM events WHERE run_id = 'R'")?;
    assert!(last > *seqs.last().ok_or("no seqs")?);
    assert_eq!(
        count(
            &path,
            "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'"
        )?,
        last
    );
    Ok(())
}

fn issue(fingerprint: &str, spec_revision: i64) -> Value {
    json!({"severity": "high", "fingerprint": fingerprint, "spec_revision": spec_revision})
}

#[tokio::test]
async fn test_021_02_the_store_keeps_one_pending_trigger_per_key_and_fires_each_on_time() -> R {
    // AC-021-02 against the store, the supervisor stepping every 100 ms on the test's clock: K1 (fp1, revision 3) at
    // 0, 0.5 and 1.0 s fires at 3.0 s with its three seqs; K2 (fp2, 3) at 0.2 s and K3 (fp1, 4) at 0.3 s fire alone;
    // a K1 stream of one event a second from 30 s fires first 10.0 s after its first event; the store never holds two
    // PENDING triggers of one key; an integrity violation at 60 s fires in that step. Each fired trigger records its
    // key, seqs, first event time, wake time and latency.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let mut plan: Vec<(u64, &str, Value)> = vec![
        (0, "issue.opened", issue("fp1", 3)),
        (200, "issue.opened", issue("fp2", 3)),
        (300, "issue.opened", issue("fp1", 4)),
        (500, "issue.opened", issue("fp1", 3)),
        (1000, "issue.opened", issue("fp1", 3)),
    ];
    for i in 0..15 {
        plan.push((30_000 + i * 1000, "issue.opened", issue("fp1", 3)));
    }
    plan.push((
        60_000,
        "integrity_violation",
        json!({"reason": "candidate_changed"}),
    ));
    let mut seq_at: Vec<(u64, i64)> = Vec::new();
    let mut fired: Vec<(u64, crate::persistence::Fired)> = Vec::new();
    let mut next = 0;
    let mut most_pending = 0;
    for tick in 0..=700 {
        let now = tick * 100;
        clock.set(now);
        while next < plan.len() && plan[next].0 <= now {
            let (_, kind, payload) = &plan[next];
            let seqs = events(&store, &format!("plan/{next}"), &[(kind, payload.clone())]).await?;
            seq_at.push((plan[next].0, seqs[0]));
            next += 1;
        }
        for f in store.supervise("R", at(&clock, now)).await?.fired {
            fired.push((now, f));
        }
        most_pending = most_pending.max(count(
            &path,
            "SELECT coalesce(max(n), 0) FROM (SELECT count(*) AS n FROM supervisor_triggers \
             WHERE state = 'PENDING' GROUP BY run_id, fingerprint, ifnull(spec_id, ''))",
        )?);
    }
    let seq = |ms: u64| -> i64 {
        seq_at
            .iter()
            .find(|(at, _)| *at == ms)
            .map_or(-1, |(_, s)| *s)
    };
    let fired_at = |fingerprint: &str, spec: &str| -> Vec<(u64, Vec<i64>)> {
        fired
            .iter()
            .filter(|(_, f)| f.fingerprint == fingerprint && f.spec_id.as_deref() == Some(spec))
            .map(|(now, f)| (*now, f.event_seqs.clone()))
            .collect()
    };
    let k1 = fired_at("fp1", "s3");
    assert_eq!(k1[0], (3000, vec![seq(0), seq(500), seq(1000)]), "{k1:?}");
    assert_eq!(fired_at("fp2", "s3"), [(2200, vec![seq(200)])]);
    assert_eq!(fired_at("fp1", "s4"), [(2300, vec![seq(300)])]);
    assert_eq!(
        k1[1].0, 40_000,
        "the stream capped 10.0 s after its first event: {k1:?}"
    );
    let stream: Vec<i64> = k1[1..].iter().flat_map(|(_, s)| s.clone()).collect();
    assert_eq!(
        stream,
        (0..15)
            .map(|i| seq(30_000 + i * 1000))
            .collect::<Vec<i64>>(),
        "every event of the stream in exactly one trigger"
    );
    assert_eq!(most_pending, 1);
    let integrity: Vec<&(u64, crate::persistence::Fired)> = fired
        .iter()
        .filter(|(_, f)| f.event_seqs == [seq(60_000)])
        .collect();
    assert_eq!(integrity.len(), 1);
    assert_eq!(integrity[0].0, 60_000, "fired in its own step");
    // What was fired is queryable: its key, seqs, first event time, wake time and latency (REQ-021 behaviour 7).
    let woken = rows(
        &path,
        "SELECT json_extract(payload_json, '$.dedup_key'), json_extract(payload_json, '$.event_seqs'), \
         json_extract(payload_json, '$.first_event_at'), json_extract(payload_json, '$.woken_at'), \
         json_extract(payload_json, '$.wake_latency_ms') FROM events WHERE kind = 'supervisor.woken' ORDER BY seq",
    )?;
    assert_eq!(woken.len(), fired.len());
    assert_eq!(
        woken[0][4],
        json!(2000),
        "K2: 2.0 s from its event to its wake"
    );
    assert_eq!(
        count(
            &path,
            "SELECT count(*) FROM supervisor_triggers WHERE state = 'HANDLED'"
        )?,
        i64::try_from(fired.len())?
    );
    Ok(())
}

#[tokio::test]
async fn a_reopened_store_takes_in_only_the_events_after_its_cursor() -> R {
    // REQ-021 behaviour 5 (decision 2 of docs/adr/ADR-025.md): the cursor is persisted; a store opened again over the
    // database takes in only the events after it.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let first = events(&store, "a", &[("need_decision", json!({"task_id": "D"}))]).await?;
    store.supervise("R", at(&clock, 0)).await?;
    store.supervise("R", at(&clock, 3000)).await?;
    assert_eq!(
        count(
            &path,
            "SELECT count(*) FROM supervisor_triggers WHERE state = 'HANDLED'"
        )?,
        1
    );
    drop(store);
    let (store, _) = open(&dir, &clock)?;
    clock.set(10_000);
    let second = events(&store, "b", &[("need_decision", json!({"task_id": "D"}))]).await?;
    store.supervise("R", at(&clock, 10_000)).await?;
    let step = store.supervise("R", at(&clock, 13_000)).await?;
    assert_eq!(step.fired.len(), 1);
    assert_eq!(step.fired[0].event_seqs, second, "not {first:?} again");
    Ok(())
}

#[tokio::test]
async fn a_late_step_times_the_trigger_from_its_events_commit_not_from_when_it_took_it_in() -> R {
    // REQ-021 decision 4 (docs/adr/ADR-025.md decision 2, M2T08D-09): an event committed at 0 s and first looked at by
    // the supervisor at 10 s is due at 2 s: it fires in that late step, its first event time the commit's, its latency
    // 10 s; the window does not start again at the step. An event committed by an earlier writer (the store opened
    // again) has no commit instant here: its trigger counts from when it was taken in and says so.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    let seqs = events(
        &store,
        "late",
        &[("need_decision", json!({"task_id": "D"}))],
    )
    .await?;
    let step = store.supervise("R", at(&clock, 10_000)).await?;
    assert_eq!(step.fired.len(), 1, "due at 2 s, fired in the late step");
    assert_eq!(step.fired[0].event_seqs, seqs);
    let woken = rows(
        &path,
        "SELECT json_extract(payload_json, '$.first_event_at'), json_extract(payload_json, '$.wake_latency_ms'), \
         json_extract(payload_json, '$.latency_basis') FROM events WHERE kind = 'supervisor.woken'",
    )?;
    assert_eq!(
        woken,
        [[
            json!(crate::time::rfc3339_millis_utc(t(0))),
            json!(10_000),
            json!("commit")
        ]]
    );
    clock.set(20_000);
    let earlier = events(
        &store,
        "earlier",
        &[("need_decision", json!({"task_id": "D"}))],
    )
    .await?;
    drop(store);
    let (store, _) = open(&dir, &clock)?;
    store.supervise("R", at(&clock, 30_000)).await?;
    let step = store.supervise("R", at(&clock, 32_000)).await?;
    assert_eq!(step.fired.len(), 1);
    assert_eq!(step.fired[0].event_seqs, earlier);
    let restarted = rows(
        &path,
        "SELECT json_extract(payload_json, '$.wake_latency_ms'), json_extract(payload_json, '$.latency_basis') \
         FROM events WHERE kind = 'supervisor.woken' ORDER BY seq DESC LIMIT 1",
    )?;
    assert_eq!(restarted, [[json!(2000), json!("across_restart")]]);
    Ok(())
}

/// Moves the test clock by `by_ms` just before each commit while armed: a transaction whose COMMIT takes that long.
#[derive(Debug)]
struct SlowCommit {
    clock: std::sync::Arc<TestClock>,
    by_ms: u64,
    armed: std::sync::atomic::AtomicBool,
}

impl crate::persistence::FaultHooks for SlowCommit {
    fn before_commit(&self) -> Result<(), crate::persistence::PersistError> {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            let now = self.clock.0.lock().map(|m| *m).unwrap_or(0);
            self.clock.set(now + self.by_ms);
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_slow_commit_times_its_events_from_after_the_commit() -> R {
    // REQ-021 decision 4 (docs/adr/ADR-025.md decision 2, M2T08D-202, -301): an event's commit instant is read after
    // its COMMIT, before the caller is answered. A transaction that begins at 0 s and commits at 3 s makes a trigger
    // due at 5 s (2 s of quiet after the commit), not at 2 s, with a 2 s latency when it fires at 5 s.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let hooks = std::sync::Arc::new(SlowCommit {
        clock: clock.clone(),
        by_ms: 3000,
        armed: std::sync::atomic::AtomicBool::new(false),
    });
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
    clock.set(0);
    hooks.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let seqs = events(
        &store,
        "slow",
        &[("need_decision", json!({"task_id": "D"}))],
    )
    .await?;
    hooks
        .armed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        store.supervise("R", at(&clock, 4900)).await?.fired.len(),
        0,
        "due 2 s after the commit at 3 s, not after the start at 0 s"
    );
    let step = store.supervise("R", at(&clock, 5000)).await?;
    assert_eq!(step.fired.len(), 1);
    assert_eq!(step.fired[0].event_seqs, seqs);
    let latency = rows(
        &path,
        "SELECT json_extract(payload_json, '$.wake_latency_ms') FROM events WHERE kind = 'supervisor.woken'",
    )?;
    assert_eq!(latency, [[json!(2000)]]);
    Ok(())
}

#[tokio::test]
async fn a_spec_revision_the_project_lacks_keys_by_its_revision_and_never_merges_with_another() -> R
{
    // docs/adr/ADR-025.md decision 2 (M2T08D-61, -164): an event naming spec revision 9, which the project has no row
    // for, keys with a NULL spec and its fingerprint carrying "@r9"; one naming revision 8 (no row either) stays apart.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    events(
        &store,
        "revs",
        &[
            ("issue.opened", issue("fpx", 9)),
            ("issue.opened", issue("fpx", 8)),
        ],
    )
    .await?;
    store.supervise("R", at(&clock, 0)).await?;
    assert_eq!(
        rows(
            &path,
            "SELECT fingerprint, spec_id FROM supervisor_triggers ORDER BY fingerprint"
        )?,
        [
            [json!("fpx@r8"), Value::Null],
            [json!("fpx@r9"), Value::Null]
        ]
    );
    Ok(())
}

/// Counts the transactions committed while armed.
#[derive(Debug, Default)]
struct Commits {
    armed: std::sync::atomic::AtomicBool,
    n: std::sync::atomic::AtomicUsize,
}

impl crate::persistence::FaultHooks for Commits {
    fn before_commit(&self) -> Result<(), crate::persistence::PersistError> {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            self.n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_step_takes_in_its_events_in_batches_of_at_most_ten_thousand() -> R {
    // docs/adr/ADR-025.md decision 2 (M2T08D-263c, -900): one step takes in all of a run's committed events, at most
    // 10 000 per transaction: 11 000 events are two transactions, and the cursor ends past the last one.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let hooks = std::sync::Arc::new(Commits::default());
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
    let mut all = Vec::new();
    for n in 0..11 {
        let chunk: Vec<(&str, Value)> = (0..1000)
            .map(|i| ("token.delta", json!({"i": i})))
            .collect();
        all.extend(events(&store, &format!("cap/{n}"), &chunk).await?);
    }
    hooks.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let step = store.supervise("R", at(&clock, 0)).await?;
    hooks
        .armed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(step.cursor, *all.last().ok_or("none")?);
    assert_eq!(hooks.n.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(
        count(
            &path,
            "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'"
        )?,
        step.cursor
    );
    Ok(())
}

#[tokio::test]
async fn a_capped_step_fires_nothing_before_it_has_caught_up_with_what_is_committed() -> R {
    // M2T08D-900 (docs/adr/ADR-025.md decision 2): K's first event is followed by 9 999 others at 0 s, K's second
    // (seq 10 001) is committed at 1.5 s. The step at 2 s must not fire K on its first 10 000 events alone: it takes
    // in batches until it has caught up, so K fires once, at 3.5 s, with both events; an integrity violation past the
    // first batch fires in that same step.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    let mut first: Vec<(&str, Value)> = vec![("issue.opened", issue("fpk", 3))];
    first.extend((0..9_999).map(|i| ("token.delta", json!({"i": i}))));
    let mut seqs = events(&store, "k1", &first).await?;
    clock.set(1500);
    let second = events(&store, "k2", &[("issue.opened", issue("fpk", 3))]).await?;
    seqs.truncate(1);
    seqs.extend(second);
    let early = store.supervise("R", at(&clock, 2000)).await?;
    assert!(
        early.fired.is_empty(),
        "fired before the second event was taken in: {early:?}"
    );
    let late = store.supervise("R", at(&clock, 3500)).await?;
    assert_eq!(late.fired.len(), 1);
    assert_eq!(late.fired[0].event_seqs, seqs);
    // An integrity violation committed past a full batch fires in the step that sees it, the same step.
    clock.set(4000);
    let filler: Vec<(&str, Value)> = (0..10_000)
        .map(|i| ("token.delta", json!({"j": i})))
        .collect();
    events(&store, "filler", &filler).await?;
    let integrity = events(
        &store,
        "integrity",
        &[("integrity_violation", json!({"reason": "db"}))],
    )
    .await?;
    let step = store.supervise("R", at(&clock, 4000)).await?;
    assert_eq!(
        step.fired
            .iter()
            .map(|f| f.event_seqs.clone())
            .collect::<Vec<_>>(),
        [integrity]
    );
    Ok(())
}

#[tokio::test]
async fn a_retrigger_chain_on_an_unknown_revision_keeps_one_key() -> R {
    // M2T08D-954 (docs/adr/ADR-025.md decision 2): a re-trigger of a wake whose fingerprint already carries "@r9"
    // keys as "<fingerprint>#retrigger" once, and a re-trigger of that re-trigger keys the same.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    events(
        &store,
        "chain",
        &[
            ("supervisor.retrigger", json!({"base_fingerprint": "fp@r9", "spec_revision": 9, "task_ids": ["D"]})),
            ("supervisor.retrigger", json!({"base_fingerprint": "fp@r9#retrigger", "spec_revision": 9, "task_ids": ["D"]})),
        ],
    )
    .await?;
    store.supervise("R", at(&clock, 0)).await?;
    assert_eq!(
        rows(
            &path,
            "SELECT DISTINCT fingerprint FROM supervisor_triggers"
        )?,
        [[json!("fp@r9#retrigger")]]
    );
    Ok(())
}

#[tokio::test]
async fn a_producers_fingerprint_ending_like_a_retrigger_still_keys_by_its_unknown_revision() -> R {
    // M2T08D-1000, -1052 (docs/adr/ADR-025.md decision 2): a re-trigger is known by its event's kind, not by its
    // fingerprint's suffix: two issues named "fp#retrigger" on revisions 9 and 10, which the project has no rows for,
    // key apart (their own "#" escaped, v13 M2T08R-07).
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    events(
        &store,
        "suffix",
        &[
            ("issue.opened", issue("fp#retrigger", 9)),
            ("issue.opened", issue("fp#retrigger", 10)),
        ],
    )
    .await?;
    store.supervise("R", at(&clock, 0)).await?;
    assert_eq!(
        rows(
            &path,
            "SELECT fingerprint, spec_id FROM supervisor_triggers ORDER BY fingerprint"
        )?,
        [
            [json!("fp%23retrigger@r10"), Value::Null],
            [json!("fp%23retrigger@r9"), Value::Null]
        ]
    );
    Ok(())
}

/// The kinds of R's supervisor events in order, each with its wake (or trigger) and, for a merge, the wake it joined.
fn supervisor_events(path: &PathBuf) -> R<Vec<String>> {
    Ok(rows(
        path,
        "SELECT kind || ' ' || coalesce(json_extract(payload_json, '$.wake'), json_extract(payload_json, '$.trigger_id'), '-') \
         || coalesce(' -> ' || json_extract(payload_json, '$.merged_into'), '') \
         || coalesce(' ' || json_extract(payload_json, '$.reason'), '') \
         FROM events WHERE kind LIKE 'supervisor.%' ORDER BY seq",
    )?
    .into_iter()
    .map(|r| r[0].as_str().unwrap_or("?").to_owned())
    .collect())
}

#[tokio::test]
async fn a_run_with_no_commander_binding_is_not_supervised() -> R {
    // docs/adr/ADR-025.md decision 5: a run with no commander binding (test worlds only; StartRun binds every role) is
    // not supervised: its due trigger does not fire.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!("{WORLD} DELETE FROM role_bindings WHERE role = 'commander';"),
    )?;
    events(&store, "nd", &[("need_decision", json!({"task_id": "D"}))]).await?;
    let step = store.supervise("R", at(&clock, 3000)).await?;
    assert!(step.fired.is_empty(), "{step:?}");
    assert_eq!(supervisor_events(&path)?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_trigger_of_a_key_whose_wake_is_still_owed_joins_that_wake() -> R {
    // M2T08D-951, -1053 (docs/adr/ADR-025.md decision 3): a second trigger of the key of a wake not in flight is
    // woken into that wake (merged_into), not as a second one; the wake takes the higher severity.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    events(
        &store,
        "first",
        &[(
            "need_decision",
            json!({"task_id": "D", "fingerprint": "fp"}),
        )],
    )
    .await?;
    let first = store.supervise("R", at(&clock, 2000)).await?.fired;
    assert_eq!(first.len(), 1);
    clock.set(5000);
    events(
        &store,
        "second",
        &[(
            "issue.opened",
            json!({"severity": "critical", "fingerprint": "fp", "task_id": "D"}),
        )],
    )
    .await?;
    let second = store.supervise("R", at(&clock, 7000)).await?.fired;
    assert_eq!(second.len(), 1);
    let wake = &first[0].trigger_id;
    assert_eq!(
        supervisor_events(&path)?,
        [
            format!("supervisor.woken {wake}"),
            format!("supervisor.woken {wake} -> {wake}")
        ]
    );
    assert_eq!(
        rows(
            &path,
            "SELECT json_extract(payload_json, '$.wake_severity') FROM events WHERE kind = 'supervisor.woken' ORDER BY seq"
        )?,
        [[json!("high")], [json!("critical")]]
    );
    Ok(())
}

#[tokio::test]
async fn a_paused_run_fires_nothing_and_a_cancelled_one_supersedes_what_it_owes() -> R {
    // docs/adr/ADR-025.md decision 3 (admission by run state): a due trigger of a PAUSED run stays PENDING and fires
    // once the run works again; CANCEL_REQUESTED supersedes the PENDING triggers and the wakes owed.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} UPDATE runs SET state = 'PAUSED', resume_state = 'RUNNING' WHERE run_id = 'R';"
        ),
    )?;
    events(
        &store,
        "a",
        &[(
            "need_decision",
            json!({"task_id": "D", "fingerprint": "fa"}),
        )],
    )
    .await?;
    assert!(
        store
            .supervise("R", at(&clock, 3000))
            .await?
            .fired
            .is_empty()
    );
    assert_eq!(
        count(
            &path,
            "SELECT count(*) FROM supervisor_triggers WHERE state = 'PENDING'"
        )?,
        1
    );
    exec(
        &path,
        "UPDATE runs SET state = 'RUNNING', resume_state = NULL WHERE run_id = 'R';",
    )?;
    let woken = store.supervise("R", at(&clock, 4000)).await?.fired;
    assert_eq!(woken.len(), 1);
    events(
        &store,
        "b",
        &[(
            "need_decision",
            json!({"task_id": "D", "fingerprint": "fb"}),
        )],
    )
    .await?;
    store.supervise("R", at(&clock, 4500)).await?;
    exec(
        &path,
        "UPDATE runs SET state = 'CANCEL_REQUESTED' WHERE run_id = 'R';",
    )?;
    assert!(
        store
            .supervise("R", at(&clock, 9000))
            .await?
            .fired
            .is_empty()
    );
    assert_eq!(
        count(
            &path,
            "SELECT count(*) FROM supervisor_triggers WHERE state = 'PENDING'"
        )?,
        0
    );
    let trigger_b: String = Connection::open(&path)?.query_row(
        "SELECT trigger_id FROM supervisor_triggers WHERE fingerprint = 'fb'",
        [],
        |r| r.get(0),
    )?;
    let wake_a = &woken[0].trigger_id;
    let mut superseded: Vec<String> = supervisor_events(&path)?
        .into_iter()
        .filter(|e| e.starts_with("supervisor.superseded"))
        .collect();
    superseded.sort();
    let mut expected = vec![
        format!("supervisor.superseded {wake_a} CANCEL_REQUESTED"),
        format!("supervisor.superseded {trigger_b} CANCEL_REQUESTED"),
    ];
    expected.sort();
    assert_eq!(superseded, expected);
    Ok(())
}

#[tokio::test]
async fn a_run_with_no_spec_defers_each_due_trigger_once() -> R {
    // docs/adr/ADR-025.md decision 4: a run with no spec can have no supervision task: its due trigger stays PENDING
    // and is deferred once (NO_SPEC), not again on the next step.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!("{WORLD} UPDATE runs SET spec_id = NULL WHERE run_id = 'R';"),
    )?;
    events(&store, "nd", &[("need_decision", json!({"task_id": "D"}))]).await?;
    assert!(
        store
            .supervise("R", at(&clock, 3000))
            .await?
            .fired
            .is_empty()
    );
    assert!(
        store
            .supervise("R", at(&clock, 4000))
            .await?
            .fired
            .is_empty()
    );
    let trigger: String = Connection::open(&path)?.query_row(
        "SELECT trigger_id FROM supervisor_triggers WHERE state = 'PENDING'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        supervisor_events(&path)?,
        [format!("supervisor.deferred {trigger} NO_SPEC")]
    );
    Ok(())
}

#[tokio::test]
async fn a_runs_supervision_policy_is_the_one_frozen_in_its_snapshot() -> R {
    // docs/adr/ADR-025.md decision 9: supervision.policy is frozen into the run's snapshot at StartRun (balanced when
    // it names none); intensive also wakes on task.implemented with risk_reduction >= 4, balanced does not.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let implemented = || {
        (
            "task.implemented",
            json!({"task_id": "D", "risk_reduction": 4}),
        )
    };
    events(&store, "balanced", &[implemented()]).await?;
    assert!(
        store
            .supervise("R", at(&clock, 3000))
            .await?
            .fired
            .is_empty()
    );
    exec(
        &path,
        "UPDATE runs SET config_snapshot_json = '{\"supervision\": {\"policy\": \"intensive\"}}' WHERE run_id = 'R';",
    )?;
    clock.set(4000);
    events(&store, "intensive", &[implemented()]).await?;
    assert_eq!(store.supervise("R", at(&clock, 7000)).await?.fired.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_batch_writes_each_keys_trigger_once_however_many_events_it_joins() -> R {
    // M2T08R-03 (docs/adr/ADR-025.md v13 decision 2): a batch joins its events of one key in memory and writes their
    // trigger once, not once per event (which rewrote the whole seq array each time): 3 000 events of one key change a
    // handful of rows, and the trigger holds all 3 000.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    let same: Vec<(&str, Value)> = (0..3000)
        .map(|_| ("issue.opened", issue("fp", 3)))
        .collect();
    events(&store, "same", &same).await?;
    let mut conn = Connection::open(&path)?;
    let before = conn.total_changes();
    let ctx = crate::persistence::writer::Ctx::quiet();
    let _ = super::step(&mut conn, "R", &at(&clock, 100), &ctx)?;
    let changed = conn.total_changes() - before;
    assert!(changed < 10, "{changed} rows changed for one key");
    assert_eq!(
        count(
            &path,
            "SELECT json_array_length(event_seqs_json) FROM supervisor_triggers"
        )?,
        3000
    );
    Ok(())
}

#[tokio::test]
async fn an_ordinary_fingerprint_never_joins_a_retrigger_chains_key() -> R {
    // M2T08R-07 (docs/adr/ADR-025.md v13 decision 2): on a revision the project has, an issue named "fp#retrigger"
    // and a re-trigger of base "fp" are two triggers, each with its own event (an ordinary event never joins a
    // re-trigger chain nor takes its own-mistake backoff).
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    events(
        &store,
        "collide",
        &[
            ("issue.opened", issue("fp#retrigger", 3)),
            (
                "supervisor.retrigger",
                json!({"base_fingerprint": "fp", "spec_revision": 3, "own_mistake": true, "n": 8, "task_ids": ["D"]}),
            ),
        ],
    )
    .await?;
    store.supervise("R", at(&clock, 0)).await?;
    let fired = store.supervise("R", at(&clock, 3000)).await?.fired;
    assert_eq!(
        fired.iter().map(|f| f.event_seqs.len()).collect::<Vec<_>>(),
        [1, 1],
        "{fired:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_with_no_spec_is_not_judged_whatever_its_commander() -> R {
    // M2T08R-04 (docs/adr/ADR-025.md v13 decision 4 before 5): a run with no spec only defers its due triggers
    // (NO_SPEC); its Commander, BLOCKED here, is not judged: no supervisor.unavailable, no claim, the run works on.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} UPDATE runs SET spec_id = NULL WHERE run_id = 'R';
             UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH' WHERE run_id = 'R' AND role = 'commander';"
        ),
    )?;
    events(&store, "nd", &[("need_decision", json!({"task_id": "D"}))]).await?;
    store.supervise("R", at(&clock, 3000)).await?;
    assert_eq!(
        rows(
            &path,
            "SELECT state, blocked_reasons_json FROM runs WHERE run_id = 'R'"
        )?,
        [[json!("RUNNING"), json!("[]")]]
    );
    let trigger: String = Connection::open(&path)?.query_row(
        "SELECT trigger_id FROM supervisor_triggers WHERE state = 'PENDING'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        supervisor_events(&path)?,
        [format!("supervisor.deferred {trigger} NO_SPEC")]
    );
    Ok(())
}

#[tokio::test]
async fn a_step_is_one_writer_job_per_batch_until_it_has_caught_up() -> R {
    // M2T08R-03 (docs/adr/ADR-025.md v13 decision 2): one supervisor job takes in one batch: with 25 000 events after
    // the cursor, a job's batch has not caught up (none, the cursor at its last event) and fires nothing; the store
    // submits job after job until one has caught up, which fires the integrity violation at the end.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    let mut seqs = Vec::new();
    for n in 0..25 {
        let chunk: Vec<(&str, Value)> = (0..1000)
            .map(|i| ("token.delta", json!({"i": i})))
            .collect();
        seqs.extend(events(&store, &format!("job/{n}"), &chunk).await?);
    }
    let last = events(
        &store,
        "end",
        &[("integrity_violation", json!({"reason": "db"}))],
    )
    .await?;
    let mut conn = Connection::open(&path)?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    assert_eq!(super::step(&mut conn, "R", &at(&clock, 0), &ctx)?, None);
    assert_eq!(
        count(
            &path,
            "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'"
        )?,
        seqs[9_999]
    );
    let done = store.supervise("R", at(&clock, 0)).await?;
    assert_eq!(done.cursor, last[0]);
    assert_eq!(
        done.fired
            .iter()
            .map(|f| f.event_seqs.clone())
            .collect::<Vec<_>>(),
        [last]
    );
    Ok(())
}

#[tokio::test]
async fn a_backlog_of_one_key_taken_in_by_one_batch_is_due_two_seconds_after_its_last_commit() -> R
{
    // M2T08R-151 (decision 2): three events of one key committed at 0, 1.5 and 1.8 s and taken in by one batch (at
    // 1.9 s) make a trigger timed from its first and last commits: due at 3.8 s, not before.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    let mut seqs = Vec::new();
    for ms in [0, 1500, 1800] {
        clock.set(ms);
        seqs.extend(
            events(
                &store,
                &format!("k/{ms}"),
                &[("issue.opened", issue("k", 3))],
            )
            .await?,
        );
    }
    assert!(
        store
            .supervise("R", at(&clock, 1900))
            .await?
            .fired
            .is_empty()
    );
    assert!(
        store
            .supervise("R", at(&clock, 3700))
            .await?
            .fired
            .is_empty()
    );
    let fired = store.supervise("R", at(&clock, 3800)).await?.fired;
    assert_eq!(
        fired
            .iter()
            .map(|f| f.event_seqs.clone())
            .collect::<Vec<_>>(),
        [seqs]
    );
    Ok(())
}

#[tokio::test]
async fn an_integrity_event_joined_in_a_batch_makes_its_trigger_due_at_once() -> R {
    // M2T08R-151 (decision 2, REQ-021 behaviour 4): a high issue and an integrity violation of the same key taken in
    // by one batch make one integrity trigger, due at once (the debounce skipped).
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    let seqs = events(
        &store,
        "joined",
        &[
            ("issue.opened", issue("k", 3)),
            (
                "integrity_violation",
                json!({"fingerprint": "k", "spec_revision": 3, "reason": "db"}),
            ),
        ],
    )
    .await?;
    let fired = store.supervise("R", at(&clock, 100)).await?.fired;
    assert_eq!(
        fired
            .iter()
            .map(|f| (f.severity, f.event_seqs.clone()))
            .collect::<Vec<_>>(),
        [(crate::supervise::Severity::Integrity, seqs)]
    );
    Ok(())
}

#[tokio::test]
async fn a_runs_failing_step_is_recorded_once_per_error_however_they_alternate() -> R {
    // M2T08R-202 (docs/adr/ADR-025.md v15 decision 5): supervisor.step_failed is written once per run and error: A, B,
    // then A again records A and B.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    for error in ["A", "B", "A"] {
        store.supervision_failed("R", error).await?;
    }
    assert_eq!(
        rows(
            &path,
            "SELECT json_extract(payload_json, '$.error') FROM events WHERE kind = 'supervisor.step_failed' ORDER BY seq"
        )?,
        [[json!("A")], [json!("B")]]
    );
    Ok(())
}

#[tokio::test]
async fn a_cancelled_runs_unreadable_trigger_is_still_superseded() -> R {
    // M2T08R-256 (decision 3): superseding what a cancelled or ended run owes does not read its triggers' events: a
    // PENDING trigger whose seqs cannot be read is superseded, and the run is no longer stepped.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, spec_id, severity, event_seqs_json, first_seq,
               last_seq, due_at, state, created_at) VALUES
               ('R/trigger/1', 'R', 'fp', 's3', 'high', '[\"unreadable\"]', 1, 1, '2000-01-01T00:00:00.000Z', 'PENDING',
                '2000-01-01T00:00:00.000Z');
             UPDATE runs SET state = 'CANCELLED' WHERE run_id = 'R';"
        ),
    )?;
    store.supervise("R", at(&clock, 1000)).await?;
    assert_eq!(
        rows(&path, "SELECT state FROM supervisor_triggers")?,
        [[json!("SUPERSEDED")]]
    );
    assert!(
        !store
            .runner_waiting("p1")
            .await?
            .supervised
            .contains(&"R".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn a_run_with_no_cursor_starts_at_its_own_first_event() -> R {
    // M2T08R-552 (decision 2): a run whose supervisor has no cursor yet starts just before its own first event, not at
    // the store's beginning: 25 000 events of other runs before it, its first batch has caught up.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD} INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
               ('O', 'p1', 's3', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:02Z');"
        ),
    )?;
    clock.set(0);
    for n in 0..25 {
        store
            .commit(Commit {
                events: (0..1000)
                    .map(|i| NewEvent {
                        intent: Intent::Progress,
                        project_id: "p1".to_owned(),
                        event_id: format!("other/{n}/{i}"),
                        run_id: Some("O".to_owned()),
                        kind: crate::kinds::ProducedEventKind::PublicActivity,
                        payload: json!({}),
                    })
                    .collect(),
                ..Commit::default()
            })
            .await?;
    }
    events(&store, "own", &[("need_decision", json!({"task_id": "D"}))]).await?;
    let mut conn = Connection::open(&path)?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    assert!(
        super::step(&mut conn, "R", &at(&clock, 100), &ctx)?.is_some(),
        "its first batch has caught up"
    );
    Ok(())
}

#[tokio::test]
async fn evidence_whose_source_changed_wakes_the_commander_in_the_step_that_sees_it() -> R {
    // docs/adr/ADR-027.md decision 7: the integrity_violation a check's evidence writes (in the evidence's own
    // transaction) is in the supervisor's closed set and fires in the step that takes it in.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(
        &path,
        &format!(
            "{WORLD}
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
               ('Q', 'R', 's3', 'RUNNING', 1, 'qa', 0, 2);
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
               ('Q/attempt-1', 'Q', 'RUNNING', 1, 1, 1);"
        ),
    )?;
    let object = |n: char| crate::persistence::ArtifactRow {
        text_kind: None,
        sha256: n.to_string().repeat(64).into(),
        path: format!(".hoh/objects/sha256/{n}{n}/{}", n.to_string().repeat(64)),
        bytes: 1,
        mime: "application/octet-stream".to_owned(),
        kind: "artifact".to_owned(),
        name: n.to_string(),
    };
    let file = |p: &str| json!({"path": p, "sha256": "a".repeat(64)});
    let record: crate::verification::Record = serde_json::from_value(json!({
        "schema_version": "1.1", "record_type": "command_execution", "record_id": "r1", "check_id": "unit",
        "candidate_id": "C1", "spec_sha256": format!("{:064}", 3), "mode": "product", "command": ["true"], "cwd": ".",
        "started_at": "2026-11-11T10:00:00Z", "finished_at": "2026-11-11T10:00:01Z", "duration_seconds": 1.0,
        "started": true, "exit_code": 0, "timed_out": false, "stdout": file("o"), "stderr": file("e"), "candidate_manifest": file("c"),
        "source_unchanged": false, "environment_sha256": format!("{:064}", 5),
        "test_plan_sha256": format!("{:064}", 6), "artifacts": [], "missing_artifacts": [],
        "producer_attempt_id": "Q/attempt-1", "runner": {"tool": "hoh", "euid": 1000}
    }))?;
    store
        .record_evidence(crate::persistence::Recording {
            record,
            record_object: object('b'),
            objects: vec![object('c')],
            outcome: crate::verification::Outcome {
                status: crate::verification::Status::Invalid,
                reason: None,
            },
            reasons: vec!["SOURCE_CHANGED"],
            tree_before: json!({"head_tree": "t1"}),
            tree_after: json!({"head_tree": "t2"}),
            clock: json!({"wall_finished_at": "2026-11-11T10:00:05Z", "monotonic_seconds": 5.0}),
            observations: Vec::new(),
            rows: Vec::new(),
            integrity: vec!["source changed: src/lib.rs".to_owned()],
            source: crate::persistence::RecordingSource::Run,
        })
        .await?;
    let seq = count(
        &path,
        "SELECT seq FROM events WHERE kind = 'integrity_violation' AND event_id = 'r1/integrity'",
    )?;
    let step = store.supervise("R", at(&clock, 1000)).await?;
    assert_eq!(
        step.fired
            .iter()
            .map(|f| f.event_seqs.clone())
            .collect::<Vec<_>>(),
        [vec![seq]]
    );
    Ok(())
}

#[tokio::test]
async fn a_review_waiting_for_its_revisions_commit_wakes_the_commander_once_per_head() -> R {
    // M3J-03 (docs/adr/ADR-035.md decision 5): a due specification review whose revision has no commit of its own is
    // recorded waiting once per revision and HEAD, and that record wakes the Commander (to commit the specification or
    // ask): its trigger fires under the revision's key with the waiting event's seq; the same HEAD again writes no
    // event and so wakes nothing more.
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(TestClock::default());
    let (store, path) = open(&dir, &clock)?;
    exec(&path, WORLD)?;
    clock.set(0);
    assert!(store.spec_review_waiting("R", "s3", "h1").await?);
    let seq = count(
        &path,
        "SELECT seq FROM events WHERE kind = 'spec_review.waiting'",
    )?;
    let mut fired = Vec::new();
    for now in (0..=3000).step_by(100) {
        fired.extend(store.supervise("R", at(&clock, now)).await?.fired);
    }
    assert_eq!(
        fired
            .iter()
            .map(|f| (
                f.fingerprint.as_str(),
                f.spec_id.as_deref(),
                f.event_seqs.clone()
            ))
            .collect::<Vec<_>>(),
        [("spec_review.waiting/", Some("s3"), vec![seq])],
        "the waiting wakes the Commander"
    );
    // The same HEAD: no event, no further wake.
    assert!(!store.spec_review_waiting("R", "s3", "h1").await?);
    for now in (3100..=6000).step_by(100) {
        assert!(
            store
                .supervise("R", at(&clock, now))
                .await?
                .fired
                .is_empty()
        );
    }
    assert_eq!(count(&path, "SELECT count(*) FROM supervisor_triggers")?, 1);
    Ok(())
}

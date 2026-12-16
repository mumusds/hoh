//! Team revisions and a new run's bindings, snapshot and budget against a real store (docs/adr/ADR-022.md decisions
//! 3 and 7).

use crate::config::{Agent, Assumed, Budget, Config};
use crate::persistence::{
    CommandOutcome, Intent, NewEvent, Options, RunTarget, Store, SubmitCommand, selftest,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn open(dir: &tempfile::TempDir) -> R<(Store, PathBuf)> {
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    let store = Store::open(&path, options)?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-09T00:00:00Z');",
    )?;
    Ok((store, path))
}

/// StartRun of run `run_id` with `budget`, as the host submits it.
fn start(run_id: &str, budget: Budget) -> SubmitCommand {
    SubmitCommand {
        command_id: format!("c-{run_id}"),
        idempotency_key: format!("k-{run_id}"),
        kind: "StartRun".to_owned(),
        run_id: run_id.to_owned(),
        expected_revision: 0,
        payload: json!({"goal": "g", "mode": "AUTO", "interactive": false}),
        payload_sha256: format!("{:064}", run_id.len()),
        target: RunTarget::Start {
            max_discussion_rounds: 2,
            mode: "AUTO".to_owned(),
            budget,
            policy: "balanced".to_owned(),
            assumptions: BTreeMap::new(),
            unattended: true,
            project: crate::config::Config::default().project,
            mode_cycle: crate::config::Config::default().ui.mode_cycle,
        },
        event: NewEvent {
            intent: Intent::Progress,
            project_id: "p1".to_owned(),
            event_id: format!("e-{run_id}"),
            run_id: Some(run_id.to_owned()),
            kind: crate::kinds::ProducedEventKind::RunCreated,
            payload: json!({"to": "CREATED"}),
        },
        outbox: None,
    }
}

/// The rows `sql` reads, each column as JSON.
fn values(path: &PathBuf, sql: &str) -> R<Vec<Vec<Value>>> {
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

fn rows<T: rusqlite::types::FromSql>(path: &PathBuf, sql: &str) -> R<Vec<Vec<T>>> {
    let conn = Connection::open(path)?;
    let mut statement = conn.prepare(sql)?;
    let width = statement.column_count();
    let rows = statement
        .query_map([], |r| (0..width).map(|i| r.get::<_, T>(i)).collect())?
        .collect::<Result<Vec<Vec<T>>, _>>()?;
    Ok(rows)
}

/// The identity the tests' grants record (docs/adr/ADR-030.md decision 4: every session is granted under one).
fn granted_identity() -> crate::staffing::AgentIdentity {
    crate::staffing::AgentIdentity {
        launcher_path: "/opt/agent/bin/agent".to_owned(),
        launcher_sha256: "1".repeat(64),
        implementation_path: "/opt/agent/lib/agent".to_owned(),
        implementation_sha256: "2".repeat(64),
    }
}

#[tokio::test]
async fn a_started_run_binds_the_team_of_the_current_revision_at_epoch_1() -> R {
    // ADR-022 decisions 3 and 7: the first team transaction writes revision 0 (the built-in defaults, applied); StartRun
    // binds every role of the current revision in its own transaction, epoch 1, at that revision; a second run reuses
    // the revision.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let accepted = store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    assert!(matches!(accepted, CommandOutcome::Accepted { .. }));
    let bindings = values(
        &path,
        "SELECT role, agent, model, role_epoch, config_revision, state, session_id FROM role_bindings \
         WHERE run_id = 'R1' ORDER BY role",
    )?;
    let expected: Vec<Vec<Value>> = Config::default()
        .team
        .iter()
        .map(|(role, binding)| {
            vec![
                json!(role),
                json!(binding.agent.as_str()),
                Value::Null,
                json!(1),
                json!(0),
                json!("ACTIVE"),
                Value::Null,
            ]
        })
        .collect();
    assert_eq!(bindings, expected);
    assert_eq!(Config::default().team["qa"].agent, Agent::Pi);
    let revisions = values(
        &path,
        "SELECT revision, state, command_id, applied_at IS NOT NULL FROM team_revisions WHERE project_id = 'p1'",
    )?;
    assert_eq!(
        revisions,
        vec![vec![json!(0), json!("APPLIED"), Value::Null, json!(1)]]
    );
    let config: Value = serde_json::from_str(
        &rows::<String>(&path, "SELECT config_json FROM team_revisions")?[0][0],
    )?;
    assert_eq!(
        config["team"],
        serde_json::to_value(&Config::default().team)?
    );
    assert_eq!(config["source"], json!({"kind": "builtin"}));
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM runs WHERE run_id = 'R1'"
        )?,
        vec![vec![0]]
    );
    store
        .submit_command(start("R2", Config::default().budget))
        .await?;
    assert_eq!(
        rows::<i64>(&path, "SELECT count(*) FROM team_revisions")?,
        vec![vec![1]]
    );
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT count(*) FROM role_bindings WHERE run_id = 'R2' AND role_epoch = 1 AND config_revision = 0"
        )?,
        vec![vec![6]]
    );
    Ok(())
}

#[tokio::test]
async fn a_started_run_snapshots_its_assumptions_and_whether_it_is_unattended() -> R {
    // REQ-030 behaviour 4 and docs/adr/ADR-035.md decision 11: StartRun freezes the configuration's [assumptions] and
    // `unattended` (StartRun's `interactive: false`) into the run's snapshot, where its record_assumptions are checked.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let mut unattended = start("R1", Config::default().budget);
    if let RunTarget::Start { assumptions, .. } = &mut unattended.target {
        *assumptions = BTreeMap::from([
            ("language".to_owned(), Assumed::One("Rust".to_owned())),
            (
                "platforms".to_owned(),
                Assumed::Many(vec!["linux".to_owned()]),
            ),
        ]);
    }
    store.submit_command(unattended).await?;
    let mut interactive = start("R2", Config::default().budget);
    if let RunTarget::Start { unattended, .. } = &mut interactive.target {
        *unattended = false;
    }
    store.submit_command(interactive).await?;
    assert_eq!(
        values(
            &path,
            "SELECT run_id, json_extract(config_snapshot_json, '$.unattended'), \
             json(json_extract(config_snapshot_json, '$.assumptions')) FROM runs ORDER BY run_id",
        )?,
        [
            vec![
                json!("R1"),
                json!(1),
                json!(r#"{"language":"Rust","platforms":["linux"]}"#)
            ],
            vec![json!("R2"), json!(0), json!("{}")],
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_started_run_snapshots_the_scheduler_and_gets_its_budget() -> R {
    // CR-007 S2 and ADR-020 decision 7: StartRun records the effective scheduler in the run's snapshot and writes the
    // run's budget rows and deadline from the configuration; a cost cap is written with price_known=0 (no price table,
    // CR-002), no cost cap is no usd row.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    let snapshot: Value = serde_json::from_str(
        &rows::<String>(
            &path,
            "SELECT config_snapshot_json FROM runs WHERE run_id = 'R1'",
        )?[0][0],
    )?;
    assert_eq!(
        snapshot,
        json!({"project": {"default_mode": "AUTO", "document_profile": "full", "document_profile_source": "default"},
            "scheduler": {"weights": {"user_value": 4, "unblock_value": 3, "risk_reduction": 3,
            "information_gain": 2}, "max_wait_rounds": 20},
            // The supervision policy, frozen too (docs/adr/ADR-025.md decision 9).
            "supervision": {"policy": "balanced", "max_discussion_rounds": 2},
            "ui": {"mode_cycle": ["PLAN", "BUILD", "AUTO"]},
            // The packing parameters, frozen for the run's life (docs/adr/ADR-026.md decision 7).
            "context": {"budget_tokens": 32_000, "shares": [45, 35, 20]},
            // The repair limits its completions and rounds count against (docs/adr/ADR-028.md decisions 11, 12).
            "repairs": {"local": 3, "protocol": 2},
            // Unattended (`interactive: false`), with the defaults it may assume: none (docs/adr/ADR-035.md decision 11).
            "unattended": true, "assumptions": {}})
    );
    assert_eq!(
        values(
            &path,
            "SELECT kind, limit_value, used_value, reserved_value, price_known FROM budgets \
             WHERE scope_kind = 'run' AND scope_id = 'R1' ORDER BY kind"
        )?,
        vec![
            vec![
                json!("iterations"),
                json!(100.0),
                json!(0.0),
                json!(0.0),
                json!(1)
            ],
            vec![
                json!("wall_seconds"),
                json!(432_000.0),
                json!(0.0),
                json!(0.0),
                json!(1)
            ],
        ]
    );
    assert_eq!(
        values(&path, "SELECT deadline_at FROM runs WHERE run_id = 'R1'")?,
        vec![vec![Value::Null]]
    );
    let budget = Budget {
        max_duration_hours: 1.5,
        max_iterations: 7,
        max_usd: Some(20.0),
        deadline_at: Some("2026-12-31T00:00:00Z".to_owned()),
        ..Config::default().budget
    };
    store.submit_command(start("R2", budget)).await?;
    assert_eq!(
        values(
            &path,
            "SELECT kind, limit_value, price_known FROM budgets WHERE scope_id = 'R2' ORDER BY kind"
        )?,
        vec![
            vec![json!("iterations"), json!(7.0), json!(1)],
            vec![json!("usd"), json!(20.0), json!(0)],
            vec![json!("wall_seconds"), json!(5400.0), json!(1)],
        ]
    );
    assert_eq!(
        rows::<String>(&path, "SELECT deadline_at FROM runs WHERE run_id = 'R2'")?,
        vec![vec!["2026-12-31T00:00:00Z".to_owned()]]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_start_writes_no_team_revision_and_no_binding() -> R {
    // A command that is refused writes nothing (ADR-016 decision 4): a stale StartRun leaves no revision 0 behind.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let mut stale = start("R1", Config::default().budget);
    stale.expected_revision = 1;
    assert!(store.submit_command(stale).await.is_err());
    for table in ["team_revisions", "role_bindings", "budgets", "runs"] {
        assert_eq!(
            rows::<i64>(&path, &format!("SELECT count(*) FROM {table}"))?,
            vec![vec![0]],
            "{table}"
        );
    }
    Ok(())
}

/// The project's ConfigureTeam at team revision `expected` with `bindings`.
fn team_change(key: &str, expected: i64, bindings: Value) -> SubmitCommand {
    SubmitCommand {
        command_id: format!("c-{key}"),
        idempotency_key: format!("k-{key}"),
        kind: "ConfigureTeam".to_owned(),
        run_id: String::new(),
        expected_revision: expected,
        payload: json!({"bindings": bindings, "apply_at": "checkpoint"}),
        payload_sha256: format!("{:064}", key.len() + 100),
        target: RunTarget::Team(crate::persistence::TeamChange {
            bindings: Some(bindings),
            scheduler: None,
            root: None,
            file: None,
        }),
        event: NewEvent {
            intent: Intent::Progress,
            project_id: "p1".to_owned(),
            event_id: format!("e-{key}"),
            run_id: None,
            kind: crate::kinds::ProducedEventKind::TeamConfigured,
            payload: json!({"revision": expected + 1}),
        },
        outbox: None,
    }
}

fn exec(path: &PathBuf, sql: &str) -> R {
    Connection::open(path)?.execute_batch(sql)?;
    Ok(())
}

/// R1 started (team revision 0), RUNNING on spec s1, with developer task T0 RUNNING (attempt A0 RUNNING) and T1 READY,
/// both readers; the developer bound to session sd. A0 starts now by the system clock (SQLite's `'now'`), the clock a
/// round's `Context::default()` judges the budget by: a fixed start would use up the run's `max_duration_hours` once
/// that long had passed since it, and the rounds would stop dispatching for that.
async fn working(store: &Store, path: &PathBuf) -> R {
    // The project's specification first: StartRun adopts it (docs/adr/ADR-031.md decision 1).
    exec(
        path,
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);",
    )?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    exec(
        path,
        "UPDATE runs SET state = 'RUNNING', spec_id = 's1' WHERE run_id = 'R1';
         INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sd', 'claude', 'developer', '1', '{\"structured_events\": true}');
         UPDATE role_bindings SET session_id = 'sd' WHERE run_id = 'R1' AND role = 'developer';
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
           ('T0', 'R1', 's1', 'RUNNING', 2, 'developer', 0, 1, 1),
           ('T1', 'R1', 's1', 'READY', 1, 'developer', 0, 2, 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, agent, started_at)
           VALUES ('A0', 'T0', 'RUNNING', 1, 1, 0, 'claude', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));",
    )
}

/// Run R1 on spec s1: a binding change's package then names the run's spec (with none it says so with nulls, CR-014).
fn on_a_spec(path: &PathBuf) -> R {
    exec(
        path,
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         UPDATE runs SET spec_id = 's1' WHERE run_id = 'R1';",
    )
}

/// A0 ends and T0 with it.
fn a0_ends(path: &PathBuf) -> R {
    exec(
        path,
        "UPDATE attempts SET state = 'SETTLED', ended_at = '2026-11-09T00:01:00Z' WHERE attempt_id = 'A0';
         UPDATE tasks SET state = 'IMPLEMENTED', revision = 3 WHERE task_id = 'T0';",
    )
}

#[tokio::test]
async fn a_changed_role_is_rebound_at_its_checkpoint_with_the_next_epoch() -> R {
    // ADR-022 decision 8 (REQ-018 behaviour 5): a change waits while the role has an attempt PREPARED, STARTING or
    // RUNNING; the roles it does not change move to the new revision at once; once the role's attempt ended, its
    // binding becomes the new one at epoch+1 with no session yet, one team.binding_applied event; then the run is at
    // the revision. A second checkpoint changes nothing.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex", "model": "m-test"}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let bindings = |path: &PathBuf| {
        values(
            path,
            "SELECT role, agent, model, role_epoch, config_revision, session_id FROM role_bindings \
             WHERE run_id = 'R1' ORDER BY role",
        )
    };
    let waiting = bindings(&path)?;
    let developer = waiting
        .iter()
        .find(|row| row[0] == "developer")
        .ok_or("no developer")?;
    assert_eq!(
        developer[1..],
        [
            json!("claude"),
            Value::Null,
            json!(1),
            json!(0),
            json!("sd")
        ],
        "A0 still runs"
    );
    for row in waiting.iter().filter(|row| row[0] != "developer") {
        assert_eq!((&row[3], &row[4]), (&json!(1), &json!(1)), "{row:?}");
    }
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM runs WHERE run_id = 'R1'"
        )?,
        vec![vec![0]]
    );
    let applied = "SELECT count(*) FROM events WHERE kind = 'team.binding_applied'";
    assert_eq!(rows::<i64>(&path, applied)?, vec![vec![0]]);
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let developer = bindings(&path)?
        .into_iter()
        .find(|row| row[0] == "developer")
        .ok_or("no developer")?;
    assert_eq!(
        developer[1..],
        [
            json!("codex"),
            json!("m-test"),
            json!(2),
            json!(1),
            Value::Null
        ]
    );
    let event: Value = serde_json::from_str(
        &rows::<String>(
            &path,
            "SELECT payload_json FROM events WHERE kind = 'team.binding_applied'",
        )?[0][0],
    )?;
    assert_eq!(
        event,
        json!({
            "run_id": "R1", "role": "developer", "config_revision": 1,
            "from": {"agent": "claude", "model": null, "role_epoch": 1, "session_id": "sd"},
            "to": {"agent": "codex", "model": "m-test", "role_epoch": 2},
        })
    );
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM runs WHERE run_id = 'R1'"
        )?,
        vec![vec![1]]
    );
    let events = rows::<i64>(&path, "SELECT count(*) FROM events")?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(rows::<i64>(&path, "SELECT count(*) FROM events")?, events);
    Ok(())
}

#[tokio::test]
async fn a_change_made_while_a_run_is_incomplete_applies_at_its_first_checkpoint_after_resume_run()
-> R {
    // docs/adr/ADR-031.md correction D (-501; the test plan's 停住之后的写入口 (8)) and decision 16: R1 INCOMPLETE as its
    // Commander decides it (its run.result published, nothing of it running) is behind no checkpoint while stopped; a
    // ConfigureTeam changes the developer. ResumeRun takes R1 back to RUNNING; the first checkpoint after it applies the
    // change: team.binding_applied is R1's and comes after the ResumeRun's accepted event.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    a0_ends(&path)?;
    store
        .commit(crate::persistence::Commit {
            cas: vec![crate::persistence::StateCas {
                id: "R1".to_owned(),
                expected_revision: 0,
                change: crate::persistence::Change::Run(crate::protocol::RunState::Incomplete),
            }],
            ..crate::persistence::Commit::default()
        })
        .await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex", "model": "m-test"}}),
        ))
        .await?;
    assert_eq!(
        store.runner_waiting("p1").await?.team_behind,
        Vec::<String>::new(),
        "stopped"
    );
    let CommandOutcome::Accepted { event_seq, .. } = store
        .submit_command(SubmitCommand {
            command_id: "c-resume".to_owned(),
            idempotency_key: "k-resume".to_owned(),
            kind: "ResumeRun".to_owned(),
            run_id: "R1".to_owned(),
            expected_revision: 1,
            payload: json!({"reason": "test"}),
            payload_sha256: format!("{:064}", 7),
            target: RunTarget::Resume,
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p1".to_owned(),
                event_id: "e-resume".to_owned(),
                run_id: Some("R1".to_owned()),
                kind: crate::kinds::ProducedEventKind::RunResumed,
                payload: json!({"reason": "test"}),
            },
            outbox: None,
        })
        .await?
    else {
        return Err("ResumeRun not accepted".into());
    };
    assert_eq!(store.runner_waiting("p1").await?.team_behind, ["R1"]);
    assert!(
        store
            .team_checkpoint("R1", crate::persistence::Availability::default())
            .await?
    );
    let applied = values(
        &path,
        "SELECT run_id, seq, json_extract(payload_json, '$.to.agent') FROM events \
         WHERE kind = 'team.binding_applied'",
    )?;
    let [row] = applied.as_slice() else {
        return Err(format!("not one binding applied: {applied:?}").into());
    };
    assert_eq!((&row[0], &row[2]), (&json!("R1"), &json!("codex")));
    assert!(
        row[1].as_i64() > Some(event_seq),
        "after the ResumeRun's event {event_seq}: {row:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_role_waiting_for_its_checkpoint_is_not_dispatched_and_its_next_attempt_has_the_new_binding()
-> R {
    // ADR-022 decisions 8 and 9: while the developer's change waits for A0 to end, no developer task is leased under
    // the old binding; after the checkpoint (and a session for the new epoch) the next attempt carries the binding's
    // epoch, revision, agent and session.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"model": "m-2"}}),
        ))
        .await?;
    let round = store.schedule_round("R1", context.clone()).await?;
    assert!(round.dispatched.is_none(), "{round:?}");
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    exec(
        &path,
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sd2', 'claude', 'developer', '1', '{\"structured_events\": true}');
         UPDATE role_bindings SET session_id = 'sd2' WHERE run_id = 'R1' AND role = 'developer';",
    )?;
    // The new holder has its first input first (ADR-024 decision 4): its session start delivered to sd2.
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    assert!(
        store
            .deliver_session_start(&start.message_id, "sd2")
            .await?
    );
    let round = store.schedule_round("R1", context).await?;
    assert!(round.dispatched.is_some(), "{round:?}");
    assert_eq!(
        values(
            &path,
            "SELECT agent, role_epoch, config_revision, session_id FROM attempts WHERE task_id = 'T1'"
        )?,
        vec![vec![json!("claude"), json!(2), json!(1), json!("sd2")]]
    );
    Ok(())
}

#[tokio::test]
async fn a_removed_role_is_blocked_at_a_new_epoch_and_one_added_again_does_not_restart_at_1() -> R {
    // ADR-022 decision 8: a role the revision adds is bound at its checkpoint; one it removes keeps its row, BLOCKED
    // (AGENT_UNAVAILABLE) at epoch+1, so a holder of an old epoch stays fenced when the role comes back.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    let auditor = || {
        values(
            &path,
            "SELECT agent, role_epoch, config_revision, state, blocked_reason FROM role_bindings \
             WHERE run_id = 'R1' AND role = 'auditor'",
        )
    };
    let added = json!({"auditor": {"agent": "pi", "prompt": "builtin:qa"}});
    store
        .submit_command(team_change("add", 0, added.clone()))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        auditor()?,
        vec![vec![
            json!("pi"),
            json!(1),
            json!(1),
            json!("ACTIVE"),
            Value::Null
        ]]
    );
    store
        .submit_command(team_change("remove", 1, json!({"auditor": null})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        auditor()?,
        vec![vec![
            json!("pi"),
            json!(2),
            json!(2),
            json!("BLOCKED"),
            json!("AGENT_UNAVAILABLE")
        ]]
    );
    // M2T07R-152: a removed role is not a change of the revisions that follow, and the view tells it from a role
    // blocked for its availability.
    exec(
        &path,
        "UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'AGENT_UNAVAILABLE' \
         WHERE run_id = 'R1' AND role = 'developer'",
    )?;
    let removed = || -> R<Vec<(String, bool)>> {
        Ok(super::view(
            &Connection::open(&path)?,
            "R1",
            "p1",
            &crate::resource_bundle::Bundle::current().version(),
        )?
        .members
        .into_iter()
        .filter(|m| m.state == "BLOCKED")
        .map(|m| (m.role, m.removed))
        .collect())
    };
    assert_eq!(
        removed()?,
        vec![
            ("developer".to_owned(), false),
            ("auditor".to_owned(), true)
        ]
    );
    store
        .submit_command(team_change("other", 2, json!({"cto": {"model": "m-cto"}})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        auditor()?,
        vec![vec![
            json!("pi"),
            json!(2),
            json!(3),
            json!("BLOCKED"),
            json!("AGENT_UNAVAILABLE")
        ]]
    );
    assert_eq!(
        removed()?,
        vec![
            ("developer".to_owned(), false),
            ("auditor".to_owned(), true)
        ]
    );
    store.submit_command(team_change("again", 3, added)).await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        auditor()?,
        vec![vec![
            json!("pi"),
            json!(3),
            json!(4),
            json!("ACTIVE"),
            Value::Null
        ]]
    );
    let kinds = rows::<String>(
        &path,
        "SELECT json_extract(payload_json, '$.role') || ':' || coalesce(json_extract(payload_json, '$.to.role_epoch'), 'removed') \
         FROM events WHERE kind = 'team.binding_applied' ORDER BY seq",
    )?;
    assert_eq!(
        kinds,
        vec![
            vec!["auditor:1".to_owned()],
            vec!["auditor:removed".to_owned()],
            vec!["cto:2".to_owned()],
            vec!["auditor:3".to_owned()]
        ]
    );
    Ok(())
}

/// R1's binding of `role`: agent, model, role_epoch, config_revision, state, blocked_reason, session_id.
fn binding(path: &PathBuf, role: &str) -> R<Vec<Value>> {
    Ok(values(
        path,
        &format!(
            "SELECT agent, model, role_epoch, config_revision, state, blocked_reason, session_id FROM role_bindings \
             WHERE run_id = 'R1' AND role = '{role}'"
        ),
    )?
    .pop()
    .ok_or("no binding")?)
}

fn applied(path: &PathBuf) -> R<i64> {
    Ok(rows::<i64>(
        path,
        "SELECT count(*) FROM events WHERE kind = 'team.binding_applied'",
    )?[0][0])
}

#[tokio::test]
async fn a_role_blocked_for_its_availability_is_not_a_changed_role() -> R {
    // M2T07R-01, -51 (decision 8, second version): a revision that changes another role leaves a role blocked for its
    // availability as it is (state, reason, epoch, session) and moves it to the revision; removing such a role is a
    // change: epoch+1 and an event.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    exec(
        &path,
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sq', 'pi', 'qa', '1', '{}');
         UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH', session_id = 'sq'
           WHERE run_id = 'R1' AND role = 'qa';
         UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'AGENT_UNAVAILABLE'
           WHERE run_id = 'R1' AND role = 'researcher';",
    )?;
    store
        .submit_command(team_change("cto", 0, json!({"cto": {"model": "m-cto"}})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "qa")?,
        [
            json!("pi"),
            Value::Null,
            json!(1),
            json!(1),
            json!("BLOCKED"),
            json!("BLOCKED_AUTH"),
            json!("sq")
        ]
    );
    assert_eq!(applied(&path)?, 1, "only the cto");
    store
        .submit_command(team_change("drop", 1, json!({"researcher": null})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(binding(&path, "researcher")?[2..4], [json!(2), json!(2)]);
    assert_eq!(applied(&path)?, 2, "the removal is an event");
    Ok(())
}

#[tokio::test]
async fn an_unchanged_role_moves_to_the_revision_while_its_attempt_runs() -> R {
    // M2T07R-03: a role the revision does not change is not held back by its live attempt; its next attempt records
    // the new revision, and the run follows once the changed roles are there too.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change("cto", 0, json!({"cto": {"model": "m-cto"}})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(binding(&path, "developer")?[2..4], [json!(1), json!(1)]);
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM runs WHERE run_id = 'R1'"
        )?,
        vec![vec![1]]
    );
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    let round = store.schedule_round("R1", context).await?;
    assert!(round.dispatched.is_some(), "{round:?}");
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM attempts WHERE task_id = 'T1'"
        )?,
        vec![vec![1]]
    );
    Ok(())
}

#[tokio::test]
async fn a_change_waits_for_a_prepared_or_starting_attempt_too() -> R {
    // M2T07R-55 (1): the checkpoint is a role with no attempt PREPARED, STARTING or RUNNING.
    for state in ["PREPARED", "STARTING"] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        working(&store, &path).await?;
        exec(
            &path,
            &format!("UPDATE attempts SET state = '{state}' WHERE attempt_id = 'A0';"),
        )?;
        store
            .submit_command(team_change(
                "dev",
                0,
                json!({"developer": {"agent": "codex"}}),
            ))
            .await?;
        store
            .team_checkpoint("R1", crate::persistence::Availability::default())
            .await?;
        assert_eq!(
            binding(&path, "developer")?[0..3],
            [json!("claude"), Value::Null, json!(1)],
            "{state}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_change_of_the_prompt_alone_is_a_new_epoch() -> R {
    // M2T07R-55 (2): fallback, prompt and session independence are part of a role's configuration.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "prompt",
            0,
            json!({"developer": {"prompt": "builtin:cto"}, "qa": {"fallback": ["claude"]}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(binding(&path, "developer")?[2], json!(2));
    assert_eq!(binding(&path, "qa")?[2], json!(2));
    assert_eq!(binding(&path, "cto")?[2], json!(1));
    Ok(())
}

#[tokio::test]
async fn a_change_to_an_unavailable_agent_keeps_the_old_binding_until_the_agent_is_there() -> R {
    // M2T07R-52 (REQ-019 decision 2, failure mode 3): with its new agent unavailable the role keeps its binding and
    // epoch, one team.binding_refused is written for the role and revision, and it waits; once the agent is available it
    // is applied.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    let codex: std::collections::BTreeSet<String> = ["codex".to_owned()].into();
    store.team_checkpoint("R1", codex.clone()).await?;
    store.team_checkpoint("R1", codex).await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("claude"), Value::Null, json!(1), json!(0)]
    );
    let refused = values(
        &path,
        "SELECT json_extract(payload_json, '$.role'), json_extract(payload_json, '$.agent') FROM events \
         WHERE kind = 'team.binding_refused'",
    )?;
    assert_eq!(refused, vec![vec![json!("developer"), json!("codex")]]);
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM runs WHERE run_id = 'R1'"
        )?,
        vec![vec![0]]
    );
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("codex"), Value::Null, json!(2), json!(1)]
    );
    Ok(())
}

/// The developer of R1 as the team view shows it: its agent, epoch and what is pending for it.
fn shown_developer(path: &PathBuf) -> R<Value> {
    let view = super::view(
        &Connection::open(path)?,
        "R1",
        "p1",
        &crate::resource_bundle::Bundle::current().version(),
    )?;
    let member = view
        .members
        .into_iter()
        .find(|m| m.role == "developer")
        .ok_or("no developer")?;
    Ok(json!([member.agent, member.role_epoch, member.pending]))
}

#[tokio::test]
async fn a_refused_change_leaves_the_old_binding_working_until_its_agent_is_there() -> R {
    // M2T07R-150 (REQ-019 decision 2 and failure mode 3, ADR-022 decision 8 third version): while the change's new agent
    // is unavailable the change is refused and the old binding, its epoch and session go on being dispatched, the role
    // never vacant; once the agent is there the role is held again until its next checkpoint, where the change is
    // applied. Each turn of the verdict is one event, however many checkpoints see it.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    let codex: std::collections::BTreeSet<String> = ["codex".to_owned()].into();
    let refused = json!(["claude", 1, {"cause": "config", "agent": "codex", "model": null, "config_revision": 1, "refused": "AGENT_UNAVAILABLE"}]);
    // Refused while A0 runs too: the old binding is not held back for a change that cannot be applied.
    store.team_checkpoint("R1", codex.clone()).await?;
    assert_eq!(shown_developer(&path)?, refused);
    a0_ends(&path)?;
    store.team_checkpoint("R1", codex.clone()).await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("claude"), Value::Null, json!(1), json!(0)]
    );
    assert_eq!(
        shown_developer(&path)?,
        json!(["claude", 1, {"cause": "config", "agent": "codex", "model": null, "config_revision": 1, "refused": "AGENT_UNAVAILABLE"}])
    );
    store.pace_run("R1", context.clone()).await?;
    let round = store.schedule_round("R1", context.clone()).await?;
    assert!(round.dispatched.is_some(), "{round:?}");
    assert_eq!(
        values(
            &path,
            "SELECT agent, role_epoch, session_id, config_revision FROM attempts WHERE task_id = 'T1'"
        )?,
        vec![vec![json!("claude"), json!(1), json!("sd"), json!(0)]]
    );
    // The agent is there while T1's attempt is live: the role is held, T2 waits.
    exec(
        &path,
        "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
           ('T2', 'R1', 's1', 'READY', 1, 'developer', 0, 3, 1);",
    )?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("claude"), Value::Null, json!(1), json!(0)]
    );
    assert_eq!(
        shown_developer(&path)?,
        json!(["claude", 1, {"cause": "config", "agent": "codex", "model": null, "config_revision": 1, "refused": null}])
    );
    let round = store.schedule_round("R1", context.clone()).await?;
    assert!(round.dispatched.is_none(), "{round:?}");
    exec(
        &path,
        "UPDATE attempts SET state = 'SETTLED', ended_at = '2026-11-09T00:02:00Z' WHERE task_id = 'T1';
         UPDATE tasks SET state = 'IMPLEMENTED' WHERE task_id = 'T1';",
    )?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("codex"), Value::Null, json!(2), json!(1)]
    );
    assert_eq!(
        rows::<String>(
            &path,
            "SELECT kind FROM events WHERE kind LIKE 'team.binding_%' ORDER BY seq"
        )?,
        vec![
            vec!["team.binding_refused".to_owned()],
            vec!["team.binding_pending".to_owned()],
            vec!["team.binding_applied".to_owned()]
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_change_to_an_agent_not_looked_at_yet_waits_without_a_verdict() -> R {
    // ADR-022 decisions 8 and 10: the registry looks at agents in its own task; until it has looked at the change's new
    // agent the change waits, held, with no event; then it is judged.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    // The registry has looked at claude only: codex, which the change names, is not known yet (M2T07R-255: whatever
    // the team read before the checkpoint named).
    let unknown = crate::persistence::Availability {
        available: Some(["claude".to_owned()].into()),
        unavailable: Default::default(),
        auth_missing: Default::default(),
    };
    store.team_checkpoint("R1", unknown).await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("claude"), Value::Null, json!(1), json!(0)]
    );
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT count(*) FROM events WHERE kind LIKE 'team.binding_%'"
        )?,
        vec![vec![0]]
    );
    assert_eq!(
        shown_developer(&path)?,
        json!(["claude", 1, {"cause": "config", "agent": "codex", "model": null, "config_revision": 1, "refused": null}])
    );
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("codex"), Value::Null, json!(2), json!(1)]
    );
    Ok(())
}

#[tokio::test]
async fn a_refusal_holds_for_its_revision_only() -> R {
    // M2T07R-150 (ADR-022 decision 8 third version): a later revision is judged afresh, whatever the earlier one's
    // verdict: pending until its own checkpoint, then applied if its agent is there.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    let codex: std::collections::BTreeSet<String> = ["codex".to_owned()].into();
    store.team_checkpoint("R1", codex.clone()).await?;
    store
        .submit_command(team_change("pi", 1, json!({"developer": {"agent": "pi"}})))
        .await?;
    assert_eq!(
        shown_developer(&path)?,
        json!(["claude", 1, {"cause": "config", "agent": "pi", "model": null, "config_revision": 2, "refused": null}])
    );
    store.team_checkpoint("R1", codex).await?;
    assert_eq!(
        binding(&path, "developer")?[0..4],
        [json!("pi"), Value::Null, json!(2), json!(2)]
    );
    Ok(())
}

#[tokio::test]
async fn a_role_with_no_session_yet_has_its_tasks_wait_not_blocked() -> R {
    // M2T07R-50: right after its checkpoint a role has no session (the binder gives it one); the pace that follows does
    // not judge its tasks by capabilities it does not have yet, and no round dispatches them.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"model": "m-2"}}),
        ))
        .await?;
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(binding(&path, "developer")?[6], Value::Null);
    store.pace_run("R1", context.clone()).await?;
    let round = store.schedule_round("R1", context).await?;
    assert!(round.dispatched.is_none(), "{round:?}");
    assert_eq!(
        values(
            &path,
            "SELECT state, blocked_reason FROM tasks WHERE task_id = 'T1'"
        )?,
        vec![vec![json!("READY"), Value::Null]]
    );
    Ok(())
}

#[tokio::test]
async fn an_attempt_records_its_bindings_revision_while_the_run_is_behind() -> R {
    // M2T07R-55 (3), REQ-018 behaviour 6: while the developer's change waits for A0, the run stays at revision 0; the
    // cto, unchanged, is at revision 1, and its next attempt records 1, its binding's, not the run's.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    exec(
        &path,
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sc', 'claude', 'cto', '1', '{\"structured_events\": true}');
         UPDATE role_bindings SET session_id = 'sc' WHERE run_id = 'R1' AND role = 'cto';
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
           ('T9', 'R1', 's1', 'READY', 1, 'cto', 0, 9, 1);",
    )?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT config_revision FROM runs WHERE run_id = 'R1'"
        )?,
        vec![vec![0]]
    );
    let context = crate::decision::Context {
        required_capabilities: [
            ("cto".to_owned(), ["structured_events".to_owned()].into()),
            (
                "developer".to_owned(),
                ["structured_events".to_owned()].into(),
            ),
        ]
        .into(),
        ..crate::decision::Context::default()
    };
    let round = store.schedule_round("R1", context).await?;
    assert!(round.dispatched.is_some(), "{round:?}");
    assert_eq!(
        values(
            &path,
            "SELECT task_id, config_revision FROM attempts WHERE task_id IN ('T1', 'T9')"
        )?,
        vec![vec![json!("T9"), json!(1)]]
    );
    Ok(())
}

#[tokio::test]
async fn the_binder_binds_a_session_per_role_and_epoch_or_blocks_an_unavailable_agent() -> R {
    // docs/adr/ADR-022.md decision 9: the bindings waiting for a session are listed (a removed role is not); a grant
    // writes the session (one per run, role and epoch) and binds it; an unavailable agent blocks the binding, and a
    // later grant makes it active again.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change("drop", 0, json!({"researcher": null})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let waiting = store.runner_waiting("p1").await?.staffing;
    let roles: Vec<&str> = waiting.iter().map(|u| u.role.as_str()).collect();
    assert_eq!(roles, ["commander", "cto", "developer", "qa", "reviewer"]);
    let developer = waiting
        .iter()
        .find(|u| u.role == "developer")
        .ok_or("no developer")?
        .clone();
    let grant = |epoch: i64| crate::persistence::SessionGrant {
        run_id: "R1".to_owned(),
        role: "developer".to_owned(),
        role_epoch: epoch,
        agent: "claude".to_owned(),
        agent_version: "2.1.318 (Claude Code)".to_owned(),
        capabilities: json!({"structured_events": true, "resume": true}),
        identity: granted_identity(),
    };
    assert!(
        !store.bind_session(grant(2)).await?,
        "another epoch is not granted"
    );
    // Blocked by staffing (docs/adr/ADR-030.md decision 5) where the binder blocked it before.
    assert!(
        store
            .staff(crate::persistence::StaffChange {
                run_id: developer.run_id.clone(),
                role: developer.role.clone(),
                role_epoch: developer.role_epoch,
                agent: developer.agent.clone(),
                write: crate::persistence::StaffWrite::Block {
                    reason: crate::protocol::BlockedReason::AgentUnavailable,
                    missing: vec!["claude:not_installed".to_owned()],
                    evidence: crate::persistence::Evidence {
                        sha256: "1".repeat(64).into(),
                        bytes: 2,
                    },
                },
            })
            .await?
    );
    assert_eq!(
        binding(&path, "developer")?[4..6],
        [json!("BLOCKED"), json!("AGENT_UNAVAILABLE")]
    );
    assert!(store.bind_session(grant(1)).await?);
    let session = crate::persistence::session_id("R1", "developer", 1);
    assert_eq!(
        binding(&path, "developer")?[4..7],
        [json!("ACTIVE"), Value::Null, json!(session)]
    );
    assert_eq!(
        values(
            &path,
            &format!(
                "SELECT agent, role, agent_version FROM sessions WHERE session_id = '{session}'"
            )
        )?,
        vec![vec![
            json!("claude"),
            json!("developer"),
            json!("2.1.318 (Claude Code)")
        ]]
    );
    assert!(!store.bind_session(grant(1)).await?, "bound once");
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT count(*) FROM events WHERE kind IN ('team.session_bound', 'team.binding_blocked')"
        )?,
        vec![vec![2]]
    );
    Ok(())
}

#[tokio::test]
async fn a_dispatch_resumes_the_agents_own_session_only_where_the_session_can_be_resumed() -> R {
    // M2T07R-257 (ADR-022 decision 9): the agent's own session id goes with a dispatch only when the session's
    // capabilities have resume; otherwise the turn starts a session of its own. The id is from A0, a turn of the
    // session that completed, as its settle records it (a session.native event; ADR-024 decision 4, M2T17R-450, -600).
    for (capabilities, resumed) in [
        (
            r#"{"structured_events": true, "resume": true}"#,
            Some("n-1"),
        ),
        (r#"{"structured_events": true, "resume": false}"#, None),
        (r#"{"structured_events": true}"#, None),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        working(&store, &path).await?;
        a0_ends(&path)?;
        exec(
            &path,
            &format!(
                "UPDATE sessions SET native_id = 'n-1', capabilities_json = '{capabilities}' WHERE session_id = 'sd';
                 UPDATE attempts SET session_id = 'sd' WHERE attempt_id = 'A0';
                 INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
                   ('p1', 'A0/session.native', 'R1', 'session.native',
                    '{{\"session_id\": \"sd\", \"native_id\": \"n-1\", \"attempt_id\": \"A0\"}}',
                    '2026-11-09T00:01:00Z');"
            ),
        )?;
        let context = crate::decision::Context {
            required_capabilities: [(
                "developer".to_owned(),
                ["structured_events".to_owned()].into(),
            )]
            .into(),
            ..crate::decision::Context::default()
        };
        let round = store.schedule_round("R1", context).await?;
        assert!(round.dispatched.is_some(), "{round:?}");
        let notice = store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|d| d.task_id == "T1")
            .ok_or("no notice")?;
        assert_eq!(
            notice.assignment.native_session.as_deref(),
            resumed,
            "{capabilities}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_agents_to_look_at_include_every_bindings_not_only_the_teams() -> R {
    // M2T07R-250 (ADR-022 decision 10): an agent no role of the current team names, but a binding of a run not ended
    // still holds (a change not applied yet, or refused), is looked at too.
    let dir = tempfile::tempdir()?;
    let (store, _path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "away",
            0,
            json!({"cto": {"agent": "pi"}, "developer": {"agent": "codex"}}),
        ))
        .await?;
    let waiting = store.runner_waiting("p1").await?;
    assert!(waiting.agents.contains("claude"), "{:?}", waiting.agents);
    Ok(())
}

#[tokio::test]
async fn the_agents_to_look_at_include_the_fallbacks_of_each_bindings_revision() -> R {
    // docs/adr/ADR-030.md decision 2: a role's fallbacks in the revision its binding was made at are looked at too, so
    // its candidates have facts when staffing evaluates its order; the current team's fallbacks as well.
    let dir = tempfile::tempdir()?;
    let (store, _path) = open(&dir)?;
    let claude_only = json!({
        "commander": {"agent": "claude"},
        "cto": {"agent": "claude"},
        "developer": {"agent": "claude"},
        "qa": {"agent": "claude", "fallback": ["pi"]},
        "researcher": {"agent": "claude"},
        "reviewer": {"agent": "claude"},
    });
    store
        .submit_command(team_change("claude-only", 0, claude_only))
        .await?;
    assert_eq!(
        store.runner_waiting("p1").await?.agents,
        ["claude".to_owned(), "pi".to_owned()].into(),
        "the current team's fallbacks"
    );
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "no-fallback",
            1,
            json!({"qa": {"agent": "claude", "fallback": []}}),
        ))
        .await?;
    // R1's qa binding is still at revision 1 (the change waits for its checkpoint): its fallback pi is looked at.
    assert_eq!(
        store.runner_waiting("p1").await?.agents,
        ["claude".to_owned(), "pi".to_owned()].into(),
        "the fallbacks of R1's qa binding's revision"
    );
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        store.runner_waiting("p1").await?.agents,
        ["claude".to_owned()].into(),
        "no binding's revision names pi any more"
    );
    Ok(())
}

/// R1 as `working` leaves it, with the state a Commander's handover package names (REQ-019 b4): two APPLIED decisions
/// and a REJECTED one, an OPEN, a REOPENED and a RESOLVED issue, a QUEUED and a DELIVERED input, an outbox row
/// PENDING, one DEAD_LETTER and one ACKED, and candidate C1 FROZEN.
fn handover_state(path: &PathBuf) -> R {
    exec(
        path,
        "INSERT INTO decisions(decision_id, run_id, role_epoch, expected_revision, payload_json, state) VALUES
           ('D2', 'R1', 1, 1, '{}', 'APPLIED'), ('D1', 'R1', 1, 1, '{}', 'APPLIED'),
           ('D3', 'R1', 1, 1, '{}', 'REJECTED');
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256,
           test_plan_sha256, source_path, state, created_at) VALUES
           ('C1', 'R1', printf('%040d', 1), printf('%040d', 2), printf('%064d', 1), printf('%064d', 3),
            printf('%064d', 4), '/repo', 'FROZEN', '2026-11-09T00:00:00Z');
         INSERT INTO issues(issue_id, run_id, fingerprint, severity, state, description) VALUES
           ('I1', 'R1', 'f1', 'high', 'OPEN', 'd'), ('I2', 'R1', 'f2', 'low', 'REOPENED', 'd'),
           ('I3', 'R1', 'f3', 'low', 'RESOLVED', 'd');
         INSERT INTO input_queue(input_id, run_id, kind, target_role, state, payload_json) VALUES
           ('Q1', 'R1', 'STEER', 'developer', 'QUEUED', '{}'), ('Q2', 'R1', 'ASK', NULL, 'DELIVERED', '{}');
         INSERT INTO outbox(message_id, event_seq, run_id, recipient_role, payload_json, state) VALUES
           ('M1', (SELECT min(seq) FROM events), 'R1', 'developer', '{}', 'PENDING'),
           ('M2', (SELECT min(seq) FROM events), 'R1', 'qa', '{}', 'DEAD_LETTER'),
           ('M3', (SELECT min(seq) FROM events), 'R1', 'qa', '{}', 'ACKED');",
    )
}

/// A store whose every commit fails while its flag is set.
#[derive(Debug, Default)]
struct FailingCommits(std::sync::atomic::AtomicBool);

impl crate::persistence::FaultHooks for FailingCommits {
    fn before_commit(&self) -> Result<(), crate::persistence::PersistError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err(crate::persistence::PersistError::IntegrityViolation(
                "a failed commit".to_owned(),
            ))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn a_commander_change_writes_binding_package_and_session_start_in_one_transaction() -> R {
    // REQ-019 b2, b4 (M2-T17): the commander's change applies at its checkpoint with, in the same transaction, its
    // binding at epoch 2, team.binding_applied, a handoff.prepared event and one runtime session.start notice to the
    // commander at epoch 2 carrying the role-change package: the goal, the run's spec and candidate, and the ids of
    // its state as the database holds them. A checkpoint whose commit fails writes none of it.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let faults = std::sync::Arc::new(FailingCommits::default());
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: faults.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    exec(
        &path,
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-09T00:00:00Z');",
    )?;
    working(&store, &path).await?;
    handover_state(&path)?;
    store
        .submit_command(team_change("pi", 0, json!({"commander": {"agent": "pi"}})))
        .await?;
    let before = rows::<i64>(
        &path,
        "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM outbox)",
    )?;
    faults.0.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        store
            .team_checkpoint("R1", crate::persistence::Availability::default())
            .await
            .is_err()
    );
    assert_eq!(
        binding(&path, "commander")?[..3],
        [json!("codex"), Value::Null, json!(1)]
    );
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM outbox)"
        )?,
        before,
        "a failed commit writes nothing"
    );
    faults.0.store(false, std::sync::atomic::Ordering::SeqCst);
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "commander")?,
        [
            json!("pi"),
            Value::Null,
            json!(2),
            json!(1),
            json!("ACTIVE"),
            Value::Null,
            Value::Null
        ]
    );
    let prepared = values(
        &path,
        "SELECT seq, payload_json FROM events WHERE kind = 'handoff.prepared'",
    )?;
    assert_eq!(prepared.len(), 1, "one handoff.prepared event");
    let notices = values(
        &path,
        "SELECT message_id, event_seq, recipient_role, role_epoch, state, payload_json FROM outbox \
         WHERE json_extract(payload_json, '$.kind') = 'session.start'",
    )?;
    assert_eq!(notices.len(), 1, "one session.start notice");
    let notice = &notices[0];
    assert_eq!(
        notice[1], prepared[0][0],
        "the notice points at the handoff event"
    );
    assert_eq!(
        notice[2..5],
        [json!("commander"), json!(2), json!("PENDING")]
    );
    let payload: Value = serde_json::from_str(notice[5].as_str().ok_or("payload")?)?;
    assert_eq!(payload["notice"], "runtime");
    assert_eq!(
        (&payload["role"], &payload["role_epoch"]),
        (&json!("commander"), &json!(2))
    );
    let package: crate::protocol::ContextHandoff = crate::protocol::decode(&payload["package"])?;
    assert_eq!(
        (
            package.goal.as_str(),
            package.spec_revision,
            package.spec_sha256.clone()
        ),
        ("g", Some(1), Some(format!("{:064}", 1)))
    );
    assert_eq!(package.candidate.map(|c| c.id).as_deref(), Some("C1"));
    let ids = |sql: &str| -> R<Vec<String>> {
        Ok(rows::<String>(&path, sql)?.into_iter().flatten().collect())
    };
    assert_eq!(
        package.state,
        Some(crate::protocol::HandoffState {
            applied_decision_ids: ids(
                "SELECT decision_id FROM decisions WHERE run_id = 'R1' AND state = 'APPLIED' ORDER BY 1"
            )?,
            open_issue_ids: ids(
                "SELECT issue_id FROM issues WHERE run_id = 'R1' AND state IN ('OPEN', 'REOPENED') ORDER BY 1"
            )?,
            unacked_message_ids: ids(&format!(
                "SELECT message_id FROM outbox WHERE run_id = 'R1' AND state <> 'ACKED' AND message_id <> '{}' \
                 ORDER BY 1",
                notice[0].as_str().ok_or("id")?
            ))?,
            queued_input_ids: ids(
                "SELECT input_id FROM input_queue WHERE run_id = 'R1' AND state = 'QUEUED' ORDER BY 1"
            )?,
        })
    );
    assert_eq!(
        package
            .state
            .as_ref()
            .map(|s| s.applied_decision_ids.clone()),
        Some(vec!["D1".to_owned(), "D2".to_owned()]),
        "the fixture's own"
    );
    Ok(())
}

#[tokio::test]
async fn a_change_of_any_role_in_a_run_without_a_spec_applies_with_a_package_saying_so() -> R {
    // CR-014 (REQ-018 behaviour 5, REQ-019 behaviours 2 and 4; M2T17R-100): a run with no specification yet has the
    // commander's and the developer's changes applied at their checkpoint like any other, nothing refused; each new
    // holder's package is valid with its digest and revision null; once the run has a spec, the next change's package
    // names it.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .submit_command(team_change(
            "both",
            0,
            json!({"commander": {"agent": "pi"}, "developer": {"agent": "codex"}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    for (role, agent) in [("commander", "pi"), ("developer", "codex")] {
        assert_eq!(
            binding(&path, role)?[..3],
            [json!(agent), Value::Null, json!(2)],
            "{role}"
        );
    }
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT count(*) FROM events WHERE kind = 'team.binding_refused'"
        )?,
        [[0]]
    );
    let packages = |path: &PathBuf| -> R<Vec<crate::protocol::ContextHandoff>> {
        rows::<String>(
            path,
            "SELECT json_extract(payload_json, '$.package') FROM outbox \
             WHERE json_extract(payload_json, '$.kind') = 'session.start' ORDER BY recipient_role, role_epoch",
        )?
        .into_iter()
        .flatten()
        .map(|p| Ok(crate::protocol::decode(&serde_json::from_str::<Value>(&p)?)?))
        .collect()
    };
    let first = packages(&path)?;
    assert_eq!(
        first
            .iter()
            .map(|p| (p.role.as_str(), p.spec_sha256.as_deref(), p.spec_revision))
            .collect::<Vec<_>>(),
        [("commander", None, None), ("developer", None, None)]
    );
    on_a_spec(&path)?;
    store
        .submit_command(team_change(
            "dev2",
            1,
            json!({"developer": {"agent": "pi"}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let later = packages(&path)?;
    let developer3 = later
        .iter()
        .find(|p| p.role == "developer" && p.role_epoch == 3)
        .ok_or("no developer package at epoch 3")?;
    assert_eq!(
        (developer3.spec_sha256.as_deref(), developer3.spec_revision),
        (Some(format!("{:064}", 1).as_str()), Some(1))
    );
    Ok(())
}

#[tokio::test]
async fn a_session_start_goes_once_to_its_epochs_session_and_a_superseded_one_never() -> R {
    // ADR-024 decision 4: the runner sees a commander's session.start notice with its package and the binding's
    // epoch and session; it is delivered only to the session of the notice's own epoch, once (receipt, ACKED,
    // handoff.delivered); a notice whose epoch the binding has passed is never delivered, only superseded (receipt
    // rejected STALE_ROLE_EPOCH, ACKED, handoff.superseded).
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    let change = |key: &str, expected: i64, agent: &str| {
        team_change(key, expected, json!({"commander": {"agent": agent}}))
    };
    let checkpoint = || store.team_checkpoint("R1", crate::persistence::Availability::default());
    store.submit_command(change("pi", 0, "pi")).await?;
    checkpoint().await?;
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    assert_eq!(
        (
            start.role.as_str(),
            start.role_epoch,
            start.current_epoch,
            start.session_id.as_deref(),
            start.agent.as_str()
        ),
        ("commander", 2, 2, None, "pi")
    );
    assert_eq!(
        (start.package.role_epoch, start.package.run_id.as_str()),
        (2, "R1")
    );
    assert!(
        !store
            .deliver_session_start(&start.message_id, "R1/session/commander/2")
            .await?,
        "no session yet"
    );
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".to_owned(),
            role: "commander".to_owned(),
            role_epoch: 2,
            agent: "pi".to_owned(),
            agent_version: "1".to_owned(),
            capabilities: json!({}),
            identity: granted_identity(),
        })
        .await?;
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    let session = start.session_id.clone().ok_or("no session")?;
    assert!(
        !store.supersede_session_start(&start.message_id).await?,
        "its epoch is the binding's"
    );
    assert!(
        !store
            .deliver_session_start(&start.message_id, "another")
            .await?
    );
    assert!(
        store
            .deliver_session_start(&start.message_id, &session)
            .await?
    );
    assert!(
        !store
            .deliver_session_start(&start.message_id, &session)
            .await?,
        "once"
    );
    assert!(store.runner_waiting("p1").await?.session_starts.is_empty());
    let settled = |id: &str| -> R<Vec<Vec<Value>>> {
        values(
            &path,
            &format!(
                "SELECT o.state, r.consumer, r.result_json, (SELECT group_concat(kind) FROM events \
                 WHERE kind IN ('handoff.delivered', 'handoff.superseded') \
                 AND json_extract(payload_json, '$.message_id') = o.message_id) \
                 FROM outbox o JOIN receipts r ON r.message_id = o.message_id WHERE o.message_id = '{id}'"
            ),
        )
    };
    let delivered = settled(&start.message_id)?;
    assert_eq!(
        delivered[0][..2],
        [json!("ACKED"), json!("runner")],
        "{delivered:?}"
    );
    assert_eq!(delivered[0][3], json!("handoff.delivered"));
    assert_eq!(
        serde_json::from_str::<Value>(delivered[0][2].as_str().ok_or("result")?)?["session_id"],
        json!(session)
    );
    // Two more changes before any delivery: the epoch-3 notice is passed by epoch 4.
    store.submit_command(change("claude", 1, "claude")).await?;
    checkpoint().await?;
    store.submit_command(change("codex", 2, "codex")).await?;
    checkpoint().await?;
    let starts = store.runner_waiting("p1").await?.session_starts;
    assert_eq!(
        starts
            .iter()
            .map(|s| (s.role_epoch, s.current_epoch))
            .collect::<Vec<_>>(),
        [(3, 4), (4, 4)]
    );
    let stale = &starts[0];
    assert!(
        !store
            .deliver_session_start(&stale.message_id, "any")
            .await?
    );
    // Not even to the session of the epoch that passed it: that session's first input is its own notice's package.
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".to_owned(),
            role: "commander".to_owned(),
            role_epoch: 4,
            agent: "codex".to_owned(),
            agent_version: "1".to_owned(),
            capabilities: json!({}),
            identity: granted_identity(),
        })
        .await?;
    let current = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .into_iter()
        .find(|s| s.role_epoch == 4)
        .and_then(|s| s.session_id)
        .ok_or("no epoch-4 session")?;
    assert!(
        !store
            .deliver_session_start(&stale.message_id, &current)
            .await?,
        "the epoch-3 notice delivered to the epoch-4 session"
    );
    assert!(store.supersede_session_start(&stale.message_id).await?);
    assert!(
        !store.supersede_session_start(&stale.message_id).await?,
        "once"
    );
    let superseded = settled(&stale.message_id)?;
    assert_eq!(superseded[0][0], json!("ACKED"));
    assert_eq!(superseded[0][3], json!("handoff.superseded"));
    assert_eq!(
        serde_json::from_str::<Value>(superseded[0][2].as_str().ok_or("result")?)?["rejected"],
        json!("STALE_ROLE_EPOCH")
    );
    Ok(())
}

#[tokio::test]
async fn a_change_to_an_agent_missing_its_auth_is_refused_blocked_auth_until_it_has_it() -> R {
    // REQ-019 failure mode 3 (ADR-024 decision 7): the registry found the commander's new agent installed but not
    // logged in; the change is refused (team.binding_refused, reason BLOCKED_AUTH, the old binding and epoch kept and
    // working); once the agent has its auth the change applies at epoch 2 with its handover.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change("pi", 0, json!({"commander": {"agent": "pi"}})))
        .await?;
    let logged_out = crate::persistence::Availability {
        auth_missing: [("pi".to_owned(), "run `pi auth login`".to_owned())].into(),
        ..crate::persistence::Availability::default()
    };
    for _ in 0..2 {
        store.team_checkpoint("R1", logged_out.clone()).await?;
        assert_eq!(
            binding(&path, "commander")?[..3],
            [json!("codex"), Value::Null, json!(1)]
        );
    }
    assert_eq!(
        rows::<String>(
            &path,
            "SELECT json_extract(payload_json, '$.reason') || '/' || json_extract(payload_json, '$.detail') \
             FROM events WHERE kind = 'team.binding_refused'"
        )?,
        [["BLOCKED_AUTH/run `pi auth login`".to_owned()]],
        "one refusal, its reason and what to do"
    );
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "commander")?[..3],
        [json!("pi"), Value::Null, json!(2)]
    );
    Ok(())
}

#[tokio::test]
async fn every_roles_change_to_a_new_holder_hands_the_role_over_with_its_package() -> R {
    // REQ-019 b2, b4 (docs/adr/ADR-024.md decision 1, M2T17R-03): not only the commander's: the developer's change
    // from claude to codex applies once A0 ended with, in its transaction, the binding at epoch 2, a handoff.prepared
    // event and one session.start notice to the developer at epoch 2 whose package is the developer's (its role, epoch
    // and output contract, the run's goal and spec), which the runner sees as the developer's session start.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    assert_eq!(
        binding(&path, "developer")?[..3],
        [json!("codex"), Value::Null, json!(2)]
    );
    let prepared = values(
        &path,
        "SELECT seq, json_extract(payload_json, '$.role'), json_extract(payload_json, '$.role_epoch') FROM events \
         WHERE kind = 'handoff.prepared'",
    )?;
    assert_eq!(prepared.len(), 1, "{prepared:?}");
    assert_eq!(prepared[0][1..], [json!("developer"), json!(2)]);
    let notices = values(
        &path,
        "SELECT event_seq, recipient_role, role_epoch, payload_json FROM outbox \
         WHERE json_extract(payload_json, '$.kind') = 'session.start'",
    )?;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0][..3],
        [prepared[0][0].clone(), json!("developer"), json!(2)]
    );
    let payload: Value = serde_json::from_str(notices[0][3].as_str().ok_or("payload")?)?;
    let package: crate::protocol::ContextHandoff = crate::protocol::decode(&payload["package"])?;
    assert_eq!(
        (
            package.role.as_str(),
            package.role_epoch,
            package.output_contract.as_str(),
            package.goal.as_str(),
            package.spec_revision
        ),
        ("developer", 2, "TaskResult", "g", Some(1))
    );
    let starts = store.runner_waiting("p1").await?.session_starts;
    assert_eq!(
        starts
            .iter()
            .map(|s| (s.role.as_str(), s.role_epoch, s.agent.as_str()))
            .collect::<Vec<_>>(),
        [("developer", 2, "codex")]
    );
    Ok(())
}

/// The developer handed over to codex at epoch 2, its session bound and its first input delivered; and the context
/// that dispatches the developer's tasks.
async fn handed_over_developer(store: &Store, path: &PathBuf) -> R<crate::decision::Context> {
    working(store, path).await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    a0_ends(path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".to_owned(),
            role: "developer".to_owned(),
            role_epoch: 2,
            agent: "codex".to_owned(),
            agent_version: "1".to_owned(),
            capabilities: json!({"structured_events": true, "resume": true}),
            identity: granted_identity(),
        })
        .await?;
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    let session = start.session_id.clone().ok_or("no session")?;
    assert!(
        store
            .deliver_session_start(&start.message_id, &session)
            .await?
    );
    Ok(crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    })
}

/// Whether attempt `attempt_id` of task `task_id` is to start from its session's first input.
fn first_input(path: &PathBuf, task_id: &str, attempt_id: &str) -> R<bool> {
    let conn = Connection::open(path)?;
    Ok(super::assignment(&conn, "p1", "R1", task_id, attempt_id, "developer")?.first_input)
}

/// A READY developer task `task_id`, a reader.
fn ready_task(path: &PathBuf, task_id: &str, seq: i64) -> R {
    exec(
        path,
        &format!(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate)
               VALUES ('{task_id}', 'R1', 's1', 'READY', 1, 'developer', 0, {seq}, 1);"
        ),
    )
}

#[tokio::test]
async fn a_session_never_handed_over_is_resumed_only_once_a_turn_of_it_completed() -> R {
    // M2T17R-450 (docs/adr/ADR-024.md decision 4, round 5; ADR-022 decision 9 as revised): the developer's epoch-1
    // session can be resumed and has the agent's id from a turn that failed (A0); its next attempt starts a native
    // session of its own, not that one, which may never have been persisted; once a turn of it completed, the next is
    // resumed.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true, \"resume\": true}', \
           native_id = 'n0' WHERE session_id = 'sd';
         UPDATE attempts SET state = 'FAILED', ended_at = '2026-11-09T00:01:00Z', session_id = 'sd' WHERE attempt_id = 'A0';
         UPDATE tasks SET state = 'CANCELLED', revision = 3 WHERE task_id = 'T0';
         DELETE FROM leases WHERE attempt_id = 'A0';",
    )?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    let resumed = |d: &crate::persistence::Dispatched| -> R<Option<String>> {
        Ok(super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?
        .native_session)
    };
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    assert_eq!(resumed(&first)?, None, "no turn of the session completed");
    // The next turn completes, as the runner settles it: its own id is the one resumed, never the failed A0's.
    turn_ends(&store, &path, &first.attempt_id, true, "n1").await?;
    let second = dispatch_next(&store, &path, &context, "T2", 3).await?;
    assert_eq!(resumed(&second)?.as_deref(), Some("n1"));
    Ok(())
}

/// Attempt `attempt_id` RUNNING, then ended by the runner as a turn that showed native session `native`: its success
/// as `success`.
async fn turn_ends(
    store: &Store,
    path: &PathBuf,
    attempt_id: &str,
    success: bool,
    native: &str,
) -> R {
    exec(
        path,
        &format!(
            "UPDATE attempts SET state = 'RUNNING', pid = 4242 WHERE attempt_id = '{attempt_id}';"
        ),
    )?;
    store
        .runner_finished(
            attempt_id,
            crate::persistence::Ending {
                success,
                detail: if success {
                    "done"
                } else {
                    "PROTOCOL_INCOMPLETE"
                }
                .to_owned(),
                class: crate::retry::FailureClass::Transient { retry_after: None },
                at: std::time::SystemTime::now(),
                draw: 0,
                observed: crate::persistence::Observed {
                    native_session: Some(native.to_owned()),
                    ..crate::persistence::Observed::default()
                },
                unknown_effect: false,
            },
        )
        .await?;
    exec(
        path,
        &format!("DELETE FROM leases WHERE attempt_id = '{attempt_id}';"),
    )
}

/// Attempt `attempt_id` RUNNING, then ended by the runner as a turn that showed native session `native` and started an
/// effect it never reported: UNKNOWN_EFFECT.
async fn turn_ends_unknown(store: &Store, path: &PathBuf, attempt_id: &str, native: &str) -> R {
    exec(
        path,
        &format!(
            "UPDATE attempts SET state = 'RUNNING', pid = 4242 WHERE attempt_id = '{attempt_id}';"
        ),
    )?;
    store
        .runner_finished(
            attempt_id,
            crate::persistence::Ending {
                success: true,
                detail: "done".to_owned(),
                class: crate::retry::FailureClass::Transient { retry_after: None },
                at: std::time::SystemTime::now(),
                draw: 0,
                observed: crate::persistence::Observed {
                    native_session: Some(native.to_owned()),
                    ..crate::persistence::Observed::default()
                },
                unknown_effect: true,
            },
        )
        .await?;
    exec(
        path,
        &format!("DELETE FROM leases WHERE attempt_id = '{attempt_id}';"),
    )
}

#[tokio::test]
async fn only_a_completed_turn_names_the_native_session_to_resume() -> R {
    // M2T17R-500 (docs/adr/ADR-024.md decision 4, round 6): the resume target is written only by a turn that completed.
    // A first turn fails after the agent gave an id it may never have persisted: nothing is written; a turn the
    // reconcile settled writes none either, the next turn starts its own; that one completes: its id is the target; a
    // later turn fails with yet another id: the target stays the completed turn's (-550 too).
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    a0_ends(&path)?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true, \"resume\": true}' WHERE session_id = 'sd';",
    )?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    let resumed = |d: &crate::persistence::Dispatched| -> R<Option<String>> {
        Ok(super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?
        .native_session)
    };
    let native = |path: &PathBuf| -> R<Vec<Vec<Value>>> {
        values(
            path,
            "SELECT native_id FROM sessions WHERE session_id = 'sd'",
        )
    };
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    turn_ends(&store, &path, &first.attempt_id, false, "early-unpersisted").await?;
    assert_eq!(
        native(&path)?,
        [[Value::Null]],
        "a failed turn names nothing"
    );
    // A turn the reconcile found completed (its runner gone before its settle, M2T17R-550's E2): SETTLED, no id seen,
    // none written; the next turn starts its own, not the failed turn's.
    let reconciled = dispatch_next(&store, &path, &context, "T2a", 3).await?;
    exec(
        &path,
        &format!(
            "UPDATE attempts SET state = 'SETTLED', pid = 4242, ended_at = '2026-11-10T00:02:00Z' \
             WHERE attempt_id = '{0}'; DELETE FROM leases WHERE attempt_id = '{0}';",
            reconciled.attempt_id
        ),
    )?;
    let second = dispatch_next(&store, &path, &context, "T2", 4).await?;
    assert_eq!(
        resumed(&second)?,
        None,
        "no completed turn named a native session"
    );
    turn_ends(&store, &path, &second.attempt_id, true, "good-completed").await?;
    let third = dispatch_next(&store, &path, &context, "T3", 5).await?;
    assert_eq!(resumed(&third)?.as_deref(), Some("good-completed"));
    turn_ends(&store, &path, &third.attempt_id, false, "another-early").await?;
    let fourth = dispatch_next(&store, &path, &context, "T4", 6).await?;
    assert_eq!(
        resumed(&fourth)?.as_deref(),
        Some("good-completed"),
        "a failed turn does not replace the completed one's"
    );
    // Nor a cancelled turn's, nor one whose effect is unknown, each with an id of its own (M2T17R-650).
    exec(
        &path,
        &format!(
            "UPDATE attempts SET cancel_requested = 1 WHERE attempt_id = '{}';",
            fourth.attempt_id
        ),
    )?;
    turn_ends(&store, &path, &fourth.attempt_id, true, "cancelled-early").await?;
    let fifth = dispatch_next(&store, &path, &context, "T5", 7).await?;
    assert_eq!(
        resumed(&fifth)?.as_deref(),
        Some("good-completed"),
        "a cancelled turn does not replace it"
    );
    turn_ends_unknown(&store, &path, &fifth.attempt_id, "unknown-early").await?;
    let sixth = dispatch_next(&store, &path, &context, "T6", 8).await?;
    assert_eq!(
        resumed(&sixth)?.as_deref(),
        Some("good-completed"),
        "a turn whose effect is unknown does not replace it"
    );
    Ok(())
}

#[tokio::test]
async fn a_native_id_no_completed_turn_recorded_is_never_resumed() -> R {
    // M2T17R-600, -601 (docs/adr/ADR-024.md decision 4, round 7): the session row holds an id no completed turn
    // recorded (an older version's failed turn, an adapter's early upsert), and a turn of the session was settled by
    // the reconcile, which saw no id: nothing is resumed. A turn the runner settles SETTLED records its id, which is
    // then resumed; the row's own value never is.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    a0_ends(&path)?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true, \"resume\": true}', \
           native_id = 'legacy-early' WHERE session_id = 'sd';",
    )?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    let resumed = |d: &crate::persistence::Dispatched| -> R<Option<String>> {
        Ok(super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?
        .native_session)
    };
    let reconciled = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    exec(
        &path,
        &format!(
            "UPDATE attempts SET state = 'SETTLED', pid = 4242, ended_at = '2026-11-10T00:02:00Z' \
             WHERE attempt_id = '{0}'; DELETE FROM leases WHERE attempt_id = '{0}';",
            reconciled.attempt_id
        ),
    )?;
    let next = dispatch_next(&store, &path, &context, "T2", 3).await?;
    assert_eq!(resumed(&next)?, None, "an id no completed turn recorded");
    turn_ends(&store, &path, &next.attempt_id, true, "good-completed").await?;
    exec(
        &path,
        "UPDATE sessions SET native_id = 'overwritten-early' WHERE session_id = 'sd';",
    )?;
    let last = dispatch_next(&store, &path, &context, "T3", 4).await?;
    assert_eq!(resumed(&last)?.as_deref(), Some("good-completed"));
    Ok(())
}

#[tokio::test]
async fn a_session_resumes_only_its_own_latest_completed_turn() -> R {
    // M2T17R-750, -751 (docs/adr/ADR-024.md decision 4): the record a turn resumes is its own session's, the latest of
    // that session's completed turns. The developer's and the reviewer's sessions complete turns in turn: each resumes
    // its own, never the run's latest; a later completed turn replaces its session's earlier one; after a handover to a
    // new holder on the same agent, the new session resumes nothing of the old holder's.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    a0_ends(&path)?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true, \"resume\": true}' WHERE session_id = 'sd';
         INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sr', 'codex', 'reviewer', '1', '{\"structured_events\": true, \"resume\": true}');
         UPDATE role_bindings SET session_id = 'sr' WHERE run_id = 'R1' AND role = 'reviewer';",
    )?;
    let context = crate::decision::Context {
        required_capabilities: ["developer", "reviewer"]
            .into_iter()
            .map(|role| (role.to_owned(), ["structured_events".to_owned()].into()))
            .collect(),
        ..crate::decision::Context::default()
    };
    let resumed = |d: &crate::persistence::Dispatched, role: &str| -> R<Option<String>> {
        Ok(super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            role,
        )?
        .native_session)
    };
    let review_next = |task_id: &str, seq: i64| -> R {
        exec(
            &path,
            &format!(
                "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate)
                   VALUES ('{task_id}', 'R1', 's1', 'READY', 1, 'reviewer', 0, {seq}, 1);"
            ),
        )
    };
    let d1 = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    turn_ends(&store, &path, &d1.attempt_id, true, "d-1").await?;
    review_next("TR1", 3)?;
    let r1 = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("TR1 not dispatched")?;
    assert_eq!(
        resumed(&r1, "reviewer")?,
        None,
        "the developer's completed turn is not the reviewer's"
    );
    turn_ends(&store, &path, &r1.attempt_id, true, "r-1").await?;
    let d2 = dispatch_next(&store, &path, &context, "T2", 4).await?;
    assert_eq!(
        resumed(&d2, "developer")?.as_deref(),
        Some("d-1"),
        "its own session's, not the run's latest"
    );
    turn_ends(&store, &path, &d2.attempt_id, true, "d-2").await?;
    review_next("TR2", 5)?;
    let r2 = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("TR2 not dispatched")?;
    assert_eq!(resumed(&r2, "reviewer")?.as_deref(), Some("r-1"));
    turn_ends(&store, &path, &r2.attempt_id, true, "r-2").await?;
    let d3 = dispatch_next(&store, &path, &context, "T3", 6).await?;
    assert_eq!(
        resumed(&d3, "developer")?.as_deref(),
        Some("d-2"),
        "the latest of its completed turns"
    );
    turn_ends(&store, &path, &d3.attempt_id, true, "d-3").await?;
    // A new holder on the same agent (a changed prompt): a new session, which resumes nothing of the old one's.
    store
        .submit_command(team_change(
            "same-agent",
            0,
            json!({"developer": {"prompt": "builtin:cto"}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".to_owned(),
            role: "developer".to_owned(),
            role_epoch: 2,
            agent: "claude".to_owned(),
            agent_version: "1".to_owned(),
            capabilities: json!({"structured_events": true, "resume": true}),
            identity: granted_identity(),
        })
        .await?;
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    let session = start.session_id.clone().ok_or("no session")?;
    assert_ne!(session, "sd");
    assert!(
        store
            .deliver_session_start(&start.message_id, &session)
            .await?
    );
    let d4 = dispatch_next(&store, &path, &context, "T4", 7).await?;
    assert_eq!(
        resumed(&d4, "developer")?,
        None,
        "the old holder's session is not the new holder's"
    );
    turn_ends(&store, &path, &d4.attempt_id, true, "n-1").await?;
    let d5 = dispatch_next(&store, &path, &context, "T5", 8).await?;
    assert_eq!(resumed(&d5, "developer")?.as_deref(), Some("n-1"));
    // Records written past the store after the new session's latest completed turn, whose session and attempt disagree
    // (M2T17R-700's read check): one names the new session with the old session's completed attempt, the other the old
    // session with the new one's. Neither is the new session's own completed turn, so neither is resumed.
    turn_ends(&store, &path, &d5.attempt_id, true, "n-2").await?;
    exec(
        &path,
        &format!(
            "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
               ('p1', 'forged-session', 'R1', 'session.native',
                json_object('session_id', '{session}', 'native_id', 'forged-session', 'attempt_id', '{old}'),
                '2026-11-10T00:00:00Z'),
               ('p1', 'forged-attempt', 'R1', 'session.native',
                json_object('session_id', 'sd', 'native_id', 'forged-attempt', 'attempt_id', '{new}'),
                '2026-11-10T00:00:00Z');",
            old = d3.attempt_id,
            new = d4.attempt_id
        ),
    )?;
    let d6 = dispatch_next(&store, &path, &context, "T6", 9).await?;
    assert_eq!(resumed(&d6, "developer")?.as_deref(), Some("n-2"));
    Ok(())
}

/// Second `second` of the minute the turns of the test below run in.
fn at(second: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_799_000_000 + second)
}

/// Attempt `attempt_id` RUNNING since second `started`, then ended five seconds later by the runner as a turn that
/// showed native session `native` and this usage.
async fn turn_ends_with_usage(
    store: &Store,
    path: &PathBuf,
    (attempt_id, started): (&str, u64),
    success: bool,
    native: &str,
    usage: Value,
) -> R {
    let failure = (!success).then_some(crate::retry::FailureClass::Transient { retry_after: None });
    let times = [at(started), at(started + 5)];
    turn_ran(store, path, attempt_id, times, failure, native, usage).await
}

/// Attempt `attempt_id` RUNNING from the first of `times`, ended at the second by the runner as a turn that showed native
/// session `native` and this usage: completed, or failed as `failure`.
async fn turn_ran(
    store: &Store,
    path: &PathBuf,
    attempt_id: &str,
    [started, ended]: [std::time::SystemTime; 2],
    failure: Option<crate::retry::FailureClass>,
    native: &str,
    usage: Value,
) -> R {
    exec(
        path,
        &format!(
            "UPDATE attempts SET state = 'RUNNING', pid = 4242, started_at = '{}' WHERE attempt_id = '{attempt_id}';",
            crate::time::rfc3339_utc(started)
        ),
    )?;
    let success = failure.is_none();
    store
        .runner_finished(
            attempt_id,
            crate::persistence::Ending {
                success,
                detail: if success { "done" } else { "is_error" }.to_owned(),
                class: failure
                    .unwrap_or(crate::retry::FailureClass::Transient { retry_after: None }),
                at: ended,
                draw: 0,
                observed: crate::persistence::Observed {
                    native_session: Some(native.to_owned()),
                    usage: Some(usage),
                    ..crate::persistence::Observed::default()
                },
                unknown_effect: false,
            },
        )
        .await?;
    exec(
        path,
        &format!("DELETE FROM leases WHERE attempt_id = '{attempt_id}';"),
    )
}

/// The scale of claude's totals in the usages below (DC-TOKACCT T18, crates/hoh-agents/src/claude.rs).
const SCALE: &str = "claude_model_usage";

/// BNTK-R-200 (DC-TOKACCT T9, T13) through the scheduler's rounds and the runner's settle. The developer's first turn
/// ran the native session n1 to 5,000,000 tokens and failed; the next starts its own, n2, uses 1,000,000 and completes;
/// the third is assigned n2 to resume, and claude prints n2's total, 1,000,000 + 8,000,000 = 9,000,000. The third
/// turn's own work is 9,000,000 - 1,000,000 = 8,000,000.
#[tokio::test]
async fn a_turn_that_resumes_the_second_native_session_counts_only_its_own_tokens() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    a0_ends(&path)?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true, \"resume\": true}' WHERE session_id = 'sd';",
    )?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    let resumed = |d: &crate::persistence::Dispatched| -> R<Option<String>> {
        Ok(super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?
        .native_session)
    };
    let usage = |id: &str, total: u64, clean: bool| {
        json!({
            "total": {"totalTokens": total},
            "native": {"id": id, "scale": SCALE, "total_tokens": total, "clean_exit": clean, "baseline": "none"},
        })
    };
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    assert_eq!(resumed(&first)?, None);
    let turn = (first.attempt_id.as_str(), 0);
    let spent = usage("n1", 5_000_000, false);
    turn_ends_with_usage(&store, &path, turn, false, "n1", spent).await?;
    let second = dispatch_next(&store, &path, &context, "T2", 3).await?;
    assert_eq!(resumed(&second)?, None, "a failed turn is not resumed");
    let turn = (second.attempt_id.as_str(), 10);
    let spent = usage("n2", 1_000_000, true);
    turn_ends_with_usage(&store, &path, turn, true, "n2", spent).await?;
    let third = dispatch_next(&store, &path, &context, "T3", 4).await?;
    assert_eq!(resumed(&third)?.as_deref(), Some("n2"));
    let spent = json!({
        "native": {"id": "n2", "scale": SCALE, "total_tokens": 9_000_000, "clean_exit": true,
                   "baseline": "predecessor"},
    });
    let turn = (third.attempt_id.as_str(), 20);
    turn_ends_with_usage(&store, &path, turn, true, "n2", spent).await?;
    let mut conn = Connection::open(&path)?;
    let tx = conn.transaction()?;
    let counted = crate::persistence::consult::consumed(&tx, "T3", "tokens", 0.0, at(30))?;
    assert_eq!(
        counted,
        Some(8_000_000.0),
        "9,000,000 - 1,000,000; subtracting the failed turn's 5,000,000 too gives 3,000,000"
    );
    Ok(())
}

/// TOKACCT-FIX2-Q1 (DC-TOKACCT T14; the owner's decision of 2026-11-16: an exhausted quota waits for its reset) through
/// the consult request, the scheduler's rounds and the runner's settle. A turn of the researcher left its native
/// session n1 at 1,000,000 tokens. The developer's consult resumes n1 and the provider refuses it before it used
/// anything (a measured 0, the recorded fault-429 and fault-usage-limit shape); after the wait it resumes n1 again, n1's
/// total reaches 4,000,000 and the provider refuses the next request. The consult has used 0 + (4,000,000 - 1,000,000)
/// = 3,000,000: below a limit of 10,000,000 it waits again and goes on, above one of 2,500,000 it stops for its tokens.
/// Neither is a stop for an unknown consumption.
#[tokio::test]
async fn a_consult_refused_by_the_provider_goes_on_after_the_wait() -> R {
    use std::time::Duration;
    let mut ends = Vec::new();
    for limit in [10_000_000, 2_500_000] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        working(&store, &path).await?;
        exec(
            &path,
            "UPDATE tasks SET state = 'CANCELLED' WHERE task_id = 'T1';
             INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
               ('sr', 'claude', 'researcher', '1', '{\"structured_events\": true, \"resume\": true}');
             UPDATE role_bindings SET session_id = 'sr', agent = 'claude' WHERE run_id = 'R1' AND role = 'researcher';
             UPDATE attempts SET session_id = 'sd' WHERE attempt_id = 'A0';
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate)
               VALUES ('T2', 'R1', 's1', 'READY', 1, 'researcher', 0, 3, 1);",
        )?;
        let base = std::time::SystemTime::now();
        let after = |seconds: u64| base + Duration::from_secs(seconds);
        let round = async |seconds: u64| -> R<Option<crate::persistence::Dispatched>> {
            let context = crate::decision::Context {
                required_capabilities: [("researcher".to_owned(), Default::default())].into(),
                now: Some(after(seconds)),
                ..crate::decision::Context::default()
            };
            Ok(store.schedule_round("R1", context).await?.dispatched)
        };
        let resumed = |d: &crate::persistence::Dispatched| -> R<Option<String>> {
            Ok(super::assignment(
                &Connection::open(&path)?,
                "p1",
                "R1",
                &d.task_id,
                &d.attempt_id,
                "researcher",
            )?
            .native_session)
        };
        let ran = async |d: &crate::persistence::Dispatched, from: u64, retry_after, usage| -> R {
            let failure = Option::map(retry_after, |seconds| {
                crate::retry::FailureClass::Transient {
                    retry_after: Some(Duration::from_secs(seconds)),
                }
            });
            let times = [after(from), after(from + 5)];
            turn_ran(&store, &path, &d.attempt_id, times, failure, "n1", usage).await
        };
        let first = round(0).await?.ok_or("T2 not dispatched")?;
        let own = json!({
            "total": {"totalTokens": 1_000_000},
            "native": {"id": "n1", "scale": SCALE, "total_tokens": 1_000_000, "clean_exit": true,
                       "baseline": "none"},
        });
        ran(&first, 1, None, own).await?;
        let request: crate::protocol::Message = serde_json::from_value(json!({
            "schema_version": "1.0", "message_id": "ask", "run_id": "R1", "task_id": "T0", "attempt_id": "A0",
            "sender_role": "developer", "recipient_role": "researcher", "role_epoch": 1, "correlation_id": "ask",
            "causation_id": null, "idempotency_key": "ask", "expected_revision": 2,
            "spec_sha256": format!("{:064}", 1), "candidate_id": null, "kind": "query",
            "payload": {"intent": "consult", "question": "which parser?", "deadline": "2099-01-01T00:00:00Z",
                        "budget": {"tokens": limit}},
        }))?;
        let asked = store.consult_request(request).await?.ok_or("no reply")?;
        let consult = asked["task_id"].as_str().ok_or(asked.to_string())?;
        let turn = round(10).await?.ok_or("the consult was not dispatched")?;
        assert_eq!(turn.task_id, consult);
        assert_eq!(resumed(&turn)?.as_deref(), Some("n1"));
        let refused = json!({
            "total": {"totalTokens": 0}, "reported_cost_usd": 0.0,
            "native": {"id": "n1", "scale": SCALE, "total_tokens": null, "total_cost_usd": null,
                       "clean_exit": false},
        });
        ran(&turn, 11, Some(60), refused).await?;
        assert!(round(20).await?.is_none(), "it waits for the reset, at 76");
        let turn = round(80).await?.ok_or("no turn after the wait")?;
        assert_eq!(turn.task_id, consult);
        assert_eq!(resumed(&turn)?.as_deref(), Some("n1"));
        let used = json!({
            "native": {"id": "n1", "scale": SCALE, "total_tokens": 4_000_000, "clean_exit": false,
                       "baseline": "predecessor"},
        });
        ran(&turn, 81, Some(60), used).await?;
        let stops = values(
            &path,
            "SELECT json_extract(payload_json, '$.reason'), json_extract(payload_json, '$.detail') FROM events \
             WHERE kind = 'task.consult_finished'",
        )?;
        let mut conn = Connection::open(&path)?;
        let tx = conn.transaction()?;
        let counted =
            crate::persistence::consult::consumed(&tx, consult, "tokens", 0.0, after(90))?;
        drop(tx);
        let next = round(150).await?.map(|d| d.task_id == consult);
        ends.push((limit, counted, stops, next));
    }
    let exhausted = vec![json!("budget_exhausted"), json!("consult_tokens")];
    assert_eq!(
        ends,
        [
            (10_000_000, Some(3_000_000.0), vec![], Some(true)),
            (2_500_000, Some(3_000_000.0), vec![exhausted], None)
        ],
        "the limit; what the consult counts, 4,000,000 - 1,000,000; its stop; whether it is dispatched again"
    );
    Ok(())
}

#[tokio::test]
async fn a_session_native_record_comes_only_from_a_completed_turns_settle() -> R {
    // M2T17R-700 (docs/adr/ADR-024.md decision 4, round 8): the record that names a session to resume is reserved. A
    // generic commit, an attempt's own event and a failed turn's observed events cannot write it (consume's effect
    // events go through the same writer); one written past the store, naming an attempt that did not complete, is not
    // resumed; the completed turn's own record is.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    a0_ends(&path)?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true, \"resume\": true}' WHERE session_id = 'sd';",
    )?;
    let forged = |attempt: &str| crate::persistence::NewEvent {
        intent: crate::persistence::Intent::Progress,
        project_id: "p1".to_owned(),
        event_id: format!("forged/{attempt}"),
        run_id: Some("R1".to_owned()),
        kind: crate::kinds::ProducedEventKind::SessionNative,
        payload: json!({"session_id": "sd", "native_id": "forged", "attempt_id": attempt}),
    };
    let refused = |got: Result<(), crate::persistence::PersistError>, what: &str| -> R {
        match got {
            Err(crate::persistence::PersistError::IntegrityViolation(_)) => Ok(()),
            other => Err(format!("{what}: not refused: {other:?}").into()),
        }
    };
    refused(
        store
            .commit(crate::persistence::Commit {
                events: vec![forged("NONEXISTENT")],
                ..crate::persistence::Commit::default()
            })
            .await
            .map(drop),
        "a generic commit",
    )?;
    refused(
        store
            .attempt_event(
                "A0",
                "native",
                crate::kinds::ProducedEventKind::SessionNative,
                json!({"session_id": "sd", "native_id": "forged", "attempt_id": "A0"}),
            )
            .await,
        "an attempt's own event",
    )?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    exec(
        &path,
        &format!(
            "UPDATE attempts SET state = 'RUNNING', pid = 4242 WHERE attempt_id = '{}';",
            first.attempt_id
        ),
    )?;
    refused(
        store
            .runner_finished(
                &first.attempt_id,
                crate::persistence::Ending {
                    success: false,
                    detail: "PROTOCOL_INCOMPLETE".to_owned(),
                    class: crate::retry::FailureClass::Transient { retry_after: None },
                    at: std::time::SystemTime::now(),
                    draw: 0,
                    observed: crate::persistence::Observed {
                        events: vec![(
                            "native".to_owned(),
                            crate::kinds::ProducedEventKind::SessionNative,
                            json!({"session_id": "sd", "native_id": "forged", "attempt_id": first.attempt_id}),
                        )],
                        ..crate::persistence::Observed::default()
                    },
                    unknown_effect: false,
                },
            )
            .await
            .map(drop),
        "a failed turn's observed events",
    )?;
    // Written past the store (an older version, a hand edit), naming the failed attempt A0: not resumed.
    exec(
        &path,
        "UPDATE attempts SET session_id = 'sd' WHERE attempt_id = 'A0';
         UPDATE attempts SET state = 'FAILED' WHERE attempt_id = 'A0';
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'forged-past-the-store', 'R1', 'session.native',
            '{\"session_id\": \"sd\", \"native_id\": \"forged\", \"attempt_id\": \"A0\"}', '2026-11-10T00:00:00Z');",
    )?;
    let resumed = |d: &crate::persistence::Dispatched| -> R<Option<String>> {
        Ok(super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?
        .native_session)
    };
    assert_eq!(
        resumed(&first)?,
        None,
        "a record naming an attempt that did not complete"
    );
    turn_ends(&store, &path, &first.attempt_id, true, "completed").await?;
    let second = dispatch_next(&store, &path, &context, "T2", 3).await?;
    assert_eq!(resumed(&second)?.as_deref(), Some("completed"));
    Ok(())
}

/// A READY developer task `task_id` and the round that dispatches it.
async fn dispatch_next(
    store: &Store,
    path: &PathBuf,
    context: &crate::decision::Context,
    task_id: &str,
    seq: i64,
) -> R<crate::persistence::Dispatched> {
    ready_task(path, task_id, seq)?;
    Ok(store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or_else(|| format!("{task_id} not dispatched"))?)
}

#[tokio::test]
async fn a_first_input_stays_owed_until_a_turn_of_its_session_completed() -> R {
    // M2T17R-200, -300, -452 (docs/adr/ADR-024.md decision 4, design corrections of rounds 3 and 4): the session's first
    // attempt started its process and its effect is unknown (it may never have reached the agent); the second was
    // cancelled (a pause); the third failed after the agent gave its session id, before any input reached it; each
    // next attempt still starts from the first input, and a cancelled one holds nothing. Once a turn of the session
    // completed (SETTLED), later attempts do not.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let context = handed_over_developer(&store, &path).await?;
    let end = |path: &PathBuf, attempt: &str, state: &str, pid: i64| {
        exec(
            path,
            &format!(
                "UPDATE attempts SET state = '{state}', pid = {pid}, ended_at = '2026-11-10T00:02:00Z' \
                 WHERE attempt_id = '{attempt}'; DELETE FROM leases WHERE attempt_id = '{attempt}';"
            ),
        )
    };
    let assigned = |path: &PathBuf, d: &crate::persistence::Dispatched| -> R<super::Assignment> {
        Ok(super::assignment(
            &Connection::open(path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?)
    };
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    assert!(assigned(&path, &first)?.first_input);
    end(&path, &first.attempt_id, "UNKNOWN_EFFECT", 4242)?;
    let second = dispatch_next(&store, &path, &context, "T2", 3).await?;
    assert!(
        assigned(&path, &second)?.first_input,
        "owed still: the turn may not have reached the agent"
    );
    end(&path, &second.attempt_id, "CANCELLED", 4243)?;
    let third = dispatch_next(&store, &path, &context, "T3", 4).await?;
    assert!(
        assigned(&path, &third)?.first_input,
        "owed still after a cancelled attempt, which holds nothing"
    );
    end(&path, &third.attempt_id, "FAILED", 4244)?;
    exec(
        &path,
        &format!(
            "UPDATE sessions SET native_id = 'thread-1' WHERE session_id = (SELECT session_id FROM attempts \
             WHERE attempt_id = '{}');",
            third.attempt_id
        ),
    )?;
    let fourth = dispatch_next(&store, &path, &context, "T4", 5).await?;
    let assignment = assigned(&path, &fourth)?;
    assert!(
        assignment.first_input,
        "owed still: a native session id is no proof a turn reached the agent"
    );
    assert_eq!(
        assignment.native_session, None,
        "a session no turn completed is not resumed (M2T17R-450)"
    );
    // The fourth's turn completes, as the runner settles it: the first input given, its own id the one resumed (never
    // the failed third's, M2T17R-600).
    turn_ends(&store, &path, &fourth.attempt_id, true, "thread-4").await?;
    let fifth = dispatch_next(&store, &path, &context, "T5", 6).await?;
    let assignment = assigned(&path, &fifth)?;
    assert!(
        !assignment.first_input,
        "given: a turn of the session completed"
    );
    assert_eq!(
        assignment.native_session.as_deref(),
        Some("thread-4"),
        "resumed now"
    );
    // Whether or not the session can be resumed (M2T17R-251): here it no longer can.
    end(&path, &fifth.attempt_id, "SETTLED", 4246)?;
    exec(
        &path,
        "UPDATE sessions SET capabilities_json = '{\"structured_events\": true}' WHERE session_id = (SELECT session_id \
         FROM attempts WHERE attempt_id = 'T5/attempt-1');",
    )?;
    let sixth = dispatch_next(&store, &path, &context, "T6", 7).await?;
    let assignment = assigned(&path, &sixth)?;
    assert!(!assignment.first_input);
    assert_eq!(assignment.native_session, None, "it is not resumed");
    Ok(())
}

#[tokio::test]
async fn while_a_first_input_is_owed_one_attempt_of_its_session_runs_at_a_time() -> R {
    // M2T17R-201, -351 (decision 4): two READY readers of the developer after its handover; the first round dispatches
    // one, to start from the first input; while it is in flight (PREPARED, STARTING or RUNNING) no second attempt of the
    // session is dispatched, so the first input is never given to two turns at once; once its turn completed, the
    // other task is dispatched without it, and so is a third beside it: the hold does not outlive the debt.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let context = handed_over_developer(&store, &path).await?;
    ready_task(&path, "T2", 3)?;
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("nothing dispatched")?;
    assert!(first_input(&path, &first.task_id, &first.attempt_id)?);
    // Held whether the first is PREPARED, STARTING or RUNNING (M2T17R-351).
    for state in ["PREPARED", "STARTING", "RUNNING"] {
        exec(
            &path,
            &format!(
                "UPDATE attempts SET state = '{state}' WHERE attempt_id = '{}';",
                first.attempt_id
            ),
        )?;
        let round = store.schedule_round("R1", context.clone()).await?;
        assert!(
            round.dispatched.is_none(),
            "a second attempt while the first input is owed, the first {state}: {round:?}"
        );
    }
    exec(
        &path,
        &format!(
            "UPDATE attempts SET state = 'SETTLED', pid = 4242, ended_at = '2026-11-10T00:02:00Z' \
             WHERE attempt_id = '{0}'; DELETE FROM leases WHERE attempt_id = '{0}';",
            first.attempt_id
        ),
    )?;
    let second = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("the other task not dispatched")?;
    assert!(!first_input(&path, &second.task_id, &second.attempt_id)?);
    // Given: the hold is lifted for good, a third reader runs beside the second (M2T17R-351).
    ready_task(&path, "T3", 4)?;
    let third = store
        .schedule_round("R1", context)
        .await?
        .dispatched
        .ok_or("held although the first input was given")?;
    assert!(!first_input(&path, &third.task_id, &third.attempt_id)?);
    Ok(())
}

#[tokio::test]
async fn a_new_holder_is_dispatched_nothing_before_it_has_its_first_input() -> R {
    // REQ-019 b4 (docs/adr/ADR-024.md decision 4, M2T17R-03): the developer's new holder (codex at epoch 2) has its
    // session, but its session.start notice is not delivered yet: the round dispatches nothing to it, so no task reaches
    // it before its package; once the executor took the package, the developer's READY task is dispatched.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..crate::decision::Context::default()
    };
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".to_owned(),
            role: "developer".to_owned(),
            role_epoch: 2,
            agent: "codex".to_owned(),
            agent_version: "1".to_owned(),
            capabilities: json!({"structured_events": true}),
            identity: granted_identity(),
        })
        .await?;
    store.pace_run("R1", context.clone()).await?;
    let round = store.schedule_round("R1", context.clone()).await?;
    assert!(
        round.dispatched.is_none(),
        "dispatched before its first input: {round:?}"
    );
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    let session = start.session_id.clone().ok_or("no session")?;
    assert!(
        store
            .deliver_session_start(&start.message_id, &session)
            .await?
    );
    let round = store.schedule_round("R1", context).await?;
    assert!(round.dispatched.is_some(), "{round:?}");
    Ok(())
}

#[tokio::test]
async fn a_first_input_the_executor_did_not_take_is_recorded_once_and_shown_pending() -> R {
    // M2T17R-150 (docs/adr/ADR-024.md decision 4): while the new developer's first input is not delivered, the team page
    // shows the role waiting for it; the executor's failure to take it is recorded once, as handoff.undelivered with
    // what it said, however many ticks it fails; once delivered, nothing is pending and nothing more is recorded.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let shown = |path: &PathBuf| -> R<bool> {
        let view = super::view(
            &Connection::open(path)?,
            "R1",
            "p1",
            &crate::resource_bundle::Bundle::current().version(),
        )?;
        Ok(view
            .members
            .iter()
            .find(|m| m.role == "developer")
            .ok_or("no developer")?
            .first_input_pending)
    };
    assert!(shown(&path)?, "waiting for its first input");
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("no session start")?;
    assert!(
        store
            .session_start_undelivered(&start.message_id, "no hard links here")
            .await?
    );
    assert!(
        !store
            .session_start_undelivered(&start.message_id, "still none")
            .await?,
        "once"
    );
    assert_eq!(
        rows::<String>(
            &path,
            "SELECT json_extract(payload_json, '$.role') || '/' || json_extract(payload_json, '$.detail') FROM events \
             WHERE kind = 'handoff.undelivered'"
        )?,
        [["developer/no hard links here".to_owned()]]
    );
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".to_owned(),
            role: "developer".to_owned(),
            role_epoch: 2,
            agent: "codex".to_owned(),
            agent_version: "1".to_owned(),
            capabilities: json!({}),
            identity: granted_identity(),
        })
        .await?;
    let session = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .and_then(|s| s.session_id)
        .ok_or("no session")?;
    assert!(
        store
            .deliver_session_start(&start.message_id, &session)
            .await?
    );
    assert!(!shown(&path)?, "delivered");
    assert!(
        !store
            .session_start_undelivered(&start.message_id, "late")
            .await?,
        "settled: nothing to record"
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_change_is_recorded_again_when_its_reason_changes_and_only_then() -> R {
    // M2T17R-51 (REQ-019 failure mode 3): the commander's new agent is first not installed (AGENT_UNAVAILABLE), then
    // installed and not logged in (BLOCKED_AUTH): each new reason, or a new detail, is a refusal of its own, so the
    // record says what to do now; the same refusal at a later checkpoint writes nothing.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change("pi", 0, json!({"commander": {"agent": "pi"}})))
        .await?;
    let missing = crate::persistence::Availability {
        unavailable: [("pi".to_owned(), "not found on PATH".to_owned())].into(),
        ..crate::persistence::Availability::default()
    };
    let logged_out = |hint: &str| crate::persistence::Availability {
        auth_missing: [("pi".to_owned(), hint.to_owned())].into(),
        ..crate::persistence::Availability::default()
    };
    for availability in [
        missing.clone(),
        missing,
        logged_out("run `pi auth login`"),
        logged_out("run `pi auth login`"),
        logged_out("run `pi auth login --provider p`"),
    ] {
        store.team_checkpoint("R1", availability).await?;
        assert_eq!(
            binding(&path, "commander")?[..3],
            [json!("codex"), Value::Null, json!(1)]
        );
    }
    assert_eq!(
        rows::<String>(
            &path,
            "SELECT json_extract(payload_json, '$.reason') || '/' || json_extract(payload_json, '$.detail') \
             FROM events WHERE kind = 'team.binding_refused' ORDER BY seq"
        )?,
        [
            ["AGENT_UNAVAILABLE/not found on PATH".to_owned()],
            ["BLOCKED_AUTH/run `pi auth login`".to_owned()],
            ["BLOCKED_AUTH/run `pi auth login --provider p`".to_owned()],
        ],
        "one refusal per reason or detail seen, in order"
    );
    // The team page says why as the last refusal does, not AGENT_UNAVAILABLE whatever the reason.
    let view = super::view(
        &Connection::open(&path)?,
        "R1",
        "p1",
        &crate::resource_bundle::Bundle::current().version(),
    )?;
    let commander = view
        .members
        .into_iter()
        .find(|m| m.role == "commander")
        .ok_or("no commander")?;
    assert_eq!(
        commander.pending.ok_or("not pending")?["refused"],
        json!("BLOCKED_AUTH")
    );
    Ok(())
}

#[tokio::test]
async fn a_control_notice_to_the_commander_carries_its_epoch_after_a_handover() -> R {
    // ADR-024 decision 6: a run control's notice to the commander (PauseRun's run.control) is addressed to the
    // commander's binding as it is in the command's own transaction, epoch 2 after the handover, whatever epoch the
    // caller wrote (the host wrote 1).
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change("pi", 0, json!({"commander": {"agent": "pi"}})))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let revision: i64 = rows::<i64>(&path, "SELECT revision FROM runs WHERE run_id = 'R1'")?[0][0];
    store
        .submit_command(SubmitCommand {
            command_id: "c-pause".to_owned(),
            idempotency_key: "k-pause".to_owned(),
            kind: "PauseRun".to_owned(),
            run_id: "R1".to_owned(),
            expected_revision: revision,
            payload: json!({}),
            payload_sha256: format!("{:064}", 9),
            target: RunTarget::To(crate::protocol::RunState::PauseRequested),
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p1".to_owned(),
                event_id: "e-pause".to_owned(),
                run_id: Some("R1".to_owned()),
                kind: crate::kinds::ProducedEventKind::RunPauseRequested,
                payload: json!({"to": "PAUSE_REQUESTED"}),
            },
            outbox: Some(crate::persistence::NewOutbox {
                message_id: "m-pause".to_owned(),
                event: 0,
                run_id: Some("R1".to_owned()),
                recipient_role: "commander".to_owned(),
                role_epoch: 1,
                payload: json!({"notice": "runtime", "kind": "run.control", "control": "pause"}),
            }),
        })
        .await?;
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT role_epoch FROM outbox WHERE message_id = 'm-pause'"
        )?,
        [[2]]
    );
    Ok(())
}

#[tokio::test]
async fn a_started_run_freezes_its_supervision_policy_in_its_snapshot() -> R {
    // docs/adr/ADR-025.md decision 9: StartRun writes the policy it is given into the run's snapshot.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let mut command = start("R-policy", Config::default().budget);
    if let RunTarget::Start { policy, .. } = &mut command.target {
        *policy = "intensive".to_owned();
    }
    store.submit_command(command).await?;
    let snapshot: String = Connection::open(&path)?.query_row(
        "SELECT json_extract(config_snapshot_json, '$.supervision.policy') FROM runs WHERE run_id = 'R-policy'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(snapshot, "intensive");
    Ok(())
}

#[tokio::test]
async fn an_assignment_says_whether_its_task_writes() -> R {
    // docs/adr/ADR-028.md decision 4: the runner routes a successful writer attempt to its completion commit, so the
    // assignment it is dispatched with carries the task's writer flag.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let context = handed_over_developer(&store, &path).await?;
    // Only the tasks under test are eligible.
    exec(
        &path,
        "UPDATE tasks SET state = 'CANCELLED' WHERE state IN ('READY', 'PENDING');",
    )?;
    for (task, seq, writer) in [("W1", 20, 1), ("W2", 21, 0)] {
        ready_task(&path, task, seq)?;
        exec(
            &path,
            &format!("UPDATE tasks SET writer = {writer} WHERE task_id = '{task}';"),
        )?;
        let d = store
            .schedule_round("R1", context.clone())
            .await?
            .dispatched
            .ok_or_else(|| format!("{task} not dispatched"))?;
        let assignment = super::assignment(
            &Connection::open(&path)?,
            "p1",
            "R1",
            &d.task_id,
            &d.attempt_id,
            "developer",
        )?;
        assert_eq!((d.task_id.as_str(), assignment.writer), (task, writer == 1));
        exec(
            &path,
            &format!(
                "UPDATE attempts SET state = 'SETTLED', ended_at = '2026-11-10T00:02:00Z' WHERE attempt_id = '{}';
                 DELETE FROM leases WHERE attempt_id = '{}';",
                d.attempt_id, d.attempt_id
            ),
        )?;
    }
    Ok(())
}

/// The handoffs rows, `handoff_id:from_role:to_role:role_epoch:state`.
fn handoff_rows(path: &PathBuf) -> R<Vec<String>> {
    let conn = Connection::open(path)?;
    let mut statement = conn.prepare(
        "SELECT handoff_id || ':' || from_role || ':' || to_role || ':' || role_epoch || ':' || state FROM handoffs \
         ORDER BY handoff_id",
    )?;
    let rows = statement
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(rows)
}

#[tokio::test]
async fn a_handover_package_is_a_handoffs_row_prepared_delivered_then_accepted_once_its_first_turn_completed()
-> R {
    // docs/adr/ADR-028.md decision 9 (ADR-024, ADR-026 decision 6): the handover's transaction writes the row PREPARED,
    // its package registered as an artifact of the package's own bytes; the executor taking the first input makes it
    // DELIVERED; the session's first completed turn (the first input paid) ACCEPTED.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    let context = handed_over_developer(&store, &path).await?;
    let message = crate::ids::child_id("R1", "session-start/developer/2");
    assert_eq!(
        handoff_rows(&path)?,
        [format!("{message}:developer:developer:2:DELIVERED")]
    );
    // The package object's row: the bytes the notice carries, as [`super::super::handover::package_bytes`] gives them.
    let conn = Connection::open(&path)?;
    let (payload, sha, artifact_path): (String, String, String) = conn.query_row(
        "SELECT o.payload_json, a.sha256, a.path FROM handoffs h JOIN artifacts a ON a.artifact_id = h.package_artifact_id \
         JOIN outbox o ON o.message_id = h.handoff_id WHERE h.handoff_id = ?1",
        rusqlite::params![message],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let notice: serde_json::Value = serde_json::from_str(&payload)?;
    let package: crate::protocol::ContextHandoff = crate::protocol::decode(&notice["package"])?;
    let bytes = super::super::handover::package_bytes(&package)?;
    let digest: String = <sha2::Sha256 as sha2::Digest>::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(sha, digest);
    assert_eq!(artifact_path, crate::objects::relative_path(&digest));
    let first = store
        .schedule_round("R1", context.clone())
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?;
    turn_ends(&store, &path, &first.attempt_id, true, "thread-1").await?;
    assert_eq!(
        handoff_rows(&path)?,
        [format!("{message}:developer:developer:2:ACCEPTED")]
    );
    Ok(())
}

#[tokio::test]
async fn a_handover_package_whose_epoch_was_passed_before_delivery_is_rejected() -> R {
    // docs/adr/ADR-028.md decision 9 (ADR-024 decision 4, M2T16D-259): the binding moved past the notice's epoch before
    // the executor took it; the notice is superseded and its row REJECTED, from the old holder's role.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    working(&store, &path).await?;
    store
        .submit_command(team_change(
            "dev",
            0,
            json!({"developer": {"agent": "codex"}}),
        ))
        .await?;
    a0_ends(&path)?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    let message = crate::ids::child_id("R1", "session-start/developer/2");
    assert_eq!(
        handoff_rows(&path)?,
        [format!("{message}:developer:developer:2:PREPARED")]
    );
    exec(
        &path,
        "UPDATE role_bindings SET role_epoch = 3 WHERE run_id = 'R1' AND role = 'developer';",
    )?;
    assert!(store.supersede_session_start(&message).await?);
    assert_eq!(
        handoff_rows(&path)?,
        [format!("{message}:developer:developer:2:REJECTED")]
    );
    Ok(())
}

#[tokio::test]
async fn test_047_03_start_run_pins_bundle_for_every_role() -> R {
    let dir = tempfile::Builder::new().prefix("m3t03-pin-").tempdir()?;
    let (store, path) = open(&dir)?;
    store
        .submit_command(start("R-resource", Config::default().budget))
        .await?;
    let pins = rows::<String>(
        &path,
        "SELECT json_extract(payload_json, '$.role') FROM events WHERE kind = 'resource.pinned' ORDER BY json_extract(payload_json, '$.role')",
    )?;
    assert_eq!(
        pins,
        Config::default()
            .team
            .keys()
            .map(|role| vec![role.clone()])
            .collect::<Vec<_>>(),
        "StartRun must pin the bytes, not only the team config"
    );
    drop(store);
    Ok(())
}

#[tokio::test]
async fn test_047_03_start_run_failure_keeps_pins_unpublished() -> R {
    use std::sync::{Arc, atomic::Ordering};
    let dir = tempfile::Builder::new()
        .prefix("m3t03-start-rollback-")
        .tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let faults = Arc::new(FailingCommits::default());
    let store = Store::open(
        &path,
        Options {
            faults: faults.clone(),
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    exec(
        &path,
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES ('p1','/unused','now');",
    )?;
    faults.0.store(true, Ordering::SeqCst);
    assert!(
        store
            .submit_command(start("R-pin-failure", Config::default().budget))
            .await
            .is_err()
    );
    assert_eq!(
        rows::<i64>(&path, "SELECT count(*) FROM runs")?,
        vec![vec![0]]
    );
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT count(*) FROM events WHERE kind='resource.pinned'"
        )?,
        vec![vec![0]]
    );
    faults.0.store(false, Ordering::SeqCst);
    store
        .submit_command(start("R-pin-failure", Config::default().budget))
        .await?;
    assert_eq!(
        rows::<i64>(
            &path,
            "SELECT count(*) FROM events WHERE kind='resource.pinned'"
        )?,
        vec![vec![6]]
    );
    Ok(())
}

#[tokio::test]
async fn test_017_01_idle_commander_rebind_answers_ask_in_its_first_input_turn() -> R {
    use crate::persistence::{Claimed, NewInput, Settlement};
    use std::time::{Duration, SystemTime};
    let dir = tempfile::Builder::new().prefix("m3t09-rebind-").tempdir()?;
    let (store, path) = open(&dir)?;
    exec(
        &path,
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES ('s1','p1',printf('%064d',1),1)",
    )?;
    store
        .submit_command(start("R1", Config::default().budget))
        .await?;
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".into(),
            role: "commander".into(),
            role_epoch: 1,
            agent: "codex".into(),
            agent_version: "1".into(),
            capabilities: json!({"structured_events":true}),
            identity: granted_identity(),
        })
        .await?;
    // Finish the real adoption wake before the rebind, leaving an idle Run with
    // no work or unrelated wake that could accidentally pay the first-input debt.
    let initial = SystemTime::now();
    store
        .supervise(
            "R1",
            crate::decision::Context {
                now: Some(initial),
                ..Default::default()
            },
        )
        .await?;
    let context = crate::decision::Context {
        now: Some(initial + Duration::from_secs(3)),
        ..Default::default()
    };
    store.supervise("R1", context.clone()).await?;
    let adopted = store
        .allocate_supervision("p1", context)
        .await?
        .ok_or("adoption turn")?;
    turn_ends(&store, &path, &adopted.attempt_id, true, "old-commander").await?;
    store
        .submit_command(team_change(
            "commander-rebind",
            0,
            json!({"commander":{"agent":"claude"}}),
        ))
        .await?;
    store
        .team_checkpoint("R1", crate::persistence::Availability::default())
        .await?;
    store
        .bind_session(crate::persistence::SessionGrant {
            run_id: "R1".into(),
            role: "commander".into(),
            role_epoch: 2,
            agent: "claude".into(),
            agent_version: "1".into(),
            capabilities: json!({"structured_events":true}),
            identity: granted_identity(),
        })
        .await?;
    let start = store
        .runner_waiting("p1")
        .await?
        .session_starts
        .pop()
        .ok_or("session start")?;
    let session = start.session_id.clone().ok_or("session")?;
    let revision = values(&path, "SELECT revision FROM runs WHERE run_id='R1'")?;
    let now = SystemTime::now();
    let context = crate::decision::Context {
        now: Some(now),
        wall: Some(now),
        ..Default::default()
    };
    assert!(
        store
            .allocate_supervision("p1", context.clone())
            .await?
            .is_none(),
        "idle run has no unrelated wake"
    );
    store
        .enqueue_input(NewInput {
            input_id: "rebind-ask".into(),
            run_id: "R1".into(),
            kind: "ASK".into(),
            target_role: None,
            payload: json!({"text":"progress?"}),
        })
        .await?;
    assert!(
        store
            .claim_inputs(now, vec!["commander".into()], 3)
            .await?
            .is_none(),
        "session.start must be delivered first"
    );
    assert!(
        store
            .deliver_session_start(&start.message_id, &session)
            .await?
    );
    let row = store
        .claim_inputs(now, vec!["commander".into()], 3)
        .await?
        .and_then(Claimed::start)
        .expect("idle Commander must accept ASK for the turn carrying its first-input package");
    store
        .consume_input(row.clone(), now)
        .await?
        .ok_or("input delivered")?;
    store
        .settle_outbox(&row.message_id, row.attempt_count, Settlement::Delivered, 3)
        .await?;
    store.supervise("R1", context.clone()).await?;
    let context = crate::decision::Context {
        now: Some(now + Duration::from_secs(30)),
        ..context
    };
    store.supervise("R1", context.clone()).await?;
    let turn = store
        .allocate_supervision("p1", context.clone())
        .await?
        .ok_or("ASK wake allocated")?;
    let assignment = super::assignment(
        &Connection::open(&path)?,
        "p1",
        "R1",
        &turn.task_id,
        &turn.attempt_id,
        "commander",
    )?;
    assert!(
        assignment.first_input,
        "ASK must carry the first-input package, not pay the debt early"
    );
    assert_eq!(assignment.role_epoch, 2);
    assert_eq!(
        assignment.supervision.ok_or("supervision")?.summary["user_input"]["input_id"],
        "rebind-ask"
    );
    assert!(
        store.allocate_supervision("p1", context).await?.is_none(),
        "only one first-input turn at a time"
    );
    exec(
        &path,
        &format!(
            "UPDATE attempts SET state='RUNNING',pid=4242 WHERE attempt_id='{}'",
            turn.attempt_id
        ),
    )?;
    store
        .runner_finished(
            &turn.attempt_id,
            crate::persistence::Ending {
                success: true,
                detail: "answered".into(),
                class: crate::retry::FailureClass::Transient { retry_after: None },
                at: now,
                draw: 0,
                observed: crate::persistence::Observed {
                    final_text: Some("Idle; ready for your next task.".into()),
                    ..Default::default()
                },
                unknown_effect: false,
            },
        )
        .await?;
    let input = store.reader()?.input("rebind-ask")?.ok_or("input")?;
    assert_eq!(input.state, crate::lifecycle::InputState::Applied);
    assert_eq!(input.payload["answer"], "Idle; ready for your next task.");
    assert_eq!(
        values(&path, "SELECT revision FROM runs WHERE run_id='R1'")?,
        revision,
        "events: {:?}",
        values(
            &path,
            "SELECT kind,payload_json FROM events WHERE run_id='R1'"
        )?
    );
    assert_eq!(
        values(&path, "SELECT count(*) FROM tasks WHERE role<>'commander'")?,
        vec![vec![json!(0)]]
    );
    assert_eq!(
        values(
            &path,
            "SELECT count(*) FROM receipts WHERE message_id='rebind-ask'"
        )?,
        vec![vec![json!(1)]]
    );
    assert_eq!(
        values(&path, "SELECT state FROM handoffs")?,
        vec![vec![json!("ACCEPTED")]]
    );
    Ok(())
}

#[tokio::test]
async fn test_023_03_started_run_freezes_discussion_limit() -> R {
    for max in [2, 3] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        let mut command = start("R-discussion", Config::default().budget);
        if let RunTarget::Start {
            max_discussion_rounds,
            ..
        } = &mut command.target
        {
            *max_discussion_rounds = max;
        }
        store.submit_command(command).await?;
        assert_eq!(
            values(
                &path,
                "SELECT json_extract(config_snapshot_json,'$.supervision.max_discussion_rounds') FROM runs WHERE run_id='R-discussion'"
            )?,
            vec![vec![json!(max)]]
        );
    }
    Ok(())
}

use super::accrue_wall;
use crate::persistence::{Options, Store, selftest};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn reserved(path: &std::path::Path) -> R<f64> {
    Ok(Connection::open(path)?.query_row(
            "SELECT reserved_value FROM budgets WHERE scope_kind='run' AND scope_id='R' AND kind='wall_seconds'",
            [],
            |r| r.get(0),
        )?)
}

/// M3K-103: another run's `task.consult` / `task.consult_finished` for the same task id must not
/// move this run's reserved wall time. `task_id` is globally unique, but event payloads are not.
#[tokio::test]
async fn wall_accrual_ignores_another_runs_consult_events() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    drop(store);
    Connection::open(&path)?.execute_batch(
            "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p', '/unused', 'now');
             INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s', 'p', printf('%064d', 1), 1);
             INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES
               ('R', 'p', 's', 'RUNNING', 'AUTO', 'now'),
               ('S', 'p', 's', 'RUNNING', 'AUTO', 'now');
             INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES
               ('T', 'R', 's', 'RUNNING', 'developer', 1);
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
               ('A', 'T', 'RUNNING', 1, 1, 0);
             INSERT INTO budgets(scope_kind, scope_id, kind, reserved_value, used_value) VALUES
               ('run', 'R', 'wall_seconds', 100, 0),
               ('task', 'T', 'wall_seconds', 0, 0);
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
               ('p', 'other-finished', 'S', 'task.consult_finished', '{\"task_id\":\"T\"}', 'now'),
               ('p', 'mine', 'R', 'task.consult', '{\"task_id\":\"T\",\"reserved_budget\":{\"wall_seconds\":10}}', 'now');",
        )?;
    let mut conn = Connection::open(&path)?;
    let tx = conn.transaction()?;
    accrue_wall(&tx, "R", "A", 4.0)?;
    tx.commit()?;
    assert_eq!(
        reserved(&path)?,
        96.0,
        "this run's unfinished consult still accrues; the other run's finished event does not suppress it"
    );

    Connection::open(&path)?.execute_batch(
            "DELETE FROM events WHERE event_id='mine';
             UPDATE budgets SET reserved_value=100 WHERE scope_kind='run' AND scope_id='R';
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
               ('p', 'other-consult', 'S', 'task.consult', '{\"task_id\":\"T\",\"reserved_budget\":{\"wall_seconds\":10}}', 'now');",
        )?;
    let mut conn = Connection::open(&path)?;
    let tx = conn.transaction()?;
    accrue_wall(&tx, "R", "A", 4.0)?;
    tx.commit()?;
    assert_eq!(
        reserved(&path)?,
        100.0,
        "a consult event of another run is not this attempt's allocation"
    );
    Ok(())
}

struct UsageShape {
    name: &'static str,
    usage: Option<Value>,
    limit: f64,
    /// Tokens `consumed` must return. `None` means the shape stays unknown.
    counted: Option<f64>,
    /// Budget-gate stop. `None` means the next attempt is admitted.
    stop: Option<&'static str>,
}

/// BOUNDS-TOK-1 (REQ-042). A task token limit counts each finished attempt's cumulative
/// consumption. Codex app-server stores the whole `tokenUsage`: `total.totalTokens` is the
/// attempt sum and `last.totalTokens` is one response. The bound must refuse the next attempt
/// when the total is over the limit even though the last response is under it. Each other row
/// pins the value that shape already counts.
#[tokio::test]
async fn task_token_bound_counts_each_attempts_cumulative_usage() -> R {
    let shapes = [
        UsageShape {
            name: "codex-app-server",
            usage: Some(json!({
                "total": {"totalTokens": 150, "inputTokens": 140, "outputTokens": 10},
                "last": {"totalTokens": 40, "inputTokens": 30, "outputTokens": 10},
                "modelContextWindow": 258400
            })),
            limit: 100.0,
            counted: Some(150.0),
            stop: Some("consult_tokens"),
        },
        UsageShape {
            name: "codex-exec",
            usage: Some(json!({
                "input_tokens": 80,
                "cached_input_tokens": 70,
                "cache_write_input_tokens": 0,
                "output_tokens": 30,
                "reasoning_output_tokens": 5
            })),
            limit: 200.0,
            counted: Some(110.0),
            stop: None,
        },
        UsageShape {
            name: "claude",
            usage: Some(json!({
                "input_tokens": 4,
                "cache_creation_input_tokens": 40,
                "cache_read_input_tokens": 50,
                "output_tokens": 6,
                "reported_cost_usd": 0.25
            })),
            limit: 50.0,
            counted: Some(100.0),
            stop: Some("consult_tokens"),
        },
        UsageShape {
            // T4 / BNTK-R-104. Production stores no Pi usage (pi.rs). A single message's top-level
            // totalTokens is not an attempt's cumulative consumption, so the bound stays unknown.
            name: "pi",
            usage: Some(json!({
                "input": 10,
                "output": 5,
                "cacheRead": 70,
                "cacheWrite": 15,
                "totalTokens": 100,
                "cost": {"total": 0.1}
            })),
            limit: 200.0,
            counted: None,
            stop: Some("consult_tokens_usage_unknown"),
        },
        UsageShape {
            // BNTK-R-103. `/last/totalTokens` is one response. With no attempt-cumulative field the
            // shape stays unknown (a fallback to last would count 40 and admit the next attempt).
            name: "codex-last-only",
            usage: Some(json!({"last": {"totalTokens": 40}})),
            limit: 100.0,
            counted: None,
            stop: Some("consult_tokens_usage_unknown"),
        },
        UsageShape {
            name: "unknown",
            usage: Some(json!({"unrecognized": true})),
            limit: 100.0,
            counted: None,
            stop: Some("consult_tokens_usage_unknown"),
        },
    ];
    let mut failures = Vec::new();
    for shape in &shapes {
        let (counted, stop) = judge(shape)?;
        if counted == shape.counted && stop.as_deref() == shape.stop {
            continue;
        }
        if shape.name == "codex-app-server" && counted == Some(40.0) && stop.is_none() {
            failures.push(
                "codex-app-server: the bound admitted the next attempt because it counted \
                 last.totalTokens (40), which is under the task token limit 100; the attempt's \
                 cumulative total.totalTokens is 150"
                    .to_owned(),
            );
        } else {
            failures.push(format!(
                "{}: counted {counted:?} stop {stop:?}; expected counted {:?} stop {:?}",
                shape.name, shape.counted, shape.stop
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "checked {} usage shapes; the token bound disagreed:\n{}",
        shapes.len(),
        failures.join("\n")
    );
    Ok(())
}

fn judge(shape: &UsageShape) -> R<(Option<f64>, Option<String>)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    drop(store);
    let mut conn = Connection::open(&path)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p', '/unused', 'now');
         INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s', 'p', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at)
           VALUES ('R', 'p', 's', 'RUNNING', 'AUTO', 'now');
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq)
           VALUES ('T', 'R', 's', 'READY', 'developer', 1);",
    )?;
    conn.execute(
        "INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at, usage_json)
         VALUES ('A', 'T', 'SETTLED', 1, 1, 0, '2026-11-22T00:00:00Z', ?1)",
        params![shape.usage.as_ref().map(Value::to_string)],
    )?;
    conn.execute(
        "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('task', 'T', 'tokens', ?1)",
        params![shape.limit],
    )?;
    let payload = json!({
        "task_id": "T",
        "deadline": "2099-01-01T00:00:00Z",
        "reserved_budget": {"tokens": shape.limit}
    });
    conn.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
         VALUES ('p', 'consult', 'R', 'task.consult', ?1, 'now')",
        params![payload.to_string()],
    )?;
    let now = crate::time::parse_rfc3339("2026-11-22T00:00:00Z").ok_or("wall")?;
    let tx = conn.transaction()?;
    let counted = super::consumed(&tx, "T", "tokens", 0.0, now)?;
    let stop = crate::persistence::budget_view::load(&tx, "R", now, now)?
        .task_stop("T")
        .map(|denied| denied.to_string());
    Ok((counted, stop))
}

/// BNTK-R-103. Two finished attempts of one task add. Dropping either one admits a task that is
/// already over its token limit.
///
/// The stored objects are each attempt's own consumption (the values the adapters persist after
/// DC-TOKACCT), not a resumed thread's raw running total. Hand sum: 324744 + 388740 = 713484,
/// the live pair's true task total (reviewer: counted 1038228 when the second row still held the
/// thread total 713484). 713484 is over the limit 700000, so the next attempt stops.
#[tokio::test]
async fn two_finished_attempts_sum_their_own_consumption() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    drop(store);
    let mut conn = Connection::open(&path)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p', '/unused', 'now');
         INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s', 'p', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at)
           VALUES ('R', 'p', 's', 'RUNNING', 'AUTO', 'now');
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq)
           VALUES ('T', 'R', 's', 'READY', 'developer', 1);",
    )?;
    for (id, total) in [("A1", 324744_i64), ("A2", 388740_i64)] {
        let usage = json!({"total": {"totalTokens": total}});
        conn.execute(
            "INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at, ended_at, usage_json)
             VALUES (?1, 'T', 'SETTLED', 1, 1, 0, '2026-11-22T00:00:00Z', '2026-11-22T00:00:01Z', ?2)",
            params![id, usage.to_string()],
        )?;
    }
    conn.execute(
        "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value) VALUES ('task', 'T', 'tokens', 700000)",
        [],
    )?;
    let payload = json!({
        "task_id": "T",
        "deadline": "2099-01-01T00:00:00Z",
        "reserved_budget": {"tokens": 700000.0}
    });
    conn.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
         VALUES ('p', 'consult', 'R', 'task.consult', ?1, 'now')",
        params![payload.to_string()],
    )?;
    let now = crate::time::parse_rfc3339("2026-11-22T00:00:00Z").ok_or("wall")?;
    let tx = conn.transaction()?;
    let counted = super::consumed(&tx, "T", "tokens", 0.0, now)?;
    let stop = crate::persistence::budget_view::load(&tx, "R", now, now)?
        .task_stop("T")
        .map(|denied| denied.to_string());
    assert_eq!(
        counted,
        Some(713484.0),
        "324744 + 388740 = 713484; dropping one attempt would count 388740 or 324744"
    );
    assert_eq!(stop.as_deref(), Some("consult_tokens"));
    Ok(())
}

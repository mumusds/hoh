//! M4T06S3-105: no read of the activity projection grows with the Run's history.
use super::*;
use crate::persistence::{Options, Store, selftest};
use rusqlite::StatementStatus;
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const RUN: &str = "r-105";
const ROLE: &str = "developer";

/// A store's database with one Run, its developer binding at epoch 1, a RUNNING attempt and,
/// before it, `history` settled attempts of the same role; `history` tool start/end pairs,
/// assistant messages and usage facts of the binding, each indexed in the serving generation
/// as the UI reducer indexes it (role, epoch, attempt, kind). Returns the connection, the
/// generation and H.
fn world(dir: &tempfile::TempDir, history: usize) -> R<(Connection, i64, i64)> {
    let path = dir.path().join(".hoh/state.db");
    drop(Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?);
    let conn = Connection::open(&path)?;
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-12-03T00:00:00Z');
         INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', '{sha}', 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, config_snapshot_json, created_at)
           VALUES ('{RUN}', 'p1', 's1', 'RUNNING', 'BUILD', '{{}}', '2026-12-03T00:00:00Z');
         INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at)
           VALUES ('{RUN}', '{ROLE}', 'claude', 1, 1, '2026-12-03T00:00:00Z');",
        sha = "a".repeat(64)
    ))?;
    let generation: i64 = conn.query_row(
        "SELECT generation FROM ui_index_generations WHERE active = 1",
        [],
        |r| r.get(0),
    )?;
    let next = std::cell::Cell::new(0_u64);
    let insert = |kind: &str, attempt: &str, payload: Value| -> R<i64> {
        next.set(next.get() + 1);
        conn.execute(
            "INSERT INTO events(project_id, run_id, event_id, kind, payload_json, created_at) \
             VALUES ('p1', ?1, ?2, ?3, ?4, '2026-12-03T00:00:01Z')",
            params![RUN, format!("e-{}", next.get()), kind, payload.to_string()],
        )?;
        let seq = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO ui_event_index(generation, seq, run_id, attempt_id, role, role_epoch, kind) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            params![generation, seq, RUN, attempt, ROLE, kind],
        )?;
        if kind == "public.activity" {
            conn.execute(
                "INSERT INTO ui_run_last_activity_facts(generation, run_id, current, seq) VALUES (?1, ?2, 1, ?3)",
                params![generation, RUN, seq],
            )?;
        }
        Ok(seq)
    };
    for n in 0..=history {
        let task = format!("t-{n}");
        let attempt = format!("a-{n}");
        let live = n == history;
        conn.execute(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq) \
             VALUES (?1, ?2, 's1', ?3, ?4, 1, 1)",
            params![task, RUN, if live { "RUNNING" } else { "ACCEPTED" }, ROLE],
        )?;
        conn.execute(
            "INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, pid) \
             VALUES (?1, ?2, ?3, 1, 1, 1, ?4)",
            params![attempt, task, if live { "RUNNING" } else { "SETTLED" }, live.then_some(4242)],
        )?;
        if live {
            break;
        }
        let fact = |extra: Value| {
            let mut payload =
                json!({"run_id": RUN, "role": ROLE, "role_epoch": 1, "attempt_id": attempt});
            if let (Some(base), Value::Object(more)) = (payload.as_object_mut(), extra) {
                base.extend(more);
            }
            payload
        };
        let block = format!("tool/{n}");
        insert(
            "public.tool_started",
            &attempt,
            fact(json!({"block_id": block})),
        )?;
        insert(
            "public.tool_completed",
            &attempt,
            fact(json!({"block_id": block})),
        )?;
        insert(
            "public.message",
            &attempt,
            fact(json!({"speaker": "assistant", "text": "t"})),
        )?;
        insert(
            "public.activity",
            &attempt,
            fact(json!({"activity": "usage", "usage": {"input_tokens": 1, "context_limit": 100}})),
        )?;
    }
    let h: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through = ?1, target_watermark = ?1 WHERE generation = ?2",
        params![h, generation],
    )?;
    Ok((conn, generation, h))
}

/// Every statement this module's `load` runs, with the parameters it binds for the one binding
/// of [`world`].
fn reads(
    generation: i64,
    h: i64,
) -> Vec<(&'static str, &'static str, Vec<rusqlite::types::Value>)> {
    use rusqlite::types::Value as V;
    let text = |s: &str| V::Text(s.to_owned());
    let mut reads = vec![(
        "ACTIVITY_FACTS",
        ACTIVITY_FACTS,
        vec![V::Integer(generation), text(RUN), V::Integer(h)],
    )];
    for kind in PUBLIC_KINDS {
        reads.push((
            "EVENTS_OF_KIND",
            EVENTS_OF_KIND,
            vec![text(RUN), text(kind), V::Integer(h)],
        ));
    }
    reads.push(("ATTEMPTS", ATTEMPTS, vec![text(RUN)]));
    reads
}

/// The VM steps each read takes, with its query plan.
fn measured(
    conn: &Connection,
    generation: i64,
    h: i64,
) -> R<Vec<(&'static str, i32, Vec<String>)>> {
    let mut out = Vec::new();
    for (name, sql, values) in reads(generation, h) {
        let mut plan = Vec::new();
        let mut explain = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let mut rows = explain.query(rusqlite::params_from_iter(values.iter()))?;
        while let Some(row) = rows.next()? {
            plan.push(row.get::<_, String>(3)?);
        }
        let mut statement = conn.prepare(sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
        while rows.next()?.is_some() {}
        drop(rows);
        out.push((name, statement.get_status(StatementStatus::VmStep), plan));
    }
    Ok(out)
}

/// Every SQL text constant of this module's production source is measured above.
#[test]
fn every_read_of_the_module_is_measured() {
    let source = include_str!("../activity_projection.rs");
    let production = source.split("#[cfg(test)]").next().unwrap_or_default();
    let consts = production.matches("\"SELECT ").count() + production.matches("\"WITH ").count();
    let measured: std::collections::BTreeSet<&str> =
        reads(1, 1).into_iter().map(|(name, _, _)| name).collect();
    assert_eq!(
        consts,
        measured.len(),
        "a read of the module is not measured"
    );
}

/// M4T06S3-105: the Run's history grows 8x (settled attempts, tool pairs, messages, usage,
/// round and run-waiting facts; 100 and 800 segments, both beyond one role window of 256 rows);
/// every read's VM steps stay within 1.5x + 64 of the smaller history, and no plan scans a table.
#[test]
fn m4t06s3_105_activity_reads_do_not_grow_with_history() -> R {
    let (small_dir, big_dir) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (small, g1, h1) = world(&small_dir, 100)?;
    let (big, g2, h2) = world(&big_dir, 800)?;
    let small = measured(&small, g1, h1)?;
    let big = measured(&big, g2, h2)?;
    let mut wrong = Vec::new();
    for ((name, n, plan), (_, n8, _)) in small.iter().zip(&big) {
        eprintln!("105 {name}: vm_steps N={n} 8N={n8} plan={plan:?}");
        if *n8 > n * 3 / 2 + 64 {
            wrong.push(format!("{name}: vm_steps {n} -> {n8} for 8x the history"));
        }
        for line in plan {
            if line.starts_with("SCAN ")
                && !line.starts_with("SCAN w")
                && !line.contains("json_each")
            {
                wrong.push(format!("{name}: plan scans: {line}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

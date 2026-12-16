//! M4T06S3-105: no read of the activity projection grows with the Run's history.
use super::*;
use crate::persistence::{Options, Store, selftest};
use rusqlite::{Connection, StatementStatus};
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
         INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json)
           VALUES ('sd-105', 'claude', '{ROLE}', '1', '{{}}');
         INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at)
           VALUES ('{RUN}', '{ROLE}', 'claude', 'sd-105', 1, 1, '2026-12-03T00:00:00Z');",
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
            "INSERT INTO attempts(attempt_id, task_id, session_id, state, role_epoch, host_epoch, config_revision, pid, resolved_model) \
             VALUES (?1, ?2, 'sd-105', ?3, 1, 1, 1, ?4, 'claude-105')",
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
    vec![
        (
            "ActivityBindingWindow",
            ReadSql::ActivityBindingWindow.sql(),
            vec![
                V::Integer(generation),
                text(ROLE),
                V::Integer(h),
                text(RUN),
                V::Integer(1),
            ],
        ),
        (
            "ActivityInFlight",
            ReadSql::ActivityInFlight.sql(),
            vec![text(RUN)],
        ),
        (
            "ActivityLatestSessionModel",
            ReadSql::ActivityLatestSessionModel.sql(),
            vec![text(RUN), text(ROLE), V::Integer(1), text("sd-105")],
        ),
        (
            "ActivityLatestRoundWaited",
            ReadSql::ActivityLatestRoundWaited.sql(),
            vec![text(RUN), V::Integer(h)],
        ),
        (
            "ActivityLatestRunWaiting",
            ReadSql::ActivityLatestRunWaiting.sql(),
            vec![text(RUN), V::Integer(h)],
        ),
    ]
}

/// One `EXPLAIN QUERY PLAN` row: its id, its parent's id and its detail.
type PlanRow = (i64, i64, String);

/// The query plan of `sql` with `values` bound.
fn plan_of(conn: &Connection, sql: &str, values: &[rusqlite::types::Value]) -> R<Vec<PlanRow>> {
    let mut plan = Vec::new();
    let mut explain = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let mut rows = explain.query(rusqlite::params_from_iter(values.iter()))?;
    while let Some(row) = rows.next()? {
        plan.push((row.get(0)?, row.get(1)?, row.get::<_, String>(3)?));
    }
    Ok(plan)
}

/// The VM steps each read takes, with its query plan.
fn measured(
    conn: &Connection,
    generation: i64,
    h: i64,
) -> R<Vec<(&'static str, i32, Vec<PlanRow>)>> {
    let mut out = Vec::new();
    for (name, sql, values) in reads(generation, h) {
        let plan = plan_of(conn, sql, &values)?;
        let mut statement = conn.prepare(sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
        while rows.next()?.is_some() {}
        drop(rows);
        out.push((name, statement.get_status(StatementStatus::VmStep), plan));
    }
    Ok(out)
}

/// CR-053 §3.10: every named read is measured, and raw SQL cannot silently escape the set comparison.
fn measurement_problems(
    production: &str,
    measured: &std::collections::BTreeSet<&str>,
) -> Vec<String> {
    let used: std::collections::BTreeSet<&str> = production
        .split("ReadSql::")
        .skip(1)
        .map(|rest| {
            rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default()
        })
        .collect();
    let mut wrong = Vec::new();
    if used != *measured {
        wrong.push(format!(
            "read names differ: used={used:?}, measured={measured:?}"
        ));
    }
    if production.contains("\"SELECT ") || production.contains("\"WITH ") {
        wrong.push("literal SQL in activity projection".to_owned());
    }
    wrong
}

#[test]
fn cr053_s2b_measurement_guard_refuses_missing_extra_swapped_and_literal_reads() {
    let measured = std::collections::BTreeSet::from(["A", "B"]);
    let clean =
        "conn.statement(ReadSql::A); conn.statement(ReadSql::B); conn.statement(ReadSql::A);";
    assert!(measurement_problems(clean, &measured).is_empty());
    for (case, source) in [
        ("missing", "conn.statement(ReadSql::A);".to_owned()),
        ("extra", format!("{clean} conn.statement(ReadSql::C);")),
        (
            "same count, different names",
            clean.replace("ReadSql::B", "ReadSql::C"),
        ),
        (
            "SELECT literal",
            format!("{clean} conn.prepare(\"SELECT 1\");"),
        ),
        (
            "WITH literal",
            format!("{clean} conn.prepare(\"WITH x AS (SELECT 1) SELECT * FROM x\");"),
        ),
    ] {
        let wrong = measurement_problems(&source, &measured);
        println!("S2b activity measurement {case}: {wrong:?}");
        assert!(!wrong.is_empty(), "accepted {case}");
    }
}

/// The production module and the independent measurement list name exactly the same variants.
#[test]
fn every_read_of_the_module_is_measured() {
    let source = include_str!("../activity_projection.rs");
    let production = source.split("#[cfg(test)]").next().unwrap_or_default();
    let measured = reads(1, 1).into_iter().map(|(name, _, _)| name).collect();
    let wrong = measurement_problems(production, &measured);
    assert!(wrong.is_empty(), "{wrong:?}");
    // The window's LIMIT is the size the coverage rule compares with (M4T06S3-200).
    assert!(
        ReadSql::ActivityBindingWindow
            .sql()
            .contains(&format!("LIMIT {WINDOW})"))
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
    let small_reads = measured(&small, g1, h1)?;
    let big_reads = measured(&big, g2, h2)?;
    let mut wrong = Vec::new();
    for ((name, n, plan), (_, n8, _)) in small_reads.iter().zip(&big_reads) {
        eprintln!("105 {name}: vm_steps N={n} 8N={n8} plan={plan:?}");
        if *n8 > n * 3 / 2 + 64 {
            wrong.push(format!("{name}: vm_steps {n} -> {n8} for 8x the history"));
        }
        let sql = reads(g1, h1)
            .into_iter()
            .find(|(read, _, _)| read == name)
            .map(|(_, sql, _)| sql)
            .unwrap_or_default();
        wrong.extend(plan_problems(name, sql, plan, &|index, constraints| {
            index_is_unique(&big, index, constraints)
        }));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// CR-064 / CTXHIST-R-200. Grow each dimension separately. Unrelated rows
/// come *after* the target, so a reverse walk with residual filters pays for
/// them. The binding's own older rows precede the target.
#[test]
fn m4t06s3_105_latest_attempt_search_is_bounded_on_session_miss() -> R {
    let sql = ReadSql::ActivityLatestSessionModel.sql();
    assert!(
        sql.contains("FROM attempt_bindings b"),
        "missing binding lookup: {sql}"
    );
    for (dimension, task, epoch) in [
        ("role", "qa", 2),
        ("run", "other", 2),
        ("epoch", "t-0", 1),
        ("same binding", "t-0", 2),
    ] {
        let mut steps = Vec::new();
        for n in [100, 800] {
            let dir = tempfile::tempdir()?;
            let (db, _, _) = world(&dir, 1)?;
            db.execute_batch(
                "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at)
                   VALUES ('other','p1','s1','RUNNING','BUILD','2026-12-03T00:00:00Z');
                 INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
                   VALUES ('qa','r-105','s1','ACCEPTED','qa',2),
                          ('other','other','s1','ACCEPTED','developer',1);",
            )?;
            let insert = |id: &str, task: &str, epoch: i64| {
                db.execute(
                    "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
                     VALUES (?1,?2,'SETTLED',?3,1,1)",
                    params![id, task, epoch],
                )
            };
            let same = task == "t-0" && epoch == 2;
            if !same {
                insert("target", "t-0", 2)?;
            }
            for i in 0..n {
                insert(&format!("past-{i}"), task, epoch)?;
            }
            if same {
                insert("target", "t-0", 2)?;
            }
            let values = [
                RUN.to_owned().into(),
                ROLE.to_owned().into(),
                2_i64.into(),
                rusqlite::types::Value::Null,
            ];
            let plan = plan_of(&db, sql, &values)?;
            let searches: Vec<_> = plan
                .iter()
                .map(|r| r.2.as_str())
                .filter(|line| {
                    line.starts_with("SEARCH s ")
                        || line.starts_with("SEARCH b ")
                        || line.starts_with("SEARCH a ")
                })
                .collect();
            assert_eq!(
                searches,
                [
                    "SEARCH s USING INDEX sqlite_autoindex_attempt_bindings_1 (attempt_id=?)",
                    "SEARCH b USING INDEX attempt_bindings_binding (run_id=? AND role=? AND role_epoch=?)",
                    "SEARCH a USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?)",
                ],
                "{plan:?}"
            );
            assert!(
                !plan.iter().any(|r| r.2.contains("TEMP B-TREE")),
                "{plan:?}"
            );
            let mut statement = db.prepare(sql)?;
            let ids = statement
                .query_map(rusqlite::params_from_iter(&values), |r| {
                    r.get::<_, String>(2)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(ids, ["target"], "{dimension} N={n}");
            let vm = statement.get_status(StatementStatus::VmStep);
            eprintln!("CR-064 {dimension} N={n} vm_steps={vm} plan={plan:?}");
            steps.push(vm);
        }
        assert!(steps[1] <= steps[0] * 3 / 2 + 64, "{dimension}: {steps:?}");
    }
    Ok(())
}

/// Whether a SEARCH by `index` with `constraints` (the plan's `(a=? AND b=?)` text) is a unique
/// lookup: the index is UNIQUE and every one of its columns is bound by `=`.
fn index_is_unique(conn: &Connection, index: &str, constraints: &str) -> bool {
    let unique = conn
        .query_row(
            "SELECT il.\"unique\", (SELECT count(*) FROM pragma_index_info(?1)) FROM sqlite_master m, \
             pragma_index_list(m.tbl_name) il WHERE m.type = 'index' AND m.name = ?1 AND il.name = ?1",
            [index],
            |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap_or((false, 0));
    let bound: Vec<&str> = constraints.split(" AND ").collect();
    unique.0
        && i64::try_from(bound.len()) == Ok(unique.1)
        && bound.iter().all(|c| c.ends_with("=?"))
}

/// Reviewed bounds of a SEARCH with no LIMIT and no unique key: rows in the in-flight states only,
/// which do not accumulate with history (the 105 VM-step comparison measures them on 8x the
/// history). (read, index, why).
const BOUNDED_BY_STATE: &[(&str, &str, &str)] = &[
    (
        "ActivityInFlight",
        "tasks_run_state",
        "the Run's LEASED and RUNNING tasks: the tasks in flight, not the Run's history",
    ),
    (
        "ActivityInFlight",
        "attempts_task",
        "an in-flight task's PREPARED, STARTING and RUNNING attempts",
    ),
];

/// Whether the subquery `sql` names `alias` (`(..) alias` or `(..) AS alias`) has a LIMIT at its
/// own level: a LIMIT of a subquery nested in it bounds that subquery only (M4T06S3-304).
fn subquery_has_limit(sql: &str, alias: &str) -> bool {
    let bytes = sql.as_bytes();
    for (close, _) in sql.match_indices(')') {
        let rest = sql[close + 1..].trim_start();
        let rest = rest.strip_prefix("AS ").unwrap_or(rest);
        let named = rest
            .strip_prefix(alias)
            .is_some_and(|after| after.is_empty() || after.starts_with([' ', ',', ')']));
        if !named {
            continue;
        }
        let mut depth = 0usize;
        for open in (0..close).rev() {
            match bytes[open] {
                b')' => depth += 1,
                b'(' if depth == 0 => return limit_at_level(&sql[open + 1..close]),
                b'(' => depth -= 1,
                _ => {}
            }
        }
    }
    false
}

/// Whether `body` (a subquery's text inside its parentheses) has a ` LIMIT ` outside every nested
/// parenthesis.
fn limit_at_level(body: &str) -> bool {
    let bytes = body.as_bytes();
    let mut depth = 0i32;
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b' ' if depth == 0 && bytes[at..].starts_with(b" LIMIT ") => return true,
            _ => {}
        }
    }
    false
}

/// What the plan of read `name` (`sql`) does that history could grow (M4T06S3-105, -203, -304):
/// - `SCAN x` is admitted only of a co-routine or materialized subquery `x` of the same plan, or
///   when the row names json_each (`SCAN json_each VIRTUAL TABLE`); a scan of a table or of any
///   other virtual table fails;
/// - a `SEARCH` is admitted only under a co-routine or materialized subquery whose text in `sql`
///   has a LIMIT, as a unique lookup (`INTEGER PRIMARY KEY (rowid=?)`, or an index `unique(index,
///   constraints)` accepts), or with a reviewed bound in [`BOUNDED_BY_STATE`] for this read;
/// - an automatic index (`AUTOMATIC .. INDEX`) is never admitted: SQLite builds it from a whole table;
/// - a sort (`USE TEMP B-TREE`) inside a co-routine or materialized subquery whose own level has a
///   LIMIT fails: the LIMIT applies after every matching row is read and sorted (the reviewer's MW1).
///   A sort at the top of the plan orders rows the checks above already bound.
///
/// Rows a SEARCH walks past residual filters are not in a plan: the VM-step comparisons cover them.
fn plan_problems(
    name: &str,
    sql: &str,
    plan: &[PlanRow],
    unique: &dyn Fn(&str, &str) -> bool,
) -> Vec<String> {
    let subquery = |line: &str| {
        line.strip_prefix("CO-ROUTINE ")
            .or_else(|| line.strip_prefix("MATERIALIZE "))
            .map(str::to_owned)
    };
    let index =
        regex::Regex::new(r"USING (?:COVERING )?INDEX (\S+) \((.*)\)$").expect("index regex");
    let mut wrong = Vec::new();
    for (_, parent, line) in plan {
        if let Some(target) = line.strip_prefix("SCAN ") {
            let coroutine = plan
                .iter()
                .any(|(_, _, l)| subquery(l).as_deref() == Some(target));
            if !coroutine && !target.starts_with("json_each VIRTUAL TABLE") {
                wrong.push(format!("{name}: plan scans: {line}"));
            }
        } else if line.contains("AUTOMATIC ") {
            wrong.push(format!(
                "{name}: plan builds an automatic index from a whole table: {line}"
            ));
        } else if line.starts_with("USE TEMP B-TREE") {
            let mut at = *parent;
            while let Some((_, up, detail)) = plan.iter().find(|(id, _, _)| *id == at) {
                if let Some(alias) = subquery(detail) {
                    if subquery_has_limit(sql, &alias) {
                        wrong.push(format!(
                            "{name}: plan sorts every matching row before the LIMIT of {alias}: {line}"
                        ));
                    }
                    break;
                }
                at = *up;
            }
        } else if line.starts_with("SEARCH ") {
            let mut at = *parent;
            let mut limited = false;
            while let Some((_, up, detail)) = plan.iter().find(|(id, _, _)| *id == at) {
                if let Some(alias) = subquery(detail) {
                    limited = subquery_has_limit(sql, &alias);
                    break;
                }
                at = *up;
            }
            let lookup = line.ends_with("USING INTEGER PRIMARY KEY (rowid=?)")
                || index
                    .captures(line)
                    .is_some_and(|found| unique(&found[1], &found[2]));
            let reviewed = BOUNDED_BY_STATE
                .iter()
                .any(|(read, by, _)| *read == name && line.contains(&format!(" INDEX {by} (")));
            if !(limited || lookup || reviewed) {
                wrong.push(format!(
                    "{name}: plan searches without a LIMIT or a unique key: {line}"
                ));
            }
        }
    }
    wrong
}

/// M4T06S3-203: the plan check's own cases. A SEARCH of a base table is admitted only inside a
/// co-routine of a subquery with a LIMIT, as a unique lookup, or with a reviewed bound by state
/// (`IN_FLIGHT`); a virtual table only when its row names json_each.
#[test]
fn m4t06s3_203_the_plan_check_refuses_an_unbounded_search_and_an_unnamed_virtual_table() {
    let row = |id: i64, parent: i64, detail: &str| (id, parent, detail.to_owned());
    let unique = |index: &str, _: &str| index == "sqlite_autoindex_tasks_1";
    let latest = |alias: &str| {
        let each = if alias.is_empty() {
            "json_each".to_owned()
        } else {
            format!("json_each(r.payload_json, '$.waited') {alias}")
        };
        format!(
            "SELECT r.seq FROM (SELECT seq, payload_json FROM events WHERE run_id = ?1 AND kind = 'schedule.round' \
             ORDER BY seq DESC LIMIT 1) r, {each} JOIN tasks t ON t.task_id = {}.value",
            if alias.is_empty() { "json_each" } else { alias }
        )
    };
    let round_plan = |scan: &str| {
        vec![
            row(2, 0, "CO-ROUTINE r"),
            row(
                7,
                2,
                "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)",
            ),
            row(28, 0, "SCAN r"),
            row(31, 0, scan),
            row(
                37,
                0,
                "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
            ),
        ]
    };
    // Admitted: the LIMIT co-routine, its scan, a named json_each, a unique lookup.
    let named = plan_problems(
        "R",
        &latest(""),
        &round_plan("SCAN json_each VIRTUAL TABLE INDEX 3:"),
        &unique,
    );
    assert!(named.is_empty(), "{named:?}");
    // A json_each aliased j: its row does not name json_each.
    let aliased = plan_problems(
        "R",
        &latest("j"),
        &round_plan("SCAN j VIRTUAL TABLE INDEX 3:"),
        &unique,
    );
    assert_eq!(aliased.len(), 1, "{aliased:?}");
    // Any other virtual table, and a table scan.
    for line in ["SCAN v VIRTUAL TABLE INDEX 0:", "SCAN events"] {
        let other = plan_problems("R", &latest(""), &[row(2, 0, line)], &unique);
        assert_eq!(other.len(), 1, "{line}: {other:?}");
    }
    // A base-table SEARCH with no LIMIT around it.
    let top = plan_problems(
        "R",
        "SELECT seq FROM events WHERE run_id = ?1 AND kind = ?2",
        &[row(
            2,
            0,
            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)",
        )],
        &unique,
    );
    assert_eq!(top.len(), 1, "{top:?}");
    // A SEARCH inside a co-routine whose subquery has no LIMIT.
    let unlimited = plan_problems(
        "R",
        "SELECT w.seq FROM (SELECT seq FROM ui_event_index WHERE generation = ?1 AND role = ?2 ORDER BY seq DESC) w",
        &[
            row(2, 0, "CO-ROUTINE w"),
            row(
                5,
                2,
                "SEARCH ui_event_index USING INDEX ui4_events_role_seq (generation=? AND role=?)",
            ),
            row(20, 0, "SCAN w"),
        ],
        &unique,
    );
    assert_eq!(unlimited.len(), 1, "{unlimited:?}");
    // A primary-key lookup is admitted; a non-unique index SEARCH is not, except the reviewed
    // in-flight bound of IN_FLIGHT.
    let rowid = plan_problems(
        "R",
        "SELECT 1",
        &[row(3, 0, "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)")],
        &unique,
    );
    assert!(rowid.is_empty(), "{rowid:?}");
    let by_state = [row(
        3,
        0,
        "SEARCH t USING INDEX tasks_run_state (run_id=? AND state=?)",
    )];
    assert_eq!(plan_problems("R", "SELECT 1", &by_state, &unique).len(), 1);
    assert!(
        plan_problems(
            "ActivityInFlight",
            ReadSql::ActivityInFlight.sql(),
            &by_state,
            &unique
        )
        .is_empty()
    );
}

// M4T06S3-102, 106, 107: the CTO's ruling on the service-wait and queue producers, through
// the real producers (Store::schedule_round, runner_finished with a 429's Retry-After,
// pace_run) and the getRun read (Reader::run_projection).

use crate::decision::Context;
use crate::persistence::{AttemptFacts, Ending};
use crate::public_output::{PublicKind, PublicPart};
use crate::retry::FailureClass;
use std::time::{Duration, SystemTime};

/// Run R (RUNNING) with a developer and a qa binding on their own sessions, and READY tasks
/// `tasks` (task id, role).
fn scheduled(dir: &tempfile::TempDir, tasks: &[(&str, &str)]) -> R<Store> {
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-07T00:00:00Z');
         INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at)
           VALUES ('R', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sd', 'claude', 'developer', '1', '{\"structured_events\": true, \"command_exec\": true}'),
           ('sq', 'claude', 'qa', '1', '{\"structured_events\": true, \"command_exec\": true}');
         INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
           ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z'),
           ('R', 'qa', 'claude', 'sq', 1, 1, '2026-11-07T00:00:00Z');",
    )?;
    for (n, (task, role)) in tasks.iter().enumerate() {
        conn.execute(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) \
             VALUES (?1, 'R', 's1', 'READY', 1, ?2, ?3, 1)",
            params![task, role, i64::try_from(n)? + 1],
        )?;
    }
    Ok(store)
}

fn context(now: SystemTime, reader_slots: u32) -> Context {
    let caps = || {
        ["structured_events", "command_exec"]
            .map(str::to_owned)
            .into_iter()
            .collect()
    };
    Context {
        required_capabilities: [("developer".to_owned(), caps()), ("qa".to_owned(), caps())].into(),
        now: Some(now),
        reader_slots: Some(reader_slots),
        ..Context::default()
    }
}

fn clock() -> SystemTime {
    crate::time::parse_rfc3339("2026-11-07T00:00:00Z").unwrap_or(SystemTime::UNIX_EPOCH)
}

/// The getRun activity row of `role`, read through `Reader::run_projection`.
fn activity_of(store: &Store, role: &str) -> R<crate::verification::activity_view::RoleActivity> {
    let activity = store.reader()?.run_projection("R")?.ok_or("no run R")?.15;
    let shown = format!("{activity:?}");
    activity
        .bindings
        .into_iter()
        .find(|row| row.role == role)
        .ok_or_else(|| format!("no {role} binding in {shown}").into())
}

/// The commit time of the newest event of `kind`.
fn committed_at(store: &Store, kind: &str) -> R<String> {
    let events = store.reader()?.events_after(0, 10_000)?;
    events
        .into_iter()
        .rev()
        .find(|e| e.kind == kind)
        .map(|e| e.created_at)
        .ok_or_else(|| format!("no {kind} event").into())
}

/// Received and running, as the runner reports them.
async fn start(store: &Store, attempt: &str, now: SystemTime) -> R {
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no dispatch notice")?;
    assert!(store.runner_received(notice, now).await?);
    assert!(
        store
            .runner_running(
                attempt,
                AttemptFacts {
                    pid: Some(4242),
                    ..AttemptFacts::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    Ok(())
}

/// The dispatch taken only: the attempt is STARTING, as a process that has not started yet.
async fn received(store: &Store, attempt: &str, now: SystemTime) -> R {
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no dispatch notice")?;
    assert!(store.runner_received(notice, now).await?);
    Ok(())
}

/// 调度排队 (CTO ruling on M4T06S3-102): one reader slot and two eligible tasks; the round
/// that leases one writes `schedule.round{waited: [other]}` (rounds.rs:380-420). The other
/// task's binding is queued at that round's commit time while it has no STARTING/RUNNING
/// attempt; the round that later selects it ends it.
#[tokio::test]
async fn m4t06s3_102_a_task_a_round_waited_is_queued_until_a_round_selects_it() -> R {
    let dir = tempfile::tempdir()?;
    let store = scheduled(&dir, &[("T1", "developer"), ("T2", "qa")])?;
    let now = clock();
    let first = store
        .schedule_round("R", context(now, 1))
        .await?
        .dispatched
        .ok_or("nothing dispatched")?;
    let (selected, waiting) = if first.task_id == "T1" {
        ("developer", "qa")
    } else {
        ("qa", "developer")
    };
    let round_at = committed_at(&store, "schedule.round")?;
    let queued = activity_of(&store, waiting)?;
    assert_eq!(queued.state.as_deref(), Some("queued"), "{queued:?}");
    assert_eq!(queued.last_activity_at, round_at);
    assert_ne!(
        activity_of(&store, selected)?.state.as_deref(),
        Some("queued")
    );
    start(&store, &first.attempt_id, now).await?;
    assert_eq!(
        activity_of(&store, waiting)?.state.as_deref(),
        Some("queued"),
        "the other binding's running attempt does not end this one's wait"
    );
    // The leased task settles (its work observed, as the runner commits it first); the next
    // round selects the waiting one: no longer queued.
    assert!(
        store
            .runner_effect(
                &first.attempt_id,
                &format!("{}/work", first.attempt_id),
                crate::reconcile::EffectState::Started,
                crate::reconcile::EffectState::Observed,
                json!({"success": true, "detail": "done"}),
            )
            .await?
    );
    assert!(
        store
            .runner_finished(
                &first.attempt_id,
                Ending {
                    success: true,
                    detail: "done".into(),
                    class: FailureClass::Transient { retry_after: None },
                    at: now + Duration::from_secs(1),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    let second = store
        .schedule_round("R", context(now + Duration::from_secs(2), 1))
        .await?
        .dispatched
        .ok_or("the waiting task was not dispatched")?;
    assert_ne!(second.task_id, first.task_id);
    assert_ne!(
        activity_of(&store, waiting)?.state.as_deref(),
        Some("queued")
    );
    // M4T06S3-107: the settled attempt with no newer fact of its binding is idle at the
    // terminal fact's time.
    let settled = activity_of(&store, selected)?;
    assert_eq!(settled.state.as_deref(), Some("idle"), "{settled:?}");
    assert_ne!(settled.last_activity_at, "unknown");
    Ok(())
}

/// 等待服务 (CTO ruling on M4T06S3-102): a 429 with Retry-After fails the attempt and the
/// retry policy writes `task.retry_scheduled{failure.retry_after, next_retry_at}`
/// (retry.rs:155-170): the binding waits for the service at that fact's commit time, also
/// after the pace writes `run.waiting` (retry.rs:822-829); the retry's attempt start ends it.
#[tokio::test]
async fn m4t06s3_102_a_retry_after_is_waiting_service_until_the_retry_starts() -> R {
    let dir = tempfile::tempdir()?;
    let store = scheduled(&dir, &[("T1", "developer")])?;
    let now = clock();
    let first = store
        .schedule_round("R", context(now, 2))
        .await?
        .dispatched
        .ok_or("nothing dispatched")?;
    received(&store, &first.attempt_id, now).await?;
    assert!(
        store
            .runner_finished(
                &first.attempt_id,
                Ending {
                    success: false,
                    detail: "HTTP 429".into(),
                    class: FailureClass::Transient {
                        retry_after: Some(Duration::from_secs(120)),
                    },
                    at: now + Duration::from_secs(1),
                    draw: 0,
                    observed: Default::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    let scheduled_at = committed_at(&store, "task.retry_scheduled")?;
    let waiting = activity_of(&store, "developer")?;
    assert_eq!(
        waiting.state.as_deref(),
        Some("waiting_service"),
        "{waiting:?}"
    );
    assert_eq!(waiting.last_activity_at, scheduled_at);
    // The pace before the retry is due: the run waits for it (run.waiting).
    store
        .pace_run("R", context(now + Duration::from_secs(2), 2))
        .await?;
    let paced_at = committed_at(&store, "run.waiting")?;
    let paced = activity_of(&store, "developer")?;
    assert_eq!(paced.state.as_deref(), Some("waiting_service"), "{paced:?}");
    assert_eq!(paced.last_activity_at, paced_at);
    // Due: the pace wakes the run and a round leases the retry; its start ends the wait.
    let later = now + Duration::from_secs(200);
    store.pace_run("R", context(later, 2)).await?;
    let retry = store
        .schedule_round("R", context(later, 2))
        .await?
        .dispatched
        .ok_or("the retry was not dispatched")?;
    // M4T06S3-500: the retry's start also ends the failed attempt's terminal idle. STARTING with
    // no newer fact has no state; RUNNING with its committed pid is unknown / process_alive; the
    // time stays the binding's newest activity fact (a start is not one).
    received(&store, &retry.attempt_id, later).await?;
    let starting = activity_of(&store, "developer")?;
    assert!(
        store
            .runner_running(
                &retry.attempt_id,
                AttemptFacts {
                    pid: Some(4242),
                    ..AttemptFacts::default()
                },
                json!({"kind": "proc"}),
            )
            .await?
    );
    let running = activity_of(&store, "developer")?;
    assert_eq!(
        (
            starting.state.as_deref(),
            starting.reason.as_deref(),
            running.state.as_deref(),
            running.reason.as_deref()
        ),
        (None, None, Some("unknown"), Some("process_alive")),
        "the retry STARTING then RUNNING with a pid: {starting:?} {running:?}"
    );
    assert_eq!(starting.last_activity_at, paced_at);
    assert_eq!(running.last_activity_at, paced_at);
    // A newer fact of the retry classifies as usual: its tool start is tool_running, its end idle
    // at the end's commit time.
    store
        .record_public(&retry.attempt_id, 1, tool_part(PublicKind::ToolStart, 0))
        .await?;
    let tooling = activity_of(&store, "developer")?;
    assert_eq!(
        tooling.state.as_deref(),
        Some("tool_running"),
        "{tooling:?}"
    );
    assert_eq!(
        tooling.last_activity_at,
        committed_at(&store, "public.tool_started")?
    );
    store
        .record_public(&retry.attempt_id, 1, tool_part(PublicKind::ToolEnd, 1))
        .await?;
    let ended = activity_of(&store, "developer")?;
    assert_eq!(ended.state.as_deref(), Some("idle"), "{ended:?}");
    assert_eq!(
        ended.last_activity_at,
        committed_at(&store, "public.tool_completed")?
    );
    Ok(())
}

/// One part of the native tool call `call-1` for `Store::record_public`: the start and the end share one
/// block, so the end closes the start.
fn tool_part(kind: PublicKind, part: u64) -> PublicPart {
    PublicPart {
        native_stream: "claude".into(),
        native_item_id: "call-1".into(),
        part,
        received_offset: part,
        block_key: "call-1".into(),
        stream: "tool".into(),
        first_offset: 0,
        kind,
        speaker: None,
        name: Some("Bash".into()),
        text: String::new(),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: kind == PublicKind::ToolEnd,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    }
}

// M4T06S3-200: the activity window is the binding's own (run, role, role_epoch), by an index
// that contains them (CR-052), and a Run-level wait older than the window's coverage is never
// applied.

/// Project p1 with Runs R1 and R2, a developer binding at `epoch` in each, R1's developer task
/// T-dev READY, and the serving generation of a fresh store.
struct Marks {
    conn: Connection,
    generation: i64,
}

impl Marks {
    fn new(dir: &tempfile::TempDir, epoch: i64) -> R<Self> {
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
             INSERT INTO runs(run_id, project_id, spec_id, state, mode, config_snapshot_json, created_at) VALUES
               ('R1', 'p1', 's1', 'RUNNING', 'BUILD', '{{}}', '2026-12-03T00:00:00Z'),
               ('R2', 'p1', 's1', 'RUNNING', 'BUILD', '{{}}', '2026-12-03T00:00:00Z');
             INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at) VALUES
               ('R1', 'developer', 'claude', {epoch}, 1, '2026-12-03T00:00:00Z'),
               ('R2', 'developer', 'claude', 1, 1, '2026-12-03T00:00:00Z');
             INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq)
               VALUES ('T-dev', 'R1', 's1', 'READY', 'developer', 1, 1);",
            sha = "a".repeat(64)
        ))?;
        let generation = conn.query_row(
            "SELECT generation FROM ui_index_generations WHERE active = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(Self { conn, generation })
    }

    /// A committed fact of `run` at `at`, indexed as the UI reducer indexes it: with the role and
    /// epoch its payload names (a Run-level fact names none).
    fn fact(
        &self,
        run: &str,
        binding: Option<(&str, i64)>,
        kind: &str,
        payload: Value,
        at: &str,
    ) -> R<i64> {
        let id: i64 =
            self.conn
                .query_row("SELECT coalesce(max(seq), 0) + 1 FROM events", [], |r| {
                    r.get(0)
                })?;
        self.conn.execute(
            "INSERT INTO events(project_id, run_id, event_id, kind, payload_json, created_at) \
             VALUES ('p1', ?1, ?2, ?3, ?4, ?5)",
            params![run, format!("e-{id}"), kind, payload.to_string(), at],
        )?;
        let seq = self.conn.last_insert_rowid();
        self.conn.execute(
            "INSERT INTO ui_event_index(generation, seq, run_id, role, role_epoch, kind) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.generation,
                seq,
                run,
                binding.map(|b| b.0),
                binding.map(|b| b.1),
                kind
            ],
        )?;
        Ok(seq)
    }

    fn message(&self, run: &str, epoch: i64, at: &str) -> R<i64> {
        self.fact(
            run,
            Some(("developer", epoch)),
            "public.message",
            json!({"run_id": run, "role": "developer", "role_epoch": epoch, "speaker": "assistant", "text": "t"}),
            at,
        )
    }

    /// H, with the serving generation covering it.
    fn h(&self) -> R<i64> {
        let h: i64 = self
            .conn
            .query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
        self.conn.execute(
            "UPDATE ui_index_generations SET indexed_through = ?1, target_watermark = ?1 WHERE generation = ?2",
            params![h, self.generation],
        )?;
        Ok(h)
    }

    /// R1's developer activity row through this module's `load`, as getRun reads it.
    fn developer(&self) -> R<crate::verification::activity_view::RoleActivity> {
        let h = self.h()?;
        let team = super::super::team::view(&self.conn, "R1", "p1", "")?;
        let ready = super::super::ui_projection::UiServingIndexStatus::Ready {
            generation: self.generation,
            indexed_through: h,
        };
        let view = load(&self.conn, "R1", h, &ready, &team)?;
        let shown = format!("{view:?}");
        view.bindings
            .into_iter()
            .find(|row| row.role == "developer")
            .ok_or_else(|| format!("no developer binding in {shown}").into())
    }
}

/// The reviewer's same-Run case: the round waits the developer at 01:00, a tool ends it at 02:00,
/// then 270 assistant messages (03:00) fill the binding's whole window. The queue mark is older
/// than the window's coverage: never applied, the binding is not queued again.
#[test]
fn m4t06s3_200_a_mark_older_than_the_window_is_not_applied_same_run() -> R {
    let dir = tempfile::tempdir()?;
    let world = Marks::new(&dir, 1)?;
    world.fact(
        "R1",
        None,
        "schedule.round",
        json!({"waited": ["T-dev"]}),
        "2026-12-03T01:00:00Z",
    )?;
    world.fact(
        "R1",
        Some(("developer", 1)),
        "public.tool_completed",
        json!({"run_id": "R1", "role": "developer", "role_epoch": 1, "block_id": "tool/1"}),
        "2026-12-03T02:00:00Z",
    )?;
    for _ in 0..270 {
        world.message("R1", 1, "2026-12-03T03:00:00Z")?;
    }
    let row = world.developer()?;
    assert_ne!(row.state.as_deref(), Some("queued"), "{row:?}");
    assert_eq!(row.last_activity_at, "2026-12-03T03:00:00Z", "{row:?}");
    Ok(())
}

/// The reviewer's cross-Run case: R1's round waits the developer at 01:00 and a tool ends it at
/// 02:00; R2's developer then writes 300 newer messages. R1's window is its own binding's: the
/// tool end classifies, idle at 02:00.
#[test]
fn m4t06s3_200_another_runs_facts_do_not_push_the_binding_out_cross_run() -> R {
    let dir = tempfile::tempdir()?;
    let world = Marks::new(&dir, 1)?;
    world.fact(
        "R1",
        None,
        "schedule.round",
        json!({"waited": ["T-dev"]}),
        "2026-12-03T01:00:00Z",
    )?;
    world.fact(
        "R1",
        Some(("developer", 1)),
        "public.tool_completed",
        json!({"run_id": "R1", "role": "developer", "role_epoch": 1, "block_id": "tool/1"}),
        "2026-12-03T02:00:00Z",
    )?;
    for _ in 0..300 {
        world.message("R2", 1, "2026-12-03T03:00:00Z")?;
    }
    let row = world.developer()?;
    assert_eq!(row.state.as_deref(), Some("idle"), "{row:?}");
    assert_eq!(row.last_activity_at, "2026-12-03T02:00:00Z", "{row:?}");
    Ok(())
}

/// The window reads the binding's own rows by `ui_events_binding_seq` (CR-052): R1's developer
/// at epoch 2 has 10 facts; R1's older epoch 1 and R2's developer grow from N to 8N rows, R2's
/// interleaved with them. The window's VM steps stay within 1.5x + 64 and its plan searches that
/// index.
#[test]
fn m4t06s3_200_the_binding_window_walks_only_its_binding() -> R {
    let mut steps = Vec::new();
    for n in [100, 800] {
        let dir = tempfile::tempdir()?;
        let world = Marks::new(&dir, 2)?;
        for _ in 0..n {
            world.message("R1", 1, "2026-12-03T01:00:00Z")?;
        }
        for k in 0..n {
            world.message("R2", 1, "2026-12-03T02:00:00Z")?;
            if k % (n / 10) == 0 {
                world.message("R1", 2, "2026-12-03T02:00:00Z")?;
            }
        }
        let h = world.h()?;
        use rusqlite::types::Value as V;
        let values = [
            V::Integer(world.generation),
            V::Text("developer".to_owned()),
            V::Integer(h),
            V::Text("R1".to_owned()),
            V::Integer(2),
        ];
        let plan = plan_of(&world.conn, ReadSql::ActivityBindingWindow.sql(), &values)?;
        assert!(
            plan.iter().any(|(_, _, l)| l.contains("INDEX ui_events_binding_seq (generation=? AND run_id=? AND role=? AND role_epoch=? AND seq<?)")),
            "N={n}: the window does not search the binding index: {plan:?}"
        );
        let mut statement = world.conn.prepare(ReadSql::ActivityBindingWindow.sql())?;
        let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
        let mut read = 0;
        while rows.next()?.is_some() {
            read += 1;
        }
        drop(rows);
        assert_eq!(read, 10, "N={n}: the binding's own facts");
        steps.push(statement.get_status(StatementStatus::VmStep));
    }
    assert!(
        steps[1] <= steps[0] * 3 / 2 + 64,
        "the window's VM steps grow with other Runs and older epochs: {steps:?}"
    );
    Ok(())
}

/// M4T06S3-303: the window is the binding's NEWEST rows. 300 assistant messages at 01:00 fill more
/// than the window, then the binding's newest fact is a tool start at 05:00: the state and
/// last_activity_at come from it (a window of the oldest 256 rows would miss it: the reviewer's MW4).
#[test]
fn m4t06s3_303_a_long_binding_is_classified_by_its_newest_fact() -> R {
    let dir = tempfile::tempdir()?;
    let world = Marks::new(&dir, 1)?;
    for _ in 0..300 {
        world.message("R1", 1, "2026-12-03T01:00:00Z")?;
    }
    world.fact(
        "R1",
        Some(("developer", 1)),
        "public.tool_started",
        json!({"run_id": "R1", "role": "developer", "role_epoch": 1, "block_id": "tool/303"}),
        "2026-12-03T05:00:00Z",
    )?;
    let row = world.developer()?;
    assert_eq!(row.state.as_deref(), Some("tool_running"), "{row:?}");
    assert_eq!(row.last_activity_at, "2026-12-03T05:00:00Z", "{row:?}");
    Ok(())
}

/// M4T06S3-403: a full window covers the binding's history from its OLDEST row, whatever order
/// the rows come back in. 300 assistant messages at 01:00, the round waits the developer at 02:00,
/// then 10 more messages at 03:00 (a message does not end a queue wait): the mark lies inside the
/// window's coverage, so the binding is queued. Taking the window's first row as its oldest only
/// holds while the SQL sorts the window ascending (the reviewer's MW6 drops the outer ORDER BY and
/// the first row is then the newest, which would drop this mark).
#[test]
fn m4t06s3_403_a_mark_inside_a_full_window_applies_whatever_the_row_order() -> R {
    let dir = tempfile::tempdir()?;
    let world = Marks::new(&dir, 1)?;
    for _ in 0..300 {
        world.message("R1", 1, "2026-12-03T01:00:00Z")?;
    }
    world.fact(
        "R1",
        None,
        "schedule.round",
        json!({"waited": ["T-dev"]}),
        "2026-12-03T02:00:00Z",
    )?;
    for _ in 0..10 {
        world.message("R1", 1, "2026-12-03T03:00:00Z")?;
    }
    let row = world.developer()?;
    assert_eq!(row.state.as_deref(), Some("queued"), "{row:?}");
    assert_eq!(row.last_activity_at, "2026-12-03T03:00:00Z", "{row:?}");
    Ok(())
}

/// M4T06S3-304: the plan check's own cases for what a LIMIT does not bound. A sort (`USE TEMP
/// B-TREE`) inside a LIMIT co-routine means the LIMIT applies after every matching row is read
/// (the reviewer's MW1, its plan as logged); an automatic index is built from a whole table; and
/// a LIMIT counts only at the subquery's own level, not inside a nested subquery. The window's
/// own plan, with the outer sort of its at most 256 rows, is admitted.
#[test]
fn m4t06s3_304_the_plan_check_refuses_a_sort_or_automatic_index_under_a_limit() {
    let row = |id: i64, parent: i64, detail: &str| (id, parent, detail.to_owned());
    let unique = |_: &str, _: &str| false;
    let mut wrong = Vec::new();
    let window = [
        row(2, 0, "CO-ROUTINE w"),
        row(
            7,
            2,
            "SEARCH ui_event_index USING COVERING INDEX ui_events_binding_seq (generation=? AND run_id=? AND role=? AND role_epoch=? AND seq<?)",
        ),
        row(36, 0, "SCAN w"),
        row(39, 0, "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)"),
        row(49, 0, "USE TEMP B-TREE FOR ORDER BY"),
    ];
    let admitted = plan_problems(
        "ActivityBindingWindow",
        ReadSql::ActivityBindingWindow.sql(),
        &window,
        &unique,
    );
    if !admitted.is_empty() {
        wrong.push(format!("the window's own plan is refused: {admitted:?}"));
    }
    let mw1_sql = "SELECT w.seq, e.kind, e.payload_json, e.created_at FROM (SELECT seq FROM ui_event_index INDEXED BY ui_events_binding_seq WHERE generation = ?1 AND run_id = ?4 AND role = ?2 AND ?5 = ?5 AND seq <= ?3 ORDER BY seq DESC LIMIT 256) w JOIN events e ON e.seq = w.seq ORDER BY w.seq";
    let mw1 = [
        row(2, 0, "CO-ROUTINE w"),
        row(
            7,
            2,
            "SEARCH ui_event_index USING COVERING INDEX ui_events_binding_seq (generation=? AND run_id=? AND role=?)",
        ),
        row(28, 2, "USE TEMP B-TREE FOR ORDER BY"),
        row(36, 0, "SCAN w"),
        row(39, 0, "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)"),
        row(49, 0, "USE TEMP B-TREE FOR ORDER BY"),
    ];
    let found = plan_problems("ActivityBindingWindow", mw1_sql, &mw1, &unique);
    if found.len() != 1 || !found[0].contains("TEMP B-TREE") {
        wrong.push(format!(
            "MW1: the sort under the LIMIT co-routine is not the one problem: {found:?}"
        ));
    }
    let automatic = [
        row(2, 0, "CO-ROUTINE w"),
        row(7, 2, "SEARCH t USING AUTOMATIC COVERING INDEX (task_id=?)"),
        row(20, 0, "SCAN w"),
    ];
    let found = plan_problems(
        "R",
        "SELECT w.seq FROM (SELECT seq FROM t WHERE task_id = ?1 ORDER BY seq DESC LIMIT 5) w",
        &automatic,
        &unique,
    );
    if found.len() != 1 || !found[0].contains("AUTOMATIC") {
        wrong.push(format!(
            "an automatic index under a LIMIT is not the one problem: {found:?}"
        ));
    }
    let nested = [
        row(2, 0, "CO-ROUTINE w"),
        row(
            5,
            2,
            "SEARCH ui_event_index USING INDEX ui4_events_role_seq (generation=? AND role=?)",
        ),
        row(20, 0, "SCAN w"),
    ];
    let found = plan_problems(
        "R",
        "SELECT w.seq FROM (SELECT seq FROM ui_event_index WHERE generation = ?1 AND role = ?2 AND seq IN (SELECT seq FROM events ORDER BY seq DESC LIMIT 5)) w",
        &nested,
        &unique,
    );
    if found.len() != 1 {
        wrong.push(format!(
            "a LIMIT of a nested subquery bounds the outer subquery: {found:?}"
        ));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// One public tool fact in the shape the drain persists (`public.rs` native part payload):
/// a start is `stream: "input"`, an output row or the completion is `stream: "output"`.
fn drain_tool(block: &str, stream: &str, part: u64, complete: bool) -> Value {
    json!({
        "block_id": block,
        "attempt_id": "a-b1",
        "run_id": "R1",
        "task_id": "T-dev",
        "role": "developer",
        "role_epoch": 1,
        "session_id": Value::Null,
        "config_revision": 1,
        "spec_id": "s1",
        "native_stream": "claude",
        "native_item_id": block,
        "received_offset": part,
        "part": part,
        "stream": stream,
        "first_offset": 0,
        "speaker": Value::Null,
        "name": "Bash",
        "activity": Value::Null,
        "model": Value::Null,
        "usage": Value::Null,
        "redacted": false,
        "complete": complete,
        "current": 1,
        "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    })
}

/// REQ-014 / BR-11 projection variant of
/// `activity_view::tests::test_014_04_a_parallel_tool_outside_a_full_window_is_not_idle`.
/// Real `BINDING_WINDOW` SQL. History, in drain event shapes: `attempt.moved` RUNNING, tool A
/// starts, tool B starts, 300 output rows of B, B completes. The window of [`WINDOW`] is full and
/// the boundary and both starts sit outside it. The attempt is RUNNING with a pid, so the binding
/// is `unknown` / `process_alive`, not `idle`.
#[test]
fn test_014_04_a_parallel_tool_outside_a_full_window_is_not_idle() -> R {
    let dir = tempfile::tempdir()?;
    let world = Marks::new(&dir, 1)?;
    world.conn.execute(
        "UPDATE tasks SET state = 'RUNNING' WHERE task_id = 'T-dev'",
        [],
    )?;
    world.conn.execute(
        "INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, pid) \
         VALUES ('a-b1', 'T-dev', 'RUNNING', 1, 1, 1, 4242)",
        [],
    )?;
    let at = "2026-12-03T04:00:00Z";
    world.fact(
        "R1",
        Some(("developer", 1)),
        "attempt.moved",
        json!({"attempt_id": "a-b1", "to": "RUNNING", "role": "developer", "role_epoch": 1}),
        at,
    )?;
    world.fact(
        "R1",
        Some(("developer", 1)),
        "public.tool_started",
        drain_tool("tool/A", "input", 0, false),
        at,
    )?;
    world.fact(
        "R1",
        Some(("developer", 1)),
        "public.tool_started",
        drain_tool("tool/B", "input", 0, false),
        at,
    )?;
    for part in 1..=300 {
        world.fact(
            "R1",
            Some(("developer", 1)),
            "public.tool_completed",
            drain_tool("tool/B", "output", part, false),
            at,
        )?;
    }
    world.fact(
        "R1",
        Some(("developer", 1)),
        "public.tool_completed",
        drain_tool("tool/B", "output", 301, true),
        at,
    )?;
    let indexed: i64 = world.conn.query_row(
        "SELECT count(*) FROM ui_event_index WHERE generation = ?1 AND run_id = 'R1' AND role = 'developer' AND role_epoch = 1",
        [world.generation],
        |row| row.get(0),
    )?;
    assert!(
        indexed > i64::try_from(WINDOW).expect("window fits") + 2,
        "the boundary and both tool starts must fall outside a full window, indexed {indexed}"
    );
    let row = world.developer()?;
    assert_eq!(
        (row.state.as_deref(), row.reason.as_deref()),
        (Some("unknown"), Some("process_alive")),
        "full window, no attempt boundary inside it, attempt running with a pid: {row:?}"
    );
    Ok(())
}

/// REQ-014 / TSB-R-100. [`WINDOW`] (the classifier's window, aliased here) and the LIMIT of
/// [`ReadSql::ActivityBindingWindow`] are one threshold. The projection treats `window.len() ==
/// WINDOW` as covered because the read cannot return more; a different LIMIT would make that flag
/// lie.
#[test]
fn test_014_04_the_binding_window_limit_is_the_classifier_window() {
    assert_eq!(WINDOW, crate::verification::activity_view::WINDOW);
    let sql = ReadSql::ActivityBindingWindow.sql();
    let limit = format!("LIMIT {WINDOW})");
    assert!(
        sql.contains(&limit),
        "ActivityBindingWindow must limit to the classifier WINDOW ({WINDOW}); sql: {sql}"
    );
}

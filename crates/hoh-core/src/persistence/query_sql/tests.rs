use super::*;
use rusqlite::{params, params_from_iter};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn registered_query_plans_use_declared_identity_and_range_searches() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects VALUES('p','/repo',0,'now');
         INSERT INTO specs VALUES('s','p',printf('%064d',0),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','BUILD','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t','r','s','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);
         INSERT INTO candidates VALUES('c','r',printf('%040d',0),printf('%040d',0),printf('%064d',0),printf('%064d',0),printf('%064d',0),'/repo','VERIFYING','now');
         INSERT INTO artifacts VALUES('art',printf('%064d',0),'object',0,'application/json');",
    )?;
    conn.execute_batch(
        "INSERT INTO ui_index_generations VALUES(1,1000,1000,1,1);
        INSERT INTO ui_iteration_ranges VALUES(1,'r',1,'iteration',0,NULL);
        INSERT INTO sessions VALUES('session','codex','qa',NULL,NULL,'fixture','{}');",
    )?;
    for i in 0..1000 {
        let id = format!("e-{i}");
        conn.execute(
            "INSERT INTO evidence VALUES(?1,'c','a','art','unit','check','PASS','product','now')",
            params![id],
        )?;
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r','evidence.recorded',?2,'now')", params![crate::ids::child_id(&id,"evidence"),serde_json::json!({"evidence_id":id}).to_string()])?;
    }
    conn.execute_batch("INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id)
        SELECT 1,seq,'r','iteration','a','qa',1,'session' FROM events;")?;
    for path in REGISTER.iter() {
        assert!(!path.purpose.is_empty() && !path.bound.is_empty());
        assert!(!path.indexes.is_empty());
        for index in path.indexes {
            assert!(path.searches.iter().any(|plan| plan.contains(index)));
        }
        for key in path.equality_keys {
            assert!(
                path.searches
                    .iter()
                    .any(|plan| plan.contains(&format!("{key}=?")))
            );
        }
        let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", path.sql))?;
        let args = vec![rusqlite::types::Value::Null; plan.parameter_count()];
        let details = plan
            .query_map(params_from_iter(args), |r| r.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;
        for expected in path.searches {
            assert!(
                details.iter().any(|line| line == expected),
                "{:?}: missing {expected}; {details:?}",
                path.id
            );
        }
        assert!(
            !details.iter().any(|line| line.contains("TEMP B-TREE")),
            "{:?}: {details:?}",
            path.id
        );
        for table in [
            "events",
            "evidence",
            "input_queue",
            "ui_event_index",
            "candidates",
            "ev",
            "e",
            "i",
        ] {
            assert!(
                !details.iter().any(|line| line == &format!("SCAN {table}")
                    || line.starts_with(&format!("SCAN {table} "))),
                "{:?}: {details:?}",
                path.id
            );
        }
    }
    Ok(())
}

fn unregistered(source: &str) -> bool {
    let compact: String = source.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains(".prepare(")
        || compact.contains(".prepare_cached(")
        || compact.contains(".query_row(\"")
        || compact.contains(".query_row(r#\"")
        || compact.contains(".query_row(conn,\"")
        || compact.contains(".query_row_optional(conn,\"")
}

#[test]
fn timeline_and_registered_helpers_have_no_inline_query_preparation() {
    let timeline = include_str!("../timeline.rs")
        .split("#[cfg(test)]")
        .next()
        .expect("production source");
    assert!(!unregistered(timeline));
    let ui = include_str!("../ui.rs");
    let status = ui
        .split("pub(super) fn status_counted")
        .nth(1)
        .expect("status")
        .split("pub(super) fn backfill")
        .next()
        .expect("end status");
    let tail = ui
        .split("pub(super) fn tail_hidden_counted")
        .nth(1)
        .expect("tail");
    assert!(!unregistered(status));
    assert!(!unregistered(tail));
    for bypass in [
        "conn.prepare (sql)",
        "conn.prepare_cached(\"SELECT 1\")",
        "conn.query_row(\"SELECT 1\", [], f)",
        "stats.query_row(conn, \"SELECT 1\", [], f)",
    ] {
        assert!(unregistered(bypass), "guard missed {bypass}");
    }
}

#[test]
fn registered_statements_cache_compilation_and_count_each_execution() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let mut cold = crate::persistence::pages::QueryStats::default();
    let value: i64 = cold.registered_row(&conn, StmtId::Watermark, [], |r| r.get(0))?;
    assert_eq!(value, 0);
    assert_eq!(cold.statements, 1);
    assert_eq!(cold.compiled_statements, 1);
    let mut warm = crate::persistence::pages::QueryStats::default();
    for _ in 0..500 {
        let _: i64 = warm.registered_row(&conn, StmtId::Watermark, [], |r| r.get(0))?;
    }
    assert_eq!(warm.statements, 500);
    assert_eq!(
        warm.compiled_statements, 0,
        "500 executions reuse the cached VM"
    );
    assert!(warm.vm_steps >= 500 * cold.vm_steps);
    Ok(())
}

#[test]
fn s5_fix3_cached_statement_work_excludes_prior_unmeasured_helpers() -> R {
    let mut measurements = Vec::new();
    for unmeasured in [false, true] {
        let conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        if unmeasured {
            for _ in 0..20 {
                assert!(!crate::persistence::ui::tail_hidden(&conn, "r", 0)?);
            }
        }
        let mut stats = crate::persistence::pages::QueryStats::default();
        let value: Option<i64> = stats.registered_row_optional(
            &conn,
            StmtId::TailKind,
            params!["r", "run.incomplete", 0],
            |r| r.get(0),
        )?;
        assert_eq!(value, None);
        measurements.push(stats);
    }
    assert_eq!(measurements[1].statements, 1);
    assert_eq!(
        measurements[1].vm_steps, measurements[0].vm_steps,
        "only this execution belongs to the page: {measurements:?}"
    );
    assert!(
        measurements[1].compiled_statements <= measurements[0].compiled_statements,
        "old automatic recompilations do not belong to this page: {measurements:?}"
    );
    Ok(())
}

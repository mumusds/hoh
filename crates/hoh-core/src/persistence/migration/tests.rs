//! AC-008-02 foundation: the locked SQL Evolution contract, using bundled SQLite.

use super::*;
use rusqlite::types::Value;
use std::collections::BTreeMap;

type R = Result<(), Box<dyn std::error::Error>>;
const V2: &str = include_str!("../../../../../contracts/sql/002_spec_drafting.sql");

// CR-044 §7.10: upgrades retain authoritative rows, retire v3 identities, and refuse old binaries.
#[test]
fn test_064_01_cr044_upgrade_001_002_003_to_004() -> R {
    for old in 1..=3 {
        let conn = populated()?;
        migrate(&conn, &MIGRATIONS[..old])?;
        if old == 3 {
            conn.execute_batch(
                "INSERT INTO ui_index_generations VALUES(7,1,1,1,1);
                INSERT INTO ui_event_index(generation,seq,run_id) VALUES(7,1,'r');",
            )?;
        }
        let before = snapshot(&conn)?;
        assert_eq!(migrate(&conn, MIGRATIONS)?, 7);
        let after = snapshot(&conn)?;
        for table in [
            "events",
            "attempts",
            "runs",
            "evidence",
            "acceptance_results",
        ] {
            assert_eq!(after[table], before[table], "{old}: {table}");
        }
        assert_eq!(
            conn.query_row("SELECT count(*) FROM ui_event_index", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        if old == 3 {
            assert_eq!(
                conn.query_row(
                    "SELECT seq FROM ui_event_index_v3 WHERE generation=7",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            assert_eq!(
                conn.query_row(
                    "SELECT access_version,active FROM ui_index_generations WHERE generation=7",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                )?,
                (3, 0)
            );
        }
        assert_eq!(conn.query_row("SELECT access_version,index_ready,active,target_watermark FROM ui_index_generations ORDER BY generation DESC LIMIT 1", [], |r| Ok((r.get::<_, i64>(0)?,r.get::<_, i64>(1)?,r.get::<_, i64>(2)?,r.get::<_, i64>(3)?)))?, (5,0,0,1));
        assert_eq!(migrate(&conn, MIGRATIONS)?, 7);
        assert_eq!(
            snapshot(&conn)?,
            after,
            "ordinary reopen must preserve generation"
        );
        assert!(matches!(
            migrate(&conn, &MIGRATIONS[..3]),
            Err(PersistError::SchemaTooNew {
                found: 7,
                supported: 3
            })
        ));
        fk_on(&conn)?;
        assert_eq!(
            conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))?,
            0
        );
    }
    Ok(())
}

#[test]
fn test_064_01_cr044_empty_database_ready_without_host() -> R {
    let conn = Connection::open_in_memory()?;
    assert_eq!(migrate(&conn, MIGRATIONS)?, 7);
    assert_eq!(conn.query_row("SELECT generation,access_version,indexed_through,target_watermark,index_ready,active FROM ui_index_generations", [], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,r.get::<_,i64>(5)?)))?, (1,5,0,0,1,1));
    Ok(())
}

#[test]
fn test_064_01_cr044_failed_004_restores_003_rows_schema_and_version() -> R {
    assert_eq!(MIGRATIONS[4].0, 5);
    let conn = populated()?;
    migrate(&conn, &MIGRATIONS[..4])?;
    let before = snapshot(&conn)?;
    // Fail after 005's rename, new structures and version update, in the real migration runner.
    let broken = format!(
        "{}\nSELECT cr044_injected_missing_function();",
        MIGRATIONS[4].1
    );
    let migrations = [
        MIGRATIONS[0],
        MIGRATIONS[1],
        MIGRATIONS[2],
        MIGRATIONS[3],
        (5, broken.as_str()),
    ];
    let err = migrate(&conn, &migrations).unwrap_err();
    assert!(
        err.to_string().contains("cr044_injected_missing_function"),
        "{err}"
    );
    assert_eq!(user_version(&conn)?, 4);
    assert_eq!(snapshot(&conn)?, before);
    fk_on(&conn)?;
    assert_eq!(migrate(&conn, MIGRATIONS)?, 7);
    Ok(())
}

// CR046I-200 (CR-046 §5.3): a populated 004 database whose v4 generation is active and ready
// upgrades to 005. Its child rows and their foreign keys stay, the v4 generation stops serving,
// a building v5 generation opens over all events and the backfill makes it ready; a 004 binary
// is refused, and a failed 005 restores the 004 rows, schema and version exactly.
#[test]
fn test_064_01_cr046_upgrade_004_with_active_ready_v4_generation_to_005() -> R {
    let mut conn = Connection::open_in_memory()?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..4])?, 4);
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r0','p','s','COMPLETED','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('r0-qa','r0','s','READY','qa',0,0);
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('r0-rv','r0','s','READY','reviewer',0,0);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c0','r0',printf('%040d',7),printf('%040d',7),printf('%064d',7),printf('%064d',7),printf('%064d',7),'/c','ACCEPTED','now');",
    )?;
    let process = crate::ids::child_id("r0", "baseline/process/1");
    for (event_id, kind, payload) in [
        (
            "r0/frozen".to_owned(),
            "candidate.frozen",
            serde_json::json!({"candidate_id":"c0","superseded":[],"source_path":"/c"}),
        ),
        (
            "r0/round".to_owned(),
            "verification.round_opened",
            serde_json::json!({"round_id":"r0/round","candidate_id":"c0","tasks":{"qa":"r0-qa","reviewer":"r0-rv"}}),
        ),
        (
            crate::ids::child_id("c0", "accepted"),
            "candidate.accepted",
            serde_json::json!({"candidate_id":"c0","join_id":"c0/join"}),
        ),
        (
            "r0/result".to_owned(),
            "run.result",
            serde_json::json!({"state":"COMPLETED"}),
        ),
        (
            crate::ids::child_id("r0", "baseline"),
            "run.baseline",
            serde_json::json!({"root":true}),
        ),
        (
            process.clone(),
            "run.baseline_process",
            serde_json::json!({"process":process}),
        ),
        (
            "r0/act".to_owned(),
            "public.activity",
            serde_json::json!({"current":true,"activity":"work","role":"qa"}),
        ),
    ] {
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r0',?2,?3,'now')",
            rusqlite::params![event_id, kind, payload.to_string()],
        )?;
    }
    let max: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    // The v4 generation serves every event, with rows in each child table that references it.
    assert_eq!(
        conn.execute(
            "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1,index_ready=1,active=1 WHERE generation=1 AND access_version=4",
            [max],
        )?,
        1
    );
    let key = crate::ids::child_id("r0", "iteration/1");
    conn.execute(
        "INSERT INTO ui_iteration_ranges(generation,run_id,number,iteration_key,start_seq,close_seq) VALUES(1,'r0',1,?1,0,NULL)",
        [&key],
    )?;
    conn.execute(
        "INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,kind,effective) SELECT 1,seq,run_id,?1,kind,1 FROM events",
        [&key],
    )?;
    conn.execute_batch(
        "INSERT INTO ui_task_heads VALUES(1,'r0-qa','r0','READY',0,0,0);
         INSERT INTO ui_task_facts VALUES(1,2,'r0-qa','r0',1,'READY',0,NULL,0,0,0);
         INSERT INTO ui_run_winner_facts VALUES(1,'r0',2,NULL);",
    )?;
    let v4 = snapshot(&conn)?;
    // A failed 005 restores the 004 database exactly.
    let broken = format!(
        "{}\nSELECT cr046i_200_injected_missing_function();",
        MIGRATIONS[4].1
    );
    let migrations = [
        MIGRATIONS[0],
        MIGRATIONS[1],
        MIGRATIONS[2],
        MIGRATIONS[3],
        (5, broken.as_str()),
    ];
    let err = migrate(&conn, &migrations).unwrap_err();
    assert!(
        err.to_string()
            .contains("cr046i_200_injected_missing_function"),
        "{err}"
    );
    assert_eq!(user_version(&conn)?, 4);
    assert_eq!(snapshot(&conn)?, v4, "a failed 005 restores 004");
    fk_on(&conn)?;
    // The real upgrade.
    assert_eq!(migrate(&conn, MIGRATIONS)?, 7);
    fk_on(&conn)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    let v5 = snapshot(&conn)?;
    for table in [
        "events",
        "ui_iteration_ranges",
        "ui_event_index",
        "ui_task_heads",
        "ui_task_facts",
        "ui_run_winner_facts",
    ] {
        assert_eq!(v5[table], v4[table], "{table} keeps its v4 rows");
    }
    let generations: Vec<(i64, i64, i64, i64, i64, i64)> = conn
        .prepare("SELECT generation,access_version,indexed_through,target_watermark,index_ready,active FROM ui_index_generations ORDER BY generation")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(
        generations,
        [(1, 4, max, max, 1, 0), (2, 5, 0, max, 0, 0)],
        "the v4 generation stops serving and a building v5 generation opens"
    );
    assert!(matches!(
        migrate(&conn, &MIGRATIONS[..4]),
        Err(PersistError::SchemaTooNew {
            found: 7,
            supported: 4
        })
    ));
    // Until the backfill finishes, getRun at H reads as rebuilding; then generation 2 serves.
    let at_h = |conn: &Connection| -> Result<ui_projection::UiProjection, PersistError> {
        conn.execute_batch("BEGIN").map_err(sqlite_error)?;
        let read = ui_projection::read_in_tx(conn, ("r0".to_owned(), "p".to_owned(), max, 0));
        conn.execute_batch("ROLLBACK").map_err(sqlite_error)?;
        read
    };
    assert!(matches!(
        at_h(&conn)?.index_status,
        ui_projection::UiServingIndexStatus::Rebuilding { .. }
    ));
    let mut ready = ui::status(&conn)?;
    for _ in 0..50 {
        ready = ui::backfill(&mut conn, &writer::Ctx::quiet())?;
        if ready.index_ready {
            break;
        }
    }
    assert!(
        ready.index_ready && ready.generation == 2 && ready.indexed_through == max,
        "{ready:?}"
    );
    let ui = at_h(&conn)?;
    assert_eq!(
        ui.index_status,
        ui_projection::UiServingIndexStatus::Ready {
            generation: 2,
            indexed_through: max
        }
    );
    let accepted: i64 = conn.query_row(
        "SELECT seq FROM events WHERE event_id=?1",
        [crate::ids::child_id("c0", "accepted")],
        |r| r.get(0),
    )?;
    assert_eq!(ui.baseline.commit, Some(format!("{:040}", 7)));
    assert_eq!(
        ui.baseline.source,
        Some(format!("run:r0/candidate:c0/seq:{accepted}"))
    );
    Ok(())
}

#[test]
fn test_008_02_existing_transaction_refusal_does_not_claim_or_perform_rollback() -> R {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "BEGIN; CREATE TABLE caller_owned(value); INSERT INTO caller_owned VALUES(7);",
    )?;
    let error = migrate(&conn, &MIGRATIONS[..2]).unwrap_err();
    assert!(
        !conn.is_autocommit(),
        "the caller still owns its transaction"
    );
    assert_eq!(
        conn.query_row("SELECT value FROM caller_owned", [], |r| r.get::<_, i64>(0))?,
        7
    );
    assert!(!error.to_string().contains("was rolled back"), "{error}");
    assert!(
        error
            .to_string()
            .contains("caller transaction was preserved")
    );
    conn.execute_batch("ROLLBACK")?;
    Ok(())
}

#[test]
fn test_008_02_post_commit_cleanup_failure_does_not_claim_rollback() -> R {
    let conn = Connection::open_in_memory()?;
    let committed = migrate(&conn, &MIGRATIONS[..2]);
    // Deterministic fault at the cleanup-result seam: a successful COMMIT cannot be undone by a failed restore.
    let error = combine_migration(
        committed,
        Err(PersistError::Pragma {
            name: "foreign_keys",
            expected: "1".into(),
            actual: "0".into(),
        }),
        2,
        "restore foreign_keys",
    )
    .unwrap_err();
    assert_eq!(user_version(&conn)?, 2);
    assert!(conn.is_autocommit());
    assert!(!error.to_string().contains("was rolled back"), "{error}");
    assert!(error.to_string().contains("restore foreign_keys"));
    Ok(())
}

fn populated() -> Result<Connection, Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    migrate(&conn, &MIGRATIONS[..1])?;
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/project','now');
        INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
        INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
        INSERT INTO iterations VALUES('i','r',1);
        INSERT INTO tasks(task_id,run_id,iteration_id,spec_id,state,revision,role,writer,created_seq,user_value,unblock_value,risk_reduction,information_gain,cost_estimate,layer,wait_rounds,first_eligible_seq,attempt_count,next_retry_at,blocked_reason)
          VALUES('t','r','i','s','READY',7,'developer',1,8,1,2,3,4,5,0,9,3,2,'later','reason');
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t0','r','s','ACCEPTED','qa',1);
        INSERT INTO task_dependencies VALUES('t','t0');
        INSERT INTO requirements VALUES('REQ-X','s','title',1,'required');
        INSERT INTO acceptance_criteria VALUES('AC-X-01','REQ-X','s','body','unit');
        INSERT INTO task_requirements VALUES('t','REQ-X','s');
        INSERT INTO sessions VALUES('session','claude','developer','native',NULL,'v','{}');
        INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','session','PREPARED',1,2,3);
        INSERT INTO leases VALUES('p','writer','a',1,'later');
        INSERT INTO effects VALUES('effect','a','OBSERVED','ref',NULL);
        INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e','r','test','{}','now');")?;
    Ok(conn)
}

type Snapshot = BTreeMap<String, (Vec<String>, Vec<Vec<Value>>)>;
fn snapshot(conn: &Connection) -> rusqlite::Result<Snapshot> {
    let names = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    names
        .into_iter()
        .map(|table| {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))?;
            let names = stmt
                .column_names()
                .map(|s| s.to_string())
                .collect::<Vec<_>>();
            let rows = stmt
                .query_map([], |r| (0..names.len()).map(|i| r.get(i)).collect())?
                .collect::<rusqlite::Result<Vec<Vec<Value>>>>()?;
            Ok((table, (names, rows)))
        })
        .collect()
}

fn fk_on(conn: &Connection) -> R {
    assert!(conn.is_autocommit());
    assert_eq!(
        conn.pragma_query_value(None, "foreign_keys", |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn test_008_02_v1_to_v2_preserves_every_original_column_and_row() -> R {
    let conn = populated()?;
    let before = snapshot(&conn)?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..2])?, 2);
    let after = snapshot(&conn)?;
    for (table, (columns, rows)) in &before {
        let (next_columns, next_rows) = &after[table];
        if table == "schema_migrations" {
            assert_eq!(&next_rows[..rows.len()], rows);
            assert_eq!(next_rows.len(), rows.len() + 1);
        } else if table == "tasks" {
            assert_eq!(&next_columns[..columns.len()], columns);
            assert_eq!(next_rows.len(), rows.len());
            for (old, new) in rows.iter().zip(next_rows) {
                assert_eq!(&new[..old.len()], old);
                assert_eq!(new.last(), Some(&Value::Text("work".into())));
            }
        } else {
            assert_eq!(before[table], after[table], "{table}");
        }
    }
    assert!(
        conn.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    assert_eq!(
        conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    for name in [
        "tasks_run_state",
        "tasks_retry",
        "tasks_spec_draft_insert",
        "tasks_spec_draft_update",
    ] {
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name=?1",
                [name],
                |r| r.get::<_, i64>(0)
            )?,
            1,
            "{name}"
        );
    }
    assert!(matches!(
        migrate(&conn, &MIGRATIONS[..1]),
        Err(PersistError::SchemaTooNew {
            found: 2,
            supported: 1
        })
    ));
    fk_on(&conn)
}

#[test]
fn test_008_02_fk_off_precedes_begin_and_on_follows_every_outcome() -> R {
    let conn = populated()?;
    let sql = "CREATE TABLE setting(x CHECK(x=0)); INSERT INTO setting SELECT foreign_keys FROM pragma_foreign_keys; PRAGMA user_version=2;";
    assert_eq!(migrate(&conn, &[MIGRATIONS[0], (2, sql)])?, 2);
    fk_on(&conn)?;
    conn.pragma_update(None, "foreign_keys", false)?;
    assert_eq!(migrate(&conn, &[MIGRATIONS[0], (2, sql)])?, 2);
    fk_on(&conn)?;
    conn.pragma_update(None, "foreign_keys", false)?;
    assert!(matches!(
        migrate(&conn, &MIGRATIONS[..1]),
        Err(PersistError::SchemaTooNew { .. })
    ));
    fk_on(&conn)
}

#[test]
fn test_008_02_mid_rebuild_and_fk_check_failures_roll_back_to_v1() -> R {
    for script in [
        V2.replace(
            "ALTER TABLE tasks_new RENAME TO tasks;",
            "INSERT INTO missing VALUES(1); ALTER TABLE tasks_new RENAME TO tasks;",
        ),
        V2.replace(
            "PRAGMA user_version = 2;",
            "INSERT INTO task_dependencies VALUES('missing','t'); PRAGMA user_version = 2;",
        ),
    ] {
        let conn = populated()?;
        let before = snapshot(&conn)?;
        let err = migrate(&conn, &[MIGRATIONS[0], (2, &script)]).unwrap_err();
        assert!(
            matches!(err, PersistError::Migration { version: 2, .. }),
            "{err}"
        );
        if script.contains("'missing','t'") {
            assert!(err.to_string().contains("foreign_key_check"), "{err}");
        }
        assert_eq!(user_version(&conn)?, 1);
        assert_eq!(snapshot(&conn)?, before);
        fk_on(&conn)?;
        assert_eq!(migrate(&conn, &[MIGRATIONS[0], (2, V2)])?, 2);
        fk_on(&conn)?;
    }
    Ok(())
}

#[test]
fn test_008_02_sql_draft_constraints_keep_historical_null() -> R {
    let conn = Connection::open_in_memory()?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..2])?, 2);
    conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','SPECIFYING','PLAN','now');")?;
    let insert = "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,kind) VALUES(?1,'r',?2,'READY','cto',?3,1,?4)";
    for (kind, writer) in [("work", 1), ("spec_draft", 0)] {
        let err = conn
            .execute(
                insert,
                rusqlite::params!["bad", Option::<String>::None, writer, kind],
            )
            .unwrap_err();
        assert!(err.to_string().contains("CHECK"), "{err}");
    }
    conn.execute(
        insert,
        rusqlite::params!["draft", Option::<String>::None, 1, "spec_draft"],
    )?;
    conn.execute_batch(
        "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
        VALUES('draft-attempt','draft','PREPARED',1,1,1);
        INSERT INTO leases VALUES('p','writer','draft-attempt',1,'later');
        INSERT INTO effects VALUES('draft-effect','draft-attempt','PREPARED',NULL,NULL);",
    )?;
    let bad_child = conn
        .execute(
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
        VALUES('orphan','missing','PREPARED',1,1,1)",
            [],
        )
        .unwrap_err();
    assert!(bad_child.to_string().contains("FOREIGN KEY"));
    assert!(
        conn.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    conn.execute_batch("INSERT INTO specs VALUES('s','p',printf('%064d',1),1); INSERT INTO specs VALUES('s2','p',printf('%064d',2),2);")?;
    let err = conn
        .execute(
            insert,
            rusqlite::params!["late", Option::<String>::None, 1, "spec_draft"],
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("project has an approved specification")
    );
    conn.execute(insert, rusqlite::params!["work", "s", 1, "work"])?;
    for sql in [
        "UPDATE tasks SET spec_id='s' WHERE task_id='draft'",
        "UPDATE tasks SET spec_id=NULL WHERE task_id='work'",
        "UPDATE tasks SET kind='spec_draft' WHERE task_id='work'",
        "UPDATE tasks SET kind='work' WHERE task_id='draft'",
    ] {
        let err = conn.execute(sql, []).unwrap_err();
        assert!(err.to_string().contains("keeps its kind"), "{sql}: {err}");
    }
    conn.execute("UPDATE tasks SET spec_id='s2' WHERE task_id='work'", [])?;
    conn.execute(
        "UPDATE tasks SET state='ACCEPTED' WHERE task_id='draft'",
        [],
    )?;
    assert_eq!(
        conn.query_row("SELECT spec_id FROM tasks WHERE task_id='draft'", [], |r| r
            .get::<_, Option<String>>(0))?,
        None
    );
    fk_on(&conn)
}

#[test]
fn test_008_02_commit_failure_and_busy_begin_restore_foreign_keys() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("migration.db");
    let writer = Connection::open(&path)?;
    writer.busy_timeout(Duration::ZERO)?;
    migrate(&writer, &MIGRATIONS[..1])?;
    let reader = Connection::open(&path)?;
    reader.execute_batch("BEGIN; SELECT * FROM tasks;")?;
    let before = snapshot(&writer)?;
    let err = migrate(&writer, &[MIGRATIONS[0], (2, V2)]).unwrap_err();
    assert!(err.to_string().contains("locked"), "{err}");
    assert_eq!(snapshot(&writer)?, before);
    fk_on(&writer)?;
    reader.execute_batch("ROLLBACK; BEGIN IMMEDIATE;")?;
    writer.pragma_update(None, "foreign_keys", false)?;
    assert!(migrate(&writer, &MIGRATIONS[..2]).is_err());
    fk_on(&writer)?;
    reader.execute_batch("ROLLBACK")?;
    assert_eq!(migrate(&writer, &MIGRATIONS[..2])?, 2);
    fk_on(&writer)
}

#[test]
fn test_008_02_waiting_opener_rereads_version_after_write_lock() -> R {
    use std::cell::RefCell;
    use std::sync::mpsc::{Receiver, Sender, channel};
    thread_local! {
        static BARRIER: RefCell<Option<(Sender<()>, Receiver<()>)>> = const { RefCell::new(None) };
    }
    fn busy(_: i32) -> bool {
        BARRIER.with(|barrier| {
            let pair = barrier.borrow_mut().take().expect("one blocked BEGIN");
            pair.0.send(()).unwrap();
            pair.1.recv_timeout(Duration::from_secs(10)).unwrap();
        });
        true
    }
    for ahead in [2, 3] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("race.db");
        let first = Connection::open(&path)?;
        migrate(&first, &MIGRATIONS[..1])?;
        first.execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE;")?;
        let (waiting, wait) = channel();
        let (release, resume) = channel();
        // Join even when the parent returns an error. Dropping a JoinHandle detaches the opener,
        // which is still blocked in its busy handler (M3T04O-100).
        std::thread::scope(|scope| -> R {
            let other = scope.spawn(move || {
                let mut second = Connection::open(path).unwrap();
                BARRIER.with(|b| *b.borrow_mut() = Some((waiting, resume)));
                second.busy_handler(Some(busy)).unwrap();
                let outcome = migrate(&second, &[MIGRATIONS[0], (2, V2)]);
                let fk: i64 = second
                    .pragma_query_value(None, "foreign_keys", |r| r.get(0))
                    .unwrap();
                (outcome, fk)
            });
            let waited = wait.recv_timeout(Duration::from_secs(10));
            let scripted = if waited.is_ok() {
                run_script(&first, V2).and_then(|_| {
                    first
                        .pragma_update(None, "user_version", ahead)
                        .map_err(|e| e.to_string())
                        .and_then(|_| {
                            first
                                .execute_batch("COMMIT; PRAGMA foreign_keys=ON;")
                                .map_err(|e| e.to_string())
                        })
                })
            } else {
                Ok(())
            };
            let _ = release.send(());
            let (outcome, fk) = other.join().expect("opener joined");
            waited?;
            scripted?;
            if ahead == 2 {
                assert_eq!(outcome?, 2);
            } else {
                assert!(
                    matches!(
                        outcome,
                        Err(PersistError::SchemaTooNew {
                            found: 3,
                            supported: 2
                        })
                    ),
                    "{outcome:?}"
                );
            }
            assert_eq!(fk, 1);
            Ok(())
        })?;
    }
    Ok(())
}

/// M3L-01: SIGKILL after migration 002 has copied `tasks` into `tasks_new`, and before it commits,
/// reopens at user_version 1 with the v1 row, then migrates to kind `work`.
#[test]
fn test_008_02_kill_during_migration_002_rolls_back_to_version_1() -> R {
    use std::os::unix::process::ExitStatusExt as _;
    if std::env::var_os("HOH_M3L01_CRASH").is_some() {
        let path = std::env::var("HOH_M3L01_CRASH_DB")?;
        let conn = Connection::open(path)?;
        let outcome = migrate(&conn, &MIGRATIONS[..2]);
        eprintln!("migration finished without a crash: {outcome:?}");
        std::process::exit(2);
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("crash.db");
    let conn = Connection::open(&path)?;
    migrate(&conn, &MIGRATIONS[..1])?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/project','now');
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','READY','developer',1);",
    )?;
    drop(conn);
    let child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "persistence::migration::tests::test_008_02_kill_during_migration_002_rolls_back_to_version_1",
            "--nocapture",
        ])
        .env("HOH_M3L01_CRASH", "1")
        .env("HOH_M3L01_CRASH_DB", &path)
        .output()?;
    assert_eq!(
        child.status.signal(),
        Some(9),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let conn = Connection::open(&path)?;
    assert_eq!(user_version(&conn)?, 1);
    assert_eq!(
        conn.query_row("SELECT task_id,state FROM tasks", [], |r| Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?
        )))?,
        ("t".to_owned(), "READY".to_owned())
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM pragma_table_info('tasks') WHERE name='kind'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0,
        "the rebuild must not be visible after the crash"
    );
    assert_eq!(
        conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    assert_eq!(migrate(&conn, &MIGRATIONS[..2])?, 2);
    assert_eq!(
        conn.query_row("SELECT kind FROM tasks WHERE task_id='t'", [], |r| r
            .get::<_, String>(0))?,
        "work"
    );
    let fk: i64 = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
    assert_eq!(fk, 1);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get::<_, i64>(0)
        })?,
        0
    );
    Ok(())
}

#[test]
fn test_013_05_migration_001_002_003_reopen_empty_indexes_and_foreign_keys() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("observability.db");
    {
        let conn = Connection::open(&path)?;
        migrate(&conn, &MIGRATIONS[..1])?;
        assert_eq!(user_version(&conn)?, 1);
        migrate(&conn, &MIGRATIONS[..2])?;
        assert_eq!(user_version(&conn)?, 2);
        assert_eq!(migrate(&conn, &MIGRATIONS[..3])?, 3);
        for table in [
            "ui_index_generations",
            "ui_iteration_ranges",
            "ui_event_index",
            "public_segments",
            "public_native_parts",
            "public_input_blocks",
        ] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
        }
        fk_on(&conn)?;
    }
    let conn = Connection::open(&path)?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..3])?, 3);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM schema_migrations", [], |r| r
            .get::<_, i64>(0))?,
        3
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    assert!(matches!(
        migrate(&conn, &MIGRATIONS[..2]),
        Err(PersistError::SchemaTooNew {
            found: 3,
            supported: 2
        })
    ));
    Ok(())
}

#[test]
fn test_013_05_kill_during_migration_003_rolls_back_to_version_2() -> R {
    use std::os::unix::process::ExitStatusExt as _;
    if std::env::var_os("HOH_M4T09_CRASH_003").is_some() {
        let path = std::env::var("HOH_M4T09_CRASH_003_DB")?;
        let conn = Connection::open(path)?;
        let outcome = migrate(&conn, MIGRATIONS);
        eprintln!("migration 003 finished without a crash: {outcome:?}");
        std::process::exit(2);
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("crash003.db");
    let conn = Connection::open(&path)?;
    migrate(&conn, &MIGRATIONS[..2])?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/project','now');
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','READY','developer',1);
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e1','r','task.started','{}','now');",
    )?;
    drop(conn);
    let child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "persistence::migration::tests::test_013_05_kill_during_migration_003_rolls_back_to_version_2",
            "--nocapture",
        ])
        .env("HOH_M4T09_CRASH_003", "1")
        .env("HOH_M4T09_CRASH_003_DB", &path)
        .output()?;
    assert_eq!(
        child.status.signal(),
        Some(9),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let conn = Connection::open(&path)?;
    assert_eq!(user_version(&conn)?, 2);
    for table in [
        "ui_index_generations",
        "ui_iteration_ranges",
        "ui_event_index",
        "public_segments",
    ] {
        let exists: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |r| r.get(0),
        )?;
        assert_eq!(exists, 0, "migration 003 table {table} must roll back");
    }
    assert_eq!(
        conn.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    assert_eq!(migrate(&conn, &MIGRATIONS[..3])?, 3);
    fk_on(&conn)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    // M4T03I2-202: the rolled-back chain then continues through 004 and CR-046's 005 (the fixture's
    // task and event survive it).
    assert_eq!(migrate(&conn, MIGRATIONS)?, 7);
    assert_eq!(user_version(&conn)?, 7);
    fk_on(&conn)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn test_011_05_segment_occurrences_reuse_artifacts_and_replay_after_upgrade() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("segments.db");
    {
        let conn = Connection::open(&path)?;
        migrate(&conn, &MIGRATIONS[..1])?;
        conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/project','now');
            INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
            INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
            INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1);
            INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);
            INSERT INTO input_queue VALUES('i1','r','STEER','developer','QUEUED','{}');
            INSERT INTO input_queue VALUES('i2','r','STEER','developer','QUEUED','{}');
            INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e','r','public.message','{}','now');
            INSERT INTO artifacts VALUES('object',printf('%064d',2),'objects/body',4,'text/plain');")?;
        assert_eq!(migrate(&conn, &MIGRATIONS[..3])?, 3);
        for (block, input, offset) in [("b1", "i1", 0), ("b2", "i2", 0), ("b1", "i1", 4)] {
            conn.execute("INSERT INTO public_segments VALUES('object','a',?1,?2,'text',?3,4,printf('%064d',2),1,1)",rusqlite::params![input,block,offset])?;
        }
        for (input, block) in [("i1", "b1"), ("i2", "b2")] {
            conn.execute(
                "INSERT INTO public_input_blocks VALUES(?1,?2,1)",
                rusqlite::params![input, block],
            )?;
        }
        conn.execute_batch(
            "INSERT INTO public_native_parts VALUES('a','stdout','native',0,'b1',0,1)",
        )?;
    }
    let conn = Connection::open(&path)?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..3])?, 3);
    assert_eq!(conn.execute("INSERT OR IGNORE INTO public_segments VALUES('object','a','i1','b1','text',0,4,printf('%064d',2),1,1)",[])?,0);
    assert_eq!(
        conn.execute(
            "INSERT OR IGNORE INTO public_native_parts VALUES('a','stdout','native',0,'b1',0,1)",
            []
        )?,
        0
    );
    assert_eq!(
        conn.execute(
            "INSERT OR IGNORE INTO public_input_blocks VALUES('i1','b1',1)",
            []
        )?,
        0
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM public_segments", [], |r| r
            .get::<_, i64>(0))?,
        3
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(DISTINCT artifact_id) FROM public_segments",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    Ok(())
}

/// CR-052: migration 6 only adds `ui_events_binding_seq` on `ui_event_index(generation, run_id,
/// role, role_epoch, seq)`. A failed 006 restores the 005 database (rows, schema, version); the real
/// one adds exactly that index, keeps every table's rows, and a 005 binary is refused afterwards.
#[test]
fn test_064_01_cr052_006_adds_the_binding_index_and_a_failed_006_restores_005() -> R {
    let conn = populated()?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..5])?, 5);
    assert_eq!(MIGRATIONS[5].0, 6);
    let indexes = |conn: &Connection| -> rusqlite::Result<Vec<String>> {
        conn.prepare(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
        )?
        .query_map([], |r| r.get(0))?
        .collect()
    };
    let (v5, v5_indexes) = (snapshot(&conn)?, indexes(&conn)?);
    let broken = format!(
        "{}\nSELECT cr052_injected_missing_function();",
        MIGRATIONS[5].1
    );
    let migrations = [
        MIGRATIONS[0],
        MIGRATIONS[1],
        MIGRATIONS[2],
        MIGRATIONS[3],
        MIGRATIONS[4],
        (6, broken.as_str()),
    ];
    let err = migrate(&conn, &migrations).unwrap_err();
    assert!(
        err.to_string().contains("cr052_injected_missing_function"),
        "{err}"
    );
    assert_eq!(user_version(&conn)?, 5);
    assert_eq!(snapshot(&conn)?, v5, "a failed 006 restores 005");
    assert_eq!(indexes(&conn)?, v5_indexes);
    fk_on(&conn)?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..6])?, 6);
    // Only schema_migrations gains its row 6; every other table keeps its rows.
    let mut v6 = snapshot(&conn)?;
    let mut rows = v6
        .remove("schema_migrations")
        .ok_or("no schema_migrations")?
        .1;
    let six = rows.pop().ok_or("no migration row")?;
    assert_eq!(six.first(), Some(&Value::Integer(6)), "{six:?}");
    let mut before = v5.clone();
    let earlier = before
        .remove("schema_migrations")
        .ok_or("no schema_migrations")?
        .1;
    assert_eq!(rows, earlier, "migrations 1..5 stay recorded");
    assert_eq!(v6, before, "006 changes no other table");
    let added: Vec<String> = indexes(&conn)?
        .into_iter()
        .filter(|sql| !v5_indexes.contains(sql))
        .collect();
    assert_eq!(
        added,
        [
            "CREATE INDEX ui_events_binding_seq ON ui_event_index(generation,run_id,role,role_epoch,seq)"
        ]
    );
    assert_eq!(migrate(&conn, &MIGRATIONS[..6])?, 6, "reopen runs nothing");
    assert!(matches!(
        migrate(&conn, &MIGRATIONS[..5]),
        Err(PersistError::SchemaTooNew {
            found: 6,
            supported: 5
        })
    ));
    fk_on(&conn)?;
    Ok(())
}

/// The schema's tables, indexes and triggers, by type and name.
fn schema_objects(conn: &Connection) -> rusqlite::Result<Vec<(String, String, Option<String>)>> {
    conn.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
}

/// CR-067: migration 8 only adds `events_kind_seq` on `events(kind, seq)`. A failed 008 restores the 007 database (rows,
/// schema, version); the real one adds exactly that index, keeps every table's rows, and a 007 binary is refused
/// afterwards.
#[test]
fn test_064_01_cr067_008_adds_the_kind_index_and_a_failed_008_restores_007() -> R {
    let Some(&(8, sql)) = MIGRATIONS.get(7) else {
        return Err("the product has no migration 8".into());
    };
    assert_eq!(
        sql,
        include_str!("../../../../../contracts/sql/008_events_kind_index.sql")
    );
    let conn = populated()?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..7])?, 7);
    let (v7, v7_objects) = (snapshot(&conn)?, schema_objects(&conn)?);
    // Inject after the index and both version writes.
    let broken = format!("{sql}\nSELECT cr067_injected_missing_function();");
    let mut migrations = MIGRATIONS[..7].to_vec();
    migrations.push((8, &broken));
    let err = migrate(&conn, &migrations).unwrap_err();
    assert!(
        err.to_string().contains("cr067_injected_missing_function"),
        "{err}"
    );
    assert_eq!(user_version(&conn)?, 7);
    assert_eq!(snapshot(&conn)?, v7, "a failed 008 restores 007");
    assert_eq!(schema_objects(&conn)?, v7_objects);
    fk_on(&conn)?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..8])?, 8);
    // Only schema_migrations gains its row 8; every other table keeps its rows.
    let mut v8 = snapshot(&conn)?;
    let mut rows = v8
        .remove("schema_migrations")
        .ok_or("no schema_migrations")?
        .1;
    let eight = rows.pop().ok_or("no migration row")?;
    assert_eq!(eight.first(), Some(&Value::Integer(8)), "{eight:?}");
    let mut before = v7.clone();
    let earlier = before
        .remove("schema_migrations")
        .ok_or("no schema_migrations")?
        .1;
    assert_eq!(rows, earlier, "migrations 1..7 stay recorded");
    assert_eq!(v8, before, "008 changes no other table");
    let v8_objects = schema_objects(&conn)?;
    let added: Vec<_> = v8_objects
        .iter()
        .filter(|object| !v7_objects.contains(object))
        .collect();
    assert_eq!(
        added,
        [&(
            "index".to_owned(),
            "events_kind_seq".to_owned(),
            Some("CREATE INDEX events_kind_seq ON events(kind,seq)".to_owned())
        )]
    );
    assert_eq!(
        v8_objects.len(),
        v7_objects.len() + 1,
        "008 drops or changes no object"
    );
    assert_eq!(migrate(&conn, &MIGRATIONS[..8])?, 8, "reopen runs nothing");
    assert!(matches!(
        migrate(&conn, &MIGRATIONS[..7]),
        Err(PersistError::SchemaTooNew {
            found: 8,
            supported: 7
        })
    ));
    fk_on(&conn)?;
    Ok(())
}

/// CR-067, migration and reopen safety: a disk without room for the index (SQLITE_FULL while 008 builds it, through
/// `max_page_count`) leaves the 007 database as it was, on this connection and reopened; with room it migrates.
#[test]
fn test_064_01_cr067_008_without_room_restores_007() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path)?;
    conn.execute_batch("PRAGMA journal_mode = WAL")?;
    assert_eq!(migrate(&conn, &MIGRATIONS[..7])?, 7);
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/project','now');
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
         INSERT INTO events(project_id,event_id,kind,payload_json,created_at)
         SELECT 'p', 'e' || i, 'adapter.item', '{}', 'now' FROM n;",
    )?;
    let (v7, v7_objects) = (snapshot(&conn)?, schema_objects(&conn)?);
    let pages: i64 = conn.pragma_query_value(None, "page_count", |r| r.get(0))?;
    conn.execute_batch(&format!("PRAGMA max_page_count = {}", pages + 2))?;
    match migrate(&conn, MIGRATIONS) {
        Err(PersistError::Migration { version: 8, detail })
            if detail.contains("database or disk is full") => {}
        other => return Err(format!("008 without room: {other:?}").into()),
    }
    fk_on(&conn)?;
    assert_eq!(user_version(&conn)?, 7);
    assert_eq!(snapshot(&conn)?, v7, "008 without room restores 007");
    assert_eq!(schema_objects(&conn)?, v7_objects);
    drop(conn);
    // The limit is the connection's, so a new one has room.
    let conn = Connection::open(&path)?;
    assert_eq!(user_version(&conn)?, 7);
    assert_eq!(snapshot(&conn)?, v7, "reopened");
    assert_eq!(schema_objects(&conn)?, v7_objects);
    assert_eq!(migrate(&conn, MIGRATIONS)?, 8);
    fk_on(&conn)?;
    Ok(())
}

/// CR-064: compare every column and the order independently of the mirror.
/// The ordering of the authority here is the insertion order before VACUUM.
fn assert_attempt_bindings(db: &Connection) -> R {
    let bindings = |sql: &str| {
        db.prepare(sql)?
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    assert_eq!(
        bindings("SELECT attempt_id,run_id,role,role_epoch FROM attempt_bindings ORDER BY seq")?,
        bindings(
            "SELECT a.attempt_id,t.run_id,t.role,a.role_epoch
             FROM attempts a JOIN tasks t ON a.task_id=t.task_id ORDER BY a.rowid"
        )?,
    );
    Ok(())
}

#[test]
fn cr064_attempt_bindings_follow_writes_and_preserve_seq_across_vacuum() -> R {
    let db = populated()?;
    migrate(&db, MIGRATIONS)?;
    fk_on(&db)?;
    db.execute_batch(
        "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at)
           VALUES('next','p','s','RUNNING','AUTO','now');
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
           VALUES ('z','t','SETTLED',1,1,1),('b','t','RUNNING',1,1,1);",
    )?;
    assert_attempt_bindings(&db)?;
    for sql in [
        "UPDATE attempts SET role_epoch=2 WHERE attempt_id='b'",
        "UPDATE attempts SET task_id='t0' WHERE attempt_id='b'",
        "UPDATE attempts SET attempt_id='renamed' WHERE attempt_id='b'",
        "UPDATE tasks SET role='reviewer' WHERE task_id='t0'",
        "UPDATE tasks SET run_id='next' WHERE task_id='t0'",
        "DELETE FROM attempts WHERE attempt_id='z'",
    ] {
        assert_eq!(db.execute(sql, [])?, 1, "{sql}");
        assert_attempt_bindings(&db)?;
    }
    let order = || {
        db.prepare("SELECT seq,attempt_id FROM attempt_bindings ORDER BY seq")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    let before = order()?;
    // A gap makes rebuilding dense sequence numbers observable.
    assert_eq!(before, [(1, "a".to_owned()), (3, "renamed".to_owned())]);
    db.execute_batch("VACUUM")?;
    assert_eq!(order()?, before);
    assert_attempt_bindings(&db)?;
    db.execute_batch("BEGIN; DELETE FROM attempts WHERE attempt_id='renamed';")?;
    assert_attempt_bindings(&db)?;
    db.execute_batch("ROLLBACK")?;
    assert_eq!(order()?, before);
    assert_attempt_bindings(&db)
}

#[test]
fn cr064_upgrade_002_through_006_backfills_attempts_in_creation_order() -> R {
    for old in 2..=6 {
        let db = populated()?;
        assert_eq!(migrate(&db, &MIGRATIONS[..old])?, old as i64);
        db.execute_batch(
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
               VALUES ('z','t0','SETTLED',1,1,1),('b','t','RUNNING',2,1,1);",
        )?;
        let before = snapshot(&db)?;
        assert_eq!(migrate(&db, MIGRATIONS)?, 7);
        fk_on(&db)?;
        assert_attempt_bindings(&db)?;
        let after = snapshot(&db)?;
        for table in ["attempts", "tasks", "events"] {
            assert_eq!(after[table], before[table], "from {old}: {table}");
        }
        assert_eq!(migrate(&db, MIGRATIONS)?, 7);
        assert_eq!(snapshot(&db)?, after, "second open from {old}");
        assert!(matches!(
            migrate(&db, &MIGRATIONS[..6]),
            Err(PersistError::SchemaTooNew {
                found: 7,
                supported: 6
            })
        ));
        assert_eq!(snapshot(&db)?, after, "v6 refusal must preserve v7");
    }
    Ok(())
}

#[test]
fn cr064_empty_database_reopens_at_007() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("empty.db");
    let db = Connection::open(&path)?;
    assert_eq!(migrate(&db, MIGRATIONS)?, 7);
    assert_attempt_bindings(&db)?;
    let empty = snapshot(&db)?;
    assert!(empty["attempt_bindings"].1.is_empty());
    assert_eq!(empty["schema_migrations"].1.len(), 7);
    drop(db);
    let reopened = Connection::open(path)?;
    assert_eq!(user_version(&reopened)?, 7);
    assert_eq!(migrate(&reopened, MIGRATIONS)?, 7);
    assert_eq!(snapshot(&reopened)?, empty);
    Ok(())
}

#[test]
fn cr064_failed_007_restores_006_and_can_retry() -> R {
    let db = populated()?;
    assert_eq!(migrate(&db, &MIGRATIONS[..6])?, 6);
    let before = snapshot(&db)?;
    let schema = || {
        db.prepare("SELECT type,name,sql FROM sqlite_master ORDER BY type,name")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    let original = schema()?;
    assert_eq!(MIGRATIONS.last().map(|m| m.0), Some(7));
    // Inject after backfill, trigger creation and both version writes.
    let broken = format!(
        "{}\nSELECT cr064_injected_missing_function();",
        MIGRATIONS[6].1
    );
    let mut migrations = MIGRATIONS[..6].to_vec();
    migrations.push((7, &broken));
    let error = migrate(&db, &migrations).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cr064_injected_missing_function"),
        "{error}"
    );
    fk_on(&db)?;
    assert_eq!(user_version(&db)?, 6);
    assert_eq!(schema()?, original);
    assert_eq!(snapshot(&db)?, before);
    assert_eq!(migrate(&db, MIGRATIONS)?, 7);
    assert_attempt_bindings(&db)
}

// AC-014-01/03 / CR-066. REPLACE fires INSERT on tasks. A second
// attempt on another task makes losing A's original position observable.
fn replace_task_role(recursive: bool) -> R {
    let db = populated()?;
    migrate(&db, MIGRATIONS)?;
    db.pragma_update(None, "recursive_triggers", recursive)?;
    fk_on(&db)?;
    db.execute(
        "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
           VALUES ('b','t0','SETTLED',2,1,1)",
        [],
    )?;
    assert_attempt_bindings(&db)?;
    let seq = || {
        db.query_row(
            "SELECT seq FROM attempt_bindings WHERE attempt_id='a'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let before = seq()?;
    db.execute(
        "REPLACE INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
           VALUES ('t','r','s','READY','reviewer',8)",
        [],
    )?;
    assert_attempt_bindings(&db)?;
    assert_eq!(seq()?, before);
    Ok(())
}

#[test]
fn cr066_replace_task_recursive_on_preserves_seq() -> R {
    replace_task_role(true)
}

#[test]
fn cr066_replace_task_recursive_off_preserves_seq() -> R {
    replace_task_role(false)
}

// AC-014-01/03. Exercise writes possible with foreign keys disabled in
// a migration. The two orphan rows must be admitted in creation order.
#[test]
fn cr066_late_task_admits_its_attempts_in_order() -> R {
    let db = populated()?;
    migrate(&db, MIGRATIONS)?;
    db.pragma_update(None, "foreign_keys", false)?;
    db.execute(
        "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
           VALUES ('z','late','SETTLED',2,1,1),('b','late','RUNNING',3,1,1)",
        [],
    )?;
    assert_attempt_bindings(&db)?;
    db.execute(
        "INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq)
           VALUES ('late','r','s','RUNNING','reviewer',9)",
        [],
    )?;
    assert_attempt_bindings(&db)
}

#[test]
fn cr066_attempt_returning_from_a_missing_task_is_readmitted() -> R {
    let db = populated()?;
    migrate(&db, MIGRATIONS)?;
    db.pragma_update(None, "foreign_keys", false)?;
    for task in ["missing", "t"] {
        assert_eq!(
            db.execute(
                "UPDATE attempts SET task_id=?1 WHERE attempt_id='a'",
                [task]
            )?,
            1
        );
        assert_attempt_bindings(&db)?;
    }
    Ok(())
}

//! Unit and fault-injection tests of the store (M2-T01).

use super::writer::{Fault, Writer};
use super::*;
use crate::lifecycle::Lifecycle;
use crate::protocol::{AllVariants, RunState, TaskState};
use serde_json::json;
use std::time::Instant;

type R = Result<(), Box<dyn std::error::Error>>;

fn db_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join(".hoh/state.db")
}

/// Options for stores opened by these tests.
fn test_options() -> Options {
    Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    }
}

/// A store whose writer has `fault` injected.
fn store_with(path: &Path, options: Options, fault: Fault) -> Result<Store, PersistError> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| PersistError::Storage(e.to_string()))?;
    let conn = Connection::open(path).map_err(sqlite_error)?;
    configure(&conn, &options, true)?;
    migrate(&conn, MIGRATIONS)?;
    let (committed, watermark) = tokio::sync::watch::channel(0);
    let writer = Writer::spawn_with(conn, &options, fault, committed)?;
    Ok(Store {
        path: path.to_path_buf(),
        options,
        writer,
        watermark,
    })
}

/// Project `p1` and run `r1` (CREATED, revision 0), written outside the store as a fixture.
fn seed(path: &Path) -> R {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-04T00:00:00Z');
         INSERT INTO runs(run_id, project_id, state, mode, created_at) VALUES ('r1', 'p1', 'CREATED', 'AUTO', '2026-11-04T00:00:00Z');",
    )?;
    Ok(())
}

fn event(id: &str) -> NewEvent {
    NewEvent {
        intent: Intent::Progress,
        project_id: "p1".to_owned(),
        event_id: id.to_owned(),
        run_id: Some("r1".to_owned()),
        kind: crate::kinds::ProducedEventKind::RunStarted,
        payload: json!({"id": id}),
    }
}

fn message(id: &str, event: usize) -> NewOutbox {
    NewOutbox {
        message_id: id.to_owned(),
        event,
        run_id: Some("r1".to_owned()),
        recipient_role: "commander".to_owned(),
        role_epoch: 1,
        payload: json!({"message": id}),
    }
}

fn cas(expected: i64, state: RunState) -> StateCas {
    StateCas {
        id: "r1".to_owned(),
        expected_revision: expected,
        change: Change::Run(state),
    }
}

/// (run state, run revision, events, outbox rows).
fn snapshot(path: &Path) -> Result<(String, i64, i64, i64), Box<dyn std::error::Error>> {
    let conn = Connection::open(path)?;
    let (state, revision) = conn.query_row(
        "SELECT state, revision FROM runs WHERE run_id = 'r1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let events = conn.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?;
    let outbox = conn.query_row("SELECT count(*) FROM outbox", [], |r| r.get(0))?;
    Ok((state, revision, events, outbox))
}

#[tokio::test]
async fn opening_creates_a_migrated_database_with_verified_settings() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    let reader = store.reader()?;
    let expected = Pragmas {
        journal_mode: "wal".to_owned(),
        foreign_keys: 1,
        busy_timeout_ms: 5000,
        synchronous: 2,
    };
    assert_eq!(reader.pragmas()?, expected);
    let (version, tables): (i64, i64) = reader.with(|c| {
        Ok((
            c.pragma_query_value(None, "user_version", |r| r.get(0))?,
            c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |r| r.get(0),
            )?,
        ))
    })?;
    assert_eq!(version, 7);
    assert!(tables >= 30, "{tables} tables");
    // CR044-108: the real Store is ready immediately, without a Host or a backfill tick.
    let status = reader.ui_index_status()?;
    assert!(status.index_ready);
    assert_eq!(
        (
            status.generation,
            status.indexed_through,
            status.target_watermark
        ),
        (1, 0, 0)
    );
    // Readers cannot write.
    let refused = reader.with(|c| c.execute("INSERT INTO schema_migrations VALUES (9, 'x')", []));
    assert!(
        matches!(&refused, Err(PersistError::Storage(m)) if m.contains("readonly")),
        "{refused:?}"
    );
    // Only the database, its WAL and wal-index are left: the self-test cleaned up.
    let mut files: Vec<String> = std::fs::read_dir(dir.path().join(".hoh"))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    files.sort();
    assert_eq!(files, ["state.db", "state.db-shm", "state.db-wal"]);
    Ok(())
}

#[tokio::test]
async fn reopening_keeps_the_schema_and_a_newer_one_is_refused() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    drop(Store::open(&path, test_options())?);
    let store = Store::open(&path, test_options())?;
    let applied: i64 = store
        .reader()?
        .with(|c| c.query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0)))?;
    assert_eq!(applied, 7, "each migration ran once");
    drop(store);
    Connection::open(&path)?.pragma_update(None, "user_version", 8)?;
    match Store::open(&path, test_options()) {
        Err(PersistError::SchemaTooNew {
            found: 8,
            supported: 7,
        }) => Ok(()),
        other => Err(format!("{other:?}").into()),
    }
}

#[tokio::test]
async fn a_failing_migration_is_rolled_back() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    std::fs::create_dir_all(path.parent().ok_or("database parent missing")?)?;
    drop(Store::open_checked(
        &path,
        test_options(),
        &MIGRATIONS[..1],
    )?);
    let broken = "BEGIN; CREATE TABLE extra(x); INSERT INTO missing VALUES (1); PRAGMA user_version = 2; COMMIT;";
    let migrations = [MIGRATIONS[0], (2, broken)];
    match Store::open_checked(&path, test_options(), &migrations) {
        Err(PersistError::Migration { version: 2, .. }) => {}
        other => return Err(format!("{other:?}").into()),
    }
    let conn = Connection::open(&path)?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let extra: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name = 'extra'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!((version, extra), (1, 0));
    // A script that runs but does not set its version is a failure too, and leaves no schema change (M2T01R-05).
    let silent = [MIGRATIONS[0], (2, "BEGIN; CREATE TABLE extra(x); COMMIT;")];
    match Store::open_checked(&path, test_options(), &silent) {
        Err(PersistError::Migration { version: 2, detail }) => {
            assert!(detail.contains("user_version is 1"), "{detail}")
        }
        other => return Err(format!("{other:?}").into()),
    }
    let schema = |path: &Path| -> Result<(i64, i64), Box<dyn std::error::Error>> {
        let conn = Connection::open(path)?;
        let version = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let extra = conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'extra'",
            [],
            |r| r.get(0),
        )?;
        Ok((version, extra))
    };
    assert_eq!(
        schema(&path)?,
        (1, 0),
        "the failed migration left schema changes"
    );
    // Comments before the script's transaction control do not hide it (M2T01R-09): each script is skipped past its
    // own BEGIN/COMMIT/END and then fails only for its missing version, leaving no schema change.
    for script in [
        "-- leading comment\nBEGIN; CREATE TABLE extra(x);",
        "CREATE TABLE extra(x); -- before commit\nCOMMIT;",
        "/* block */ BEGIN TRANSACTION; CREATE TABLE extra(x); /* before end */ END;",
    ] {
        match Store::open_checked(&path, test_options(), &[MIGRATIONS[0], (2, script)]) {
            Err(PersistError::Migration { version: 2, detail }) => {
                assert!(
                    detail.contains("user_version is 1 afterwards"),
                    "{script}: {detail}"
                )
            }
            other => return Err(format!("{script}: {other:?}").into()),
        }
        assert_eq!(schema(&path)?, (1, 0), "{script} left schema changes");
    }
    // Empty statements and a byte-order mark before transaction control do not hide it either (M2T01R-15).
    for script in [
        "CREATE TABLE extra(x); ; COMMIT;",
        "CREATE TABLE extra(x); /* c */ ; END;",
        "\u{feff}CREATE TABLE extra(x); \u{feff}COMMIT;",
    ] {
        match Store::open_checked(&path, test_options(), &[MIGRATIONS[0], (2, script)]) {
            Err(PersistError::Migration { version: 2, .. }) => {}
            other => return Err(format!("{script:?}: {other:?}").into()),
        }
        assert_eq!(schema(&path)?, (1, 0), "{script:?} left schema changes");
    }
    // A statement that ends the runner's transaction fails the migration.
    match Store::open_checked(
        &path,
        test_options(),
        &[MIGRATIONS[0], (2, "CREATE TABLE extra(x); ROLLBACK;")],
    ) {
        Err(PersistError::Migration { version: 2, detail }) => {
            assert!(detail.contains("not allowed in a migration"), "{detail}")
        }
        other => return Err(format!("{other:?}").into()),
    }
    assert_eq!(schema(&path)?, (1, 0));
    // Once fixed, the same migration applies.
    let fixed = [
        MIGRATIONS[0],
        (
            2,
            "BEGIN; CREATE TABLE extra(x); PRAGMA user_version = 2; COMMIT;",
        ),
    ];
    drop(Store::open_checked(&path, test_options(), &fixed)?);
    assert_eq!(schema(&path)?, (2, 1));
    Ok(())
}

#[test]
fn migration_statements_are_classified_by_their_keyword() -> R {
    // M2T01R-20: SQLite's read-only flag is not a statement class. BEGIN IMMEDIATE/EXCLUSIVE are not read-only but are
    // the script's own transaction control; REINDEX of a table without indexes is read-only but a legitimate step.
    let dir = tempfile::tempdir()?;
    for (version, script) in [
        (
            1,
            "BEGIN IMMEDIATE; CREATE TABLE a(x); PRAGMA user_version = 1; COMMIT;",
        ),
        (
            2,
            "BEGIN EXCLUSIVE TRANSACTION; CREATE TABLE b(x); REINDEX b; ANALYZE; PRAGMA user_version = 2; END;",
        ),
        // A byte-order mark, an empty statement or a comment before the script's own BEGIN does not hide it.
        (
            3,
            "\u{feff}BEGIN; CREATE TABLE c(x); PRAGMA user_version = 3; COMMIT;",
        ),
        (
            4,
            "; BEGIN IMMEDIATE; CREATE TABLE d(x); PRAGMA user_version = 4; ; COMMIT;",
        ),
        (
            5,
            "-- header\n/* note */ ; BEGIN; CREATE TABLE e(x); PRAGMA user_version = 5; END;",
        ),
    ] {
        let conn = Connection::open(dir.path().join(format!("ok{version}.db")))?;
        assert_eq!(migrate(&conn, &[(version, script)])?, version, "{script}");
    }
    // Statements that cannot run inside the runner's transaction, or would leave it, are refused unexecuted.
    for script in [
        "VACUUM;",
        "ATTACH 'x.db' AS x;",
        "SAVEPOINT s;",
        "RELEASE s;",
        "ROLLBACK;",
    ] {
        let conn = Connection::open(dir.path().join("refused.db"))?;
        let full = format!("CREATE TABLE c(x); {script} PRAGMA user_version = 1;");
        match migrate(&conn, &[(1, full.as_str())]) {
            Err(PersistError::Migration { version: 1, detail }) => {
                assert!(
                    detail.contains("not allowed in a migration"),
                    "{script}: {detail}"
                )
            }
            other => return Err(format!("{script}: {other:?}").into()),
        }
        let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
        assert_eq!(tables, 0, "{script} left schema changes");
    }
    Ok(())
}

#[test]
fn migration_scripts_keep_trigger_bodies_and_roll_back_a_failed_commit() -> R {
    let dir = tempfile::tempdir()?;
    let conn = Connection::open(dir.path().join("m.db"))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // A trigger's BEGIN ... END body is part of its CREATE statement, not transaction control.
    let trigger = "BEGIN; CREATE TABLE a(x); CREATE TABLE log(x); \
                   CREATE TRIGGER t AFTER INSERT ON a BEGIN INSERT INTO log VALUES (new.x); END; \
                   PRAGMA user_version = 1; COMMIT;";
    assert_eq!(migrate(&conn, &[(1, trigger)])?, 1);
    conn.execute("INSERT INTO a VALUES (7)", [])?;
    let logged: i64 = conn.query_row("SELECT x FROM log", [], |r| r.get(0))?;
    assert_eq!(logged, 7);
    // The pre-commit foreign_key_check rejects a deferred FK too (ADR-038); the transaction is rolled back.
    // A real failed COMMIT is separately exercised by migration_tests with a reader's SHARED lock.
    let deferred = "CREATE TABLE p(id INTEGER PRIMARY KEY); \
                    CREATE TABLE c(pid INTEGER REFERENCES p(id) DEFERRABLE INITIALLY DEFERRED); \
                    INSERT INTO c VALUES (1); PRAGMA user_version = 2;";
    match migrate(&conn, &[(1, trigger), (2, deferred)]) {
        Err(PersistError::Migration { version: 2, .. }) => {}
        other => return Err(format!("{other:?}").into()),
    }
    assert!(
        conn.is_autocommit(),
        "the failed migration left its transaction open"
    );
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let tables: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('p', 'c')",
        [],
        |r| r.get(0),
    )?;
    assert_eq!((version, tables), (1, 0));
    Ok(())
}

#[test]
fn a_connection_with_a_wrong_setting_is_refused() -> R {
    let dir = tempfile::tempdir()?;
    let options = test_options();
    let wal = |name: &str| -> Result<Connection, Box<dyn std::error::Error>> {
        let conn = Connection::open(dir.path().join(name))?;
        configure(&conn, &options, true)?;
        Ok(conn)
    };
    let conn = wal("fk.db")?;
    conn.pragma_update(None, "foreign_keys", false)?;
    let conn2 = wal("busy.db")?;
    conn2.busy_timeout(Duration::from_millis(100))?;
    let conn3 = wal("sync.db")?;
    conn3.pragma_update(None, "synchronous", "NORMAL")?;
    let conn4 = Connection::open(dir.path().join("delete.db"))?;
    for (conn, setting) in [
        (&conn, "foreign_keys"),
        (&conn2, "busy_timeout"),
        (&conn3, "synchronous"),
        (&conn4, "journal_mode"),
    ] {
        match verify_pragmas(conn, options.busy_timeout) {
            Err(PersistError::Pragma { name, .. }) => assert_eq!(name, setting),
            other => return Err(format!("{setting}: {other:?}").into()),
        }
    }
    verify_pragmas(&wal("ok.db")?, options.busy_timeout)?;
    Ok(())
}

#[tokio::test]
async fn state_event_and_outbox_commit_together() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let done = store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("e1"), event("e2")],
            outbox: vec![message("m1", 1)],
        })
        .await?;
    assert_eq!(done.revisions, vec![1]);
    let [s1, s2] = done.event_seqs[..] else {
        return Err(format!("{:?}", done.event_seqs).into());
    };
    assert!(s2 > s1);
    assert_eq!(snapshot(&path)?, ("DISCOVERING".to_owned(), 1, 2, 1));
    let (seq, state): (i64, String) = store.reader()?.with(|c| {
        c.query_row(
            "SELECT event_seq, state FROM outbox WHERE message_id = 'm1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    })?;
    assert_eq!((seq, state.as_str()), (s2, "PENDING"));
    // The next commit's events come after.
    let next = store
        .commit(Commit {
            cas: vec![cas(1, RunState::Specifying)],
            events: vec![event("e3")],
            outbox: vec![],
        })
        .await?;
    assert!(next.event_seqs[0] > s2);
    assert_eq!(next.revisions, vec![2]);
    Ok(())
}

#[tokio::test]
async fn any_violation_rolls_back_the_whole_commit() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    store
        .commit(Commit {
            cas: vec![],
            events: vec![event("existing")],
            outbox: vec![message("taken", 0)],
        })
        .await?;
    let before = snapshot(&path)?;
    let mut unknown_run = event("e-fk");
    unknown_run.run_id = Some("no-such-run".to_owned());
    // Every commit starts with a valid state change and event, then breaks one rule.
    let valid = || Commit {
        cas: vec![cas(0, RunState::Discovering)],
        events: vec![event("e-ok")],
        outbox: vec![],
    };
    let cases: Vec<(&str, Commit)> = vec![
        (
            // CREATED -> BLOCKED is in the table, but a blocked run needs a blocked_reason (CHECK).
            "CHECK blocked_reason",
            Commit {
                cas: vec![cas(0, RunState::Blocked)],
                ..valid()
            },
        ),
        (
            "FOREIGN KEY",
            Commit {
                events: vec![event("e-ok"), unknown_run],
                ..valid()
            },
        ),
        (
            "UNIQUE event_id",
            Commit {
                events: vec![event("e-ok"), event("existing")],
                ..valid()
            },
        ),
        (
            "UNIQUE message_id",
            Commit {
                outbox: vec![message("m-ok", 0), message("taken", 0)],
                ..valid()
            },
        ),
        (
            "outbox event index",
            Commit {
                outbox: vec![message("m-ok", 5)],
                ..valid()
            },
        ),
    ];
    for (name, commit) in cases {
        match store.commit(commit).await {
            Err(PersistError::IntegrityViolation(_)) => {}
            other => return Err(format!("{name}: {other:?}").into()),
        }
        assert_eq!(snapshot(&path)?, before, "{name} left a partial write");
    }
    match store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering), cas(7, RunState::Ready)],
            ..valid()
        })
        .await
    {
        Err(
            e @ PersistError::StaleRevision {
                expected: 7,
                actual: Some(1),
                ..
            },
        ) => {
            assert_eq!(e.rejection(), Some(RejectionReason::StaleRevision));
        }
        other => return Err(format!("stale revision: {other:?}").into()),
    }
    assert_eq!(
        snapshot(&path)?,
        before,
        "the stale commit left a partial write"
    );
    // The store still works afterwards.
    store.commit(valid()).await?;
    Ok(())
}

/// (state, revision, resume_state) of run r1.
fn run_row(path: &Path) -> Result<(String, i64, Option<String>), Box<dyn std::error::Error>> {
    Ok(Connection::open(path)?.query_row(
        "SELECT state, revision, resume_state FROM runs WHERE run_id = 'r1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

#[tokio::test]
async fn an_illegal_transition_is_refused_and_writes_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let before = snapshot(&path)?;
    for to in [RunState::Running, RunState::Completed, RunState::Paused] {
        match store
            .commit(Commit {
                cas: vec![cas(0, to)],
                events: vec![event("e-illegal")],
                outbox: vec![message("m-illegal", 0)],
            })
            .await
        {
            Err(e @ PersistError::IllegalTransition { .. }) => {
                assert_eq!(e.rejection(), Some(RejectionReason::IllegalTransition));
                assert!(
                    e.to_string()
                        .contains(&format!("CREATED -> {}", to.as_str())),
                    "{e}"
                );
            }
            other => return Err(format!("CREATED -> {to:?}: {other:?}").into()),
        }
        assert_eq!(snapshot(&path)?, before, "CREATED -> {to:?} left a write");
    }
    // A legal change in the same commit as an illegal one is rolled back with it.
    let mixed = Commit {
        cas: vec![cas(0, RunState::Discovering), cas(1, RunState::Completed)],
        events: vec![event("e-mixed")],
        outbox: vec![],
    };
    assert!(matches!(
        store.commit(mixed).await,
        Err(PersistError::IllegalTransition { .. })
    ));
    assert_eq!(snapshot(&path)?, before);
    // Tasks are checked against their own machine at the production writer sink. The public Store
    // boundary now refuses all Task CAS; these assertions exercise the internal machine, not seeding.
    Connection::open(&path)?.execute_batch(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES ('t1', 'r1', 's1', 'READY', 'developer', 1);",
    )?;
    let task = |to| StateCas {
        id: "t1".to_owned(),
        expected_revision: 0,
        change: Change::Task(to),
    };
    for to in [TaskState::Running, TaskState::Accepted] {
        let Err(PersistError::IllegalTransition {
            entity: Entity::Task,
            ..
        }) = store
            .writer
            .commit(Commit {
                cas: vec![task(to)],
                events: vec![event("e-task")],
                outbox: vec![],
            })
            .await
        else {
            return Err(format!("READY -> {to:?} was not refused").into());
        };
    }
    assert_eq!(snapshot(&path)?, before);
    let done = store
        .writer
        .commit(Commit {
            cas: vec![task(TaskState::Leased)],
            events: vec![event("e-task")],
            outbox: vec![],
        })
        .await?;
    assert_eq!(done.revisions, vec![1]);
    Ok(())
}

#[tokio::test]
async fn every_legal_run_edge_is_written_and_every_illegal_one_refused() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let conn = Connection::open(&path)?;
    for &from in RunState::ALL {
        for &to in RunState::ALL {
            // Place r1 in `from`, with a resume_state that admits a resume to `to` when `to` is a working state.
            let resume = (!crate::lifecycle::is_working(from) && crate::lifecycle::is_working(to))
                .then_some(to.as_str());
            let blocked = (from == RunState::Blocked).then_some("BLOCKED_AUTH");
            conn.execute(
                "UPDATE runs SET state = ?1, revision = 0, resume_state = ?2, blocked_reason = ?3 WHERE run_id = 'r1'",
                rusqlite::params![from.as_str(), resume, blocked],
            )?;
            // Revision 0 again: the run.result of an earlier pair, named by its revision (docs/adr/ADR-031.md decision
            // 3), goes with the state it was placed in.
            conn.execute("DELETE FROM ui_event_index WHERE seq IN (SELECT seq FROM events WHERE run_id = 'r1' AND kind = 'run.result')", [])?;
            conn.execute(
                "DELETE FROM events WHERE run_id = 'r1' AND kind = 'run.result'",
                [],
            )?;
            let result = store
                .commit(Commit {
                    cas: vec![cas(0, to)],
                    ..Commit::default()
                })
                .await;
            let legal = crate::lifecycle::check(from, to).is_ok();
            let working = crate::lifecycle::is_working(to);
            match (legal, to, result) {
                (true, _, Ok(done)) => {
                    assert_eq!(done.revisions, vec![1]);
                    // Blockers are facts that no move clears (M2T02R-02).
                    let reason: Option<String> = conn.query_row(
                        "SELECT blocked_reason FROM runs WHERE run_id = 'r1'",
                        [],
                        |r| r.get(0),
                    )?;
                    assert_eq!(reason.as_deref(), blocked, "{from:?} -> {to:?}");
                }
                // A blocked run needs its reason, which this commit does not carry (ADR-011 §2).
                (true, RunState::Blocked, Err(PersistError::IntegrityViolation(_))) => {}
                // A blocked run does not work again while its blockers are recorded.
                (true, _, Err(PersistError::IllegalTransition { why, .. }))
                    if from == RunState::Blocked && working && why.contains("blockers") => {}
                (false, _, Err(PersistError::IllegalTransition { .. })) => {}
                (_, _, other) => return Err(format!("{from:?} -> {to:?}: {other:?}").into()),
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_run_is_unblocked_only_from_blocked_with_every_claim_released() -> R {
    // docs/adr/ADR-025.md decision 5: the blocking mechanism's own move clears the set with the state, and only once
    // every claim is released (this commit's releases counted); not from another state, not to a suspended one.
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        "UPDATE runs SET state = 'BLOCKED', resume_state = 'RUNNING', blocked_reason = 'BLOCKED_AUTH',
         blocked_reasons_json = '[\"BLOCKED_AUTH\"]' WHERE run_id = 'r1';
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'claim-1', 'r1', 'run.blocker_claimed', '{\"reason\": \"BLOCKED_AUTH\", \"source\": \"pace\"}',
            '2026-11-07T00:00:00Z');",
    )?;
    let unblock = |to, events: Vec<NewEvent>| {
        store.commit(Commit {
            cas: vec![StateCas {
                id: "r1".to_owned(),
                expected_revision: 0,
                change: Change::Unblock(to),
            }],
            events,
            ..Commit::default()
        })
    };
    let release = || NewEvent {
        intent: Intent::Progress,
        project_id: "p1".to_owned(),
        event_id: "release-1".to_owned(),
        run_id: Some("r1".to_owned()),
        kind: crate::kinds::ProducedEventKind::RunBlockerReleased,
        payload: serde_json::json!({"reason": "BLOCKED_AUTH", "source": "pace"}),
    };
    match unblock(RunState::Running, Vec::new()).await {
        Err(PersistError::IllegalTransition { why, .. }) => {
            assert!(why.contains("claims are open"), "{why}")
        }
        other => return Err(format!("unblocked with a claim open: {other:?}").into()),
    }
    assert!(
        matches!(
            unblock(RunState::Paused, vec![release()]).await,
            Err(PersistError::IllegalTransition { .. })
        ),
        "only to a working state"
    );
    unblock(RunState::Running, vec![release()]).await?;
    assert_eq!(run_row(&path)?, ("RUNNING".to_owned(), 1, None));
    let set: (Option<String>, String) = conn.query_row(
        "SELECT blocked_reason, blocked_reasons_json FROM runs WHERE run_id = 'r1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(set, (None, "[]".to_owned()));
    assert!(
        matches!(
            store
                .commit(Commit {
                    cas: vec![StateCas {
                        id: "r1".to_owned(),
                        expected_revision: 1,
                        change: Change::Unblock(RunState::Running),
                    }],
                    ..Commit::default()
                })
                .await,
            Err(PersistError::IllegalTransition { .. })
        ),
        "a RUNNING run is not unblocked"
    );
    Ok(())
}

#[tokio::test]
async fn blockers_survive_a_pause_and_hold_back_work() -> R {
    // M2T02R-02: a run BLOCKED on BLOCKED_AUTH that is paused and resumed stays blocked; it works again only once
    // its blockers are removed (by the blocking mechanism; here by hand).
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        "UPDATE runs SET state = 'BLOCKED', resume_state = 'RUNNING', blocked_reason = 'BLOCKED_AUTH',
         blocked_reasons_json = '[\"BLOCKED_AUTH\"]' WHERE run_id = 'r1'",
    )?;
    let step = |revision, to| {
        store.commit(Commit {
            cas: vec![cas(revision, to)],
            ..Commit::default()
        })
    };
    step(0, RunState::PauseRequested).await?;
    step(1, RunState::Paused).await?;
    let blockers = |conn: &Connection| -> rusqlite::Result<(Option<String>, String)> {
        conn.query_row(
            "SELECT blocked_reason, blocked_reasons_json FROM runs WHERE run_id = 'r1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    };
    assert_eq!(
        blockers(&conn)?,
        (
            Some("BLOCKED_AUTH".to_owned()),
            "[\"BLOCKED_AUTH\"]".to_owned()
        )
    );
    match step(2, RunState::Running).await {
        Err(PersistError::IllegalTransition { why, .. }) => {
            assert!(why.contains("blockers"), "{why}")
        }
        other => return Err(format!("PAUSED -> RUNNING with blockers: {other:?}").into()),
    }
    step(2, RunState::Blocked).await?;
    assert_eq!(
        run_row(&path)?,
        ("BLOCKED".to_owned(), 3, Some("RUNNING".to_owned()))
    );
    conn.execute_batch(
        "UPDATE runs SET blocked_reason = NULL, blocked_reasons_json = '[]', state = 'PAUSED' WHERE run_id = 'r1'",
    )?;
    step(3, RunState::Running).await?;
    assert_eq!(run_row(&path)?, ("RUNNING".to_owned(), 4, None));
    // The blocker set is judged by its JSON content: any empty array is empty, anything but an array is blocked.
    for (json, resumes) in [
        ("[ ]", true),
        ("[\n]", true),
        ("{}", false),
        ("[\"BLOCKED_AUTH\"]", false),
    ] {
        conn.execute(
            "UPDATE runs SET state = 'PAUSED', revision = 0, resume_state = 'RUNNING', blocked_reason = NULL, \
             blocked_reasons_json = ?1 WHERE run_id = 'r1'",
            [json],
        )?;
        let result = step(0, RunState::Running).await;
        assert_eq!(result.is_ok(), resumes, "{json:?}: {result:?}");
    }
    // Tasks likewise: a blocked task with a recorded reason becomes ready only once the reason is removed.
    // Exercise the existing internal writer sink so the blocker/transition assertions stay independent
    // of the public Store's blanket Task CAS refusal (CR-044 P09).
    conn.execute_batch(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq, blocked_reason)
           VALUES ('t1', 'r1', 's1', 'BLOCKED', 'developer', 1, 'BLOCKED_AUTH');",
    )?;
    let task = |to| StateCas {
        id: "t1".to_owned(),
        expected_revision: 0,
        change: Change::Task(to),
    };
    for to in [TaskState::Ready, TaskState::Pending] {
        let Err(PersistError::IllegalTransition { .. }) = store
            .writer
            .commit(Commit {
                cas: vec![task(to)],
                ..Commit::default()
            })
            .await
        else {
            return Err(format!("blocked task -> {to:?} was not refused").into());
        };
    }
    store
        .writer
        .commit(Commit {
            cas: vec![task(TaskState::Cancelled)],
            ..Commit::default()
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_suspended_run_resumes_only_to_its_saved_state() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let step = |revision, to| {
        store.commit(Commit {
            cas: vec![cas(revision, to)],
            ..Commit::default()
        })
    };
    for (revision, to) in [
        (0, RunState::Discovering),
        (1, RunState::WaitingExternal),
        (2, RunState::PauseRequested),
        (3, RunState::Paused),
    ] {
        step(revision, to).await?;
        assert_eq!(run_row(&path)?.0, to.as_str());
    }
    // Entered from DISCOVERING; kept through the other suspended states.
    assert_eq!(run_row(&path)?.2.as_deref(), Some("DISCOVERING"));
    for wrong in [RunState::Running, RunState::Created, RunState::Verifying] {
        match step(4, wrong).await {
            Err(PersistError::IllegalTransition { .. }) => {}
            other => return Err(format!("PAUSED -> {wrong:?}: {other:?}").into()),
        }
    }
    step(4, RunState::Discovering).await?;
    assert_eq!(run_row(&path)?, ("DISCOVERING".to_owned(), 5, None));
    step(5, RunState::Incomplete).await?;
    assert_eq!(run_row(&path)?.2.as_deref(), Some("DISCOVERING"));
    // Stopped INCOMPLETE (its run.result published), the run is moved by its command only (docs/adr/ADR-031.md's record,
    // review round 2, M2T13R-100): a writer's move to FAILED is Held, the run as it was.
    assert!(matches!(
        step(6, RunState::Failed).await,
        Err(PersistError::Held { .. })
    ));
    assert_eq!(
        run_row(&path)?,
        ("INCOMPLETE".to_owned(), 6, Some("DISCOVERING".to_owned()))
    );
    // A run that reaches a terminal state keeps no resume_state: r2, its resume_state kept through WAITING_EXTERNAL.
    Connection::open(&path)?.execute_batch(
        "INSERT INTO runs(run_id, project_id, state, mode, created_at) VALUES ('r2', 'p1', 'CREATED', 'AUTO', '2026-11-04T00:00:00Z');",
    )?;
    let r2 = |expected, to| {
        store.commit(Commit {
            cas: vec![StateCas {
                id: "r2".to_owned(),
                expected_revision: expected,
                change: Change::Run(to),
            }],
            ..Commit::default()
        })
    };
    let row = |run: &str| -> Result<(String, i64, Option<String>), Box<dyn std::error::Error>> {
        Ok(Connection::open(&path)?.query_row(
            "SELECT state, revision, resume_state FROM runs WHERE run_id = ?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    };
    r2(0, RunState::Discovering).await?;
    r2(1, RunState::WaitingExternal).await?;
    assert_eq!(row("r2")?.2.as_deref(), Some("DISCOVERING"));
    r2(2, RunState::Failed).await?;
    assert_eq!(row("r2")?, ("FAILED".to_owned(), 3, None));
    Ok(())
}

#[tokio::test]
async fn a_revision_only_change_keeps_the_state() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let touch = |expected| StateCas {
        id: "r1".to_owned(),
        expected_revision: expected,
        change: Change::Touch(Entity::Run),
    };
    let done = store
        .commit(Commit {
            cas: vec![touch(0)],
            ..Commit::default()
        })
        .await?;
    assert_eq!(done.revisions, vec![1]);
    assert_eq!(run_row(&path)?, ("CREATED".to_owned(), 1, None));
    assert!(matches!(
        store
            .commit(Commit {
                cas: vec![touch(0)],
                ..Commit::default()
            })
            .await,
        Err(PersistError::StaleRevision {
            expected: 0,
            actual: Some(1),
            ..
        })
    ));
    Ok(())
}

#[tokio::test]
async fn a_locked_database_is_busy_and_changes_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let options = Options {
        busy_timeout: Duration::from_millis(300),
        ..test_options()
    };
    let store = Store::open(&path, options)?;
    seed(&path)?;
    let before = snapshot(&path)?;
    let external = Connection::open(&path)?;
    external.execute_batch("BEGIN IMMEDIATE")?;
    let started = Instant::now();
    let result = store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("e1")],
            outbox: vec![],
        })
        .await;
    let waited = started.elapsed();
    match &result {
        Err(e @ PersistError::Busy(_)) => {
            assert!(e.retryable());
            assert_eq!(e.error_code(), Some(ErrorCode::DbBusy));
        }
        other => return Err(format!("{other:?}").into()),
    }
    assert!(
        waited >= Duration::from_millis(300) && waited < Duration::from_secs(3),
        "{waited:?}"
    );
    external.execute_batch("ROLLBACK")?;
    assert_eq!(snapshot(&path)?, before);
    store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("e1")],
            outbox: vec![],
        })
        .await?;
    Ok(())
}

/// DC-FLK14b (AC-062-01): a write queued behind another that is waiting for an outside lock answers DB_BUSY one busy
/// timeout after it was submitted, not one busy timeout after the write ahead of it gave up; nothing changes and the
/// writer's busy_timeout PRAGMA stays the configured one.
#[tokio::test]
async fn test_062_01_a_queued_write_is_busy_one_timeout_after_its_submission() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let busy = Duration::from_millis(2000);
    let store = std::sync::Arc::new(Store::open(
        &path,
        Options {
            busy_timeout: busy,
            ..test_options()
        },
    )?);
    seed(&path)?;
    let before = snapshot(&path)?;
    let external = Connection::open(&path)?;
    external.execute_batch("BEGIN IMMEDIATE")?;
    let ahead = tokio::spawn({
        let store = store.clone();
        async move {
            store
                .commit(Commit {
                    cas: vec![],
                    events: vec![event("ahead")],
                    outbox: vec![],
                })
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(1000)).await; // the writer took `ahead`, which waits for the lock
    let started = Instant::now();
    let queued = store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("e1")],
            outbox: vec![],
        })
        .await;
    let waited = started.elapsed();
    assert!(
        matches!(&queued, Err(e @ PersistError::Busy(_)) if e.retryable()),
        "{queued:?}"
    );
    assert!(
        waited >= busy && waited < busy + Duration::from_millis(500),
        "DB_BUSY {waited:?} after it was submitted"
    );
    assert!(matches!(ahead.await?, Err(PersistError::Busy(_))));
    external.execute_batch("ROLLBACK")?;
    assert_eq!(snapshot(&path)?, before);
    assert_eq!(store.writer_pragmas().await?.busy_timeout_ms, 2000);
    store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("e1")],
            outbox: vec![],
        })
        .await?;
    Ok(())
}

/// M3F-001 (DC-FLK14b addendum): a write that records work already done is made again after its `DB_BUSY`, as a new
/// request, and commits once the outside lock goes; held longer, its `DB_BUSY` comes once LASTING_BUSY_TIMEOUTS busy
/// timeouts have passed since its first, and nothing was written.
#[tokio::test]
async fn test_062_01_a_lasting_write_outlasts_an_outside_lock_for_two_more_busy_timeouts() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let busy = Duration::from_millis(300);
    let store = Store::open(
        &path,
        Options {
            busy_timeout: busy,
            ..test_options()
        },
    )?;
    seed(&path)?;
    let before = snapshot(&path)?;
    let commit = || {
        store.commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("e1")],
            outbox: vec![],
        })
    };
    // Held until the write's first DB_BUSY, released by the test there: the write's next request commits.
    let external = std::sync::Mutex::new(Some(Connection::open(&path)?));
    if let Some(c) = external.lock().map_err(|e| e.to_string())?.as_ref() {
        c.execute_batch("BEGIN IMMEDIATE")?;
    }
    let retries = std::sync::atomic::AtomicU32::new(0);
    let started = Instant::now();
    store
        .lasting(commit, || {
            retries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(c) = external.lock().ok().and_then(|mut c| c.take()) {
                let _ = c.execute_batch("ROLLBACK");
            }
        })
        .await?;
    assert!(started.elapsed() >= busy, "{:?}", started.elapsed());
    assert_eq!(retries.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_ne!(snapshot(&path)?, before);
    // Never released: DB_BUSY LASTING_BUSY_TIMEOUTS busy timeouts after the first, one busy timeout after submission.
    let after = snapshot(&path)?;
    let external = Connection::open(&path)?;
    external.execute_batch("BEGIN IMMEDIATE")?;
    let started = Instant::now();
    let first = std::sync::Mutex::new(None);
    let held_attempts = std::sync::atomic::AtomicU32::new(0);
    let held_retries = std::sync::atomic::AtomicU32::new(0);
    let held = store
        .lasting(
            || {
                held_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                store.commit(Commit {
                    cas: vec![],
                    events: vec![event("e2")],
                    outbox: vec![],
                })
            },
            || {
                held_retries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Ok(mut first) = first.lock() {
                    first.get_or_insert_with(Instant::now);
                }
            },
        )
        .await;
    let (waited, first) = (
        started.elapsed(),
        first.lock().map_err(|e| e.to_string())?.ok_or("no retry")?,
    );
    assert!(
        matches!(&held, Err(e @ PersistError::Busy(_)) if e.retryable()),
        "{held:?}"
    );
    assert_eq!(
        held_retries.load(std::sync::atomic::Ordering::SeqCst),
        LASTING_BUSY_TIMEOUTS,
        "M3F-200: lasting must retry exactly LASTING_BUSY_TIMEOUTS times"
    );
    assert_eq!(
        held_attempts.load(std::sync::atomic::Ordering::SeqCst),
        LASTING_BUSY_TIMEOUTS + 1,
        "M3F-200: lasting must attempt initial write plus LASTING_BUSY_TIMEOUTS retries"
    );
    let lasted = first.duration_since(started);
    assert!(lasted >= busy, "first DB_BUSY after {lasted:?}");
    assert!(
        waited >= lasted + busy * LASTING_BUSY_TIMEOUTS
            && waited <= lasted + busy * (LASTING_BUSY_TIMEOUTS + 1) + Duration::from_millis(500),
        "DB_BUSY {waited:?} after it was submitted, its first after {lasted:?}"
    );
    external.execute_batch("ROLLBACK")?;
    assert_eq!(snapshot(&path)?, after);
    Ok(())
}

#[tokio::test]
async fn a_full_queue_holds_callers_back_and_loses_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let options = Options {
        busy_timeout: Duration::from_millis(200),
        queue: 1,
        ..test_options()
    };
    let store = std::sync::Arc::new(store_with(
        &path,
        options,
        Fault::Stall(Duration::from_millis(800)),
    )?);
    seed(&path)?;
    let only_event = |id: &str| Commit {
        cas: vec![],
        events: vec![event(id)],
        outbox: vec![],
    };
    let first = tokio::spawn({
        let store = store.clone();
        let c = only_event("first");
        async move { store.commit(c).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await; // the writer took `first` and stalls
    let second = tokio::spawn({
        let store = store.clone();
        let c = only_event("second");
        async move { store.commit(c).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await; // `second` fills the queue
    let started = Instant::now();
    let third = store.commit(only_event("third")).await;
    assert!(
        matches!(&third, Err(e @ PersistError::Busy(_)) if e.retryable()),
        "{third:?}"
    );
    assert!(started.elapsed() >= Duration::from_millis(200));
    first.await??;
    second.await??;
    let ids: Vec<String> = store.reader()?.with(|c| {
        let mut stmt = c.prepare("SELECT event_id FROM events ORDER BY seq")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    })?;
    assert_eq!(
        ids,
        ["first", "second"],
        "every accepted commit is stored, the refused one is not"
    );
    Ok(())
}

const CRASH_DB: &str = "HOH_TEST_CRASH_DB";

#[tokio::test]
async fn a_crash_inside_a_transaction_leaves_no_partial_commit() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    drop(Store::open(&path, test_options())?);
    seed(&path)?;
    let before = snapshot(&path)?;
    // The child is this test binary running only `crash_child`, which aborts inside the transaction.
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "persistence::tests::crash_child",
            "--exact",
            "--ignored",
            "--test-threads=1",
        ])
        .env(CRASH_DB, &path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(
        status.signal(),
        Some(6),
        "the child should have aborted: {status:?}"
    );
    assert_eq!(snapshot(&path)?, before);
    let check: String =
        Connection::open(&path)?.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    assert_eq!(check, "ok");
    // A store opened afterwards commits normally.
    let store = Store::open(&path, test_options())?;
    store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("after")],
            outbox: vec![message("m-after", 0)],
        })
        .await?;
    assert_eq!(snapshot(&path)?, ("DISCOVERING".to_owned(), 1, 1, 1));
    Ok(())
}

/// Helper process for the crash test; does nothing unless started by it.
#[tokio::test]
#[ignore = "helper process of a_crash_inside_a_transaction_leaves_no_partial_commit"]
async fn crash_child() -> R {
    let Some(path) = std::env::var_os(CRASH_DB) else {
        return Ok(());
    };
    let store = store_with(Path::new(&path), test_options(), Fault::AbortAfterEvents)?;
    let _ = store
        .commit(Commit {
            cas: vec![cas(0, RunState::Discovering)],
            events: vec![event("lost-1"), event("lost-2")],
            outbox: vec![message("lost", 0)],
        })
        .await;
    Err("the writer should have aborted the process".into())
}

#[test]
fn links_and_parent_components_are_resolved_before_the_location_check() -> R {
    // M2T01R-01: the check must look at where the database really goes, not at the path as written.
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    std::fs::create_dir_all(root.join("local"))?;
    std::fs::create_dir_all(root.join("network"))?;
    let mountinfo = format!(
        "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:50 / {} rw,relatime - nfs4 server:/export rw\n",
        root.join("network").display()
    );
    // A dangling link for the database file itself, and a linked directory.
    std::os::unix::fs::symlink(root.join("network/state.db"), root.join("local/state.db"))?;
    std::os::unix::fs::symlink("../network", root.join("local/linked"))?;
    for path in [
        root.join("local/state.db"),
        root.join("local/linked/.hoh/state.db"),
        root.join("local/missing/../../network/state.db"),
    ] {
        match Store::open_with_mountinfo(&path, test_options(), &mountinfo) {
            Err(PersistError::OnNetworkFs { fstype, .. }) => {
                assert_eq!(fstype, "nfs4", "{}", path.display())
            }
            other => return Err(format!("{}: {other:?}", path.display()).into()),
        }
    }
    let created: Vec<_> = std::fs::read_dir(root.join("network"))?.collect();
    assert!(
        created.is_empty(),
        "files were created on the network mount: {created:?}"
    );
    assert!(!root.join("local/missing").exists());
    // The same kind of link to local storage is followed: the database is created at the link's target.
    std::fs::remove_file(root.join("local/state.db"))?;
    std::fs::create_dir_all(root.join("elsewhere"))?;
    std::os::unix::fs::symlink(root.join("elsewhere/state.db"), root.join("local/state.db"))?;
    let store =
        Store::open_with_mountinfo(&root.join("local/state.db"), test_options(), &mountinfo)?;
    assert_eq!(store.path(), root.join("elsewhere/state.db"));
    assert!(root.join("elsewhere/state.db").exists());
    Ok(())
}

#[test]
fn a_path_swapped_after_the_check_is_refused() -> R {
    // M2T01R-08: between the location check and the open, the checked file or its directory is replaced by a link to
    // a network mount. Nothing may be opened or created there.
    for swap in ["file", "directory"] {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        std::fs::create_dir_all(root.join("local"))?;
        std::fs::create_dir_all(root.join("network"))?;
        let mountinfo = format!(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:50 / {} rw,relatime - nfs4 server:/export rw\n",
            root.join("network").display()
        );
        let swap_in = || {
            let replaced = match swap {
                "file" => std::os::unix::fs::symlink(
                    root.join("network/state.db"),
                    root.join("local/state.db"),
                ),
                _ => std::fs::rename(root.join("local"), root.join("moved")).and_then(|()| {
                    std::os::unix::fs::symlink(root.join("network"), root.join("local"))
                }),
            };
            assert!(replaced.is_ok(), "{swap}: {replaced:?}");
        };
        let opened = Store::open_inner(
            &root.join("local/state.db"),
            test_options(),
            &mountinfo,
            MIGRATIONS,
            &swap_in,
        );
        match (swap, &opened) {
            // A link in place of the directory is caught before the self-test touches it.
            ("directory", Err(PersistError::Storage(m))) => {
                assert!(m.contains("changed while it was being checked"), "{m}")
            }
            ("file", Err(_)) => {}
            _ => return Err(format!("{swap}: {opened:?}").into()),
        }
        let created: Vec<_> = std::fs::read_dir(root.join("network"))?.collect();
        assert!(
            created.is_empty(),
            "{swap}: files were created on the network mount: {created:?}"
        );
    }
    Ok(())
}

#[test]
fn a_database_on_a_network_file_system_is_refused_before_any_file_exists() -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mountinfo = format!(
        "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:50 / {} rw,relatime - nfs4 server:/export rw\n",
        root.display()
    );
    let path = root.join("project/.hoh/state.db");
    match Store::open_with_mountinfo(&path, test_options(), &mountinfo) {
        Err(e @ PersistError::OnNetworkFs { .. }) => {
            assert_eq!(e.error_code(), Some(ErrorCode::DbOnNetworkFs));
            assert!(e.to_string().contains("DB_ON_NETWORK_FS"), "{e}");
        }
        other => return Err(format!("{other:?}").into()),
    }
    assert!(!root.join("project").exists(), "nothing may be created");
    Ok(())
}

/// The values of `CHECK(state IN (...))` in the CREATE TABLE statement of `table`.
fn state_check(sql: &str, table: &str) -> Result<Vec<String>, String> {
    let start = sql
        .find(&format!("CREATE TABLE {table}("))
        .ok_or(format!("no table {table}"))?;
    let statement = &sql[start..start + sql[start..].find(");").ok_or("unterminated")?];
    let open = "CHECK(state IN (";
    let list = &statement[statement
        .find(open)
        .ok_or(format!("{table}: no state CHECK"))?
        + open.len()..];
    let list = &list[..list.find(')').ok_or("unterminated list")?];
    Ok(list
        .split(',')
        .map(|v| v.trim().trim_matches('\'').to_owned())
        .collect())
}

fn names<S: Lifecycle>() -> Vec<String> {
    S::ALL.iter().map(|s| s.as_str().to_owned()).collect()
}

/// The values of `CHECK(<column> IN (...))` in the CREATE TABLE statement of `table`.
fn column_check(sql: &str, table: &str, column: &str) -> Result<Vec<String>, String> {
    let start = sql
        .find(&format!("CREATE TABLE {table}("))
        .ok_or(format!("no table {table}"))?;
    let statement = &sql[start..start + sql[start..].find(");").ok_or("unterminated")?];
    let open = format!("CHECK({column} IN (");
    let list = &statement[statement
        .find(&open)
        .ok_or(format!("{table}: no {column} CHECK"))?
        + open.len()..];
    let list = &list[..list.find(')').ok_or("unterminated list")?];
    Ok(list
        .split(',')
        .map(|v| v.trim().trim_matches('\'').to_owned())
        .collect())
}

#[test]
fn test_036_01_state_sets_equal_the_sql_check_enumerations() -> R {
    // The script the store migrates with, i.e. contracts/sql/001_initial.sql.
    let (_, sql) = MIGRATIONS[0];
    assert_eq!(
        state_check(MIGRATIONS[1].1, "tasks_new")?,
        state_check(sql, "tasks")?
    );
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    for (table, table_names, count) in [
        ("runs", names::<RunState>(), 15),
        ("tasks", names::<TaskState>(), 9),
        ("attempts", names::<crate::lifecycle::AttemptState>(), 7),
        ("input_queue", names::<crate::lifecycle::InputState>(), 4),
    ] {
        let sql_names = state_check(sql, table)?;
        assert_eq!(sql_names.len(), count, "{table}: {sql_names:?}");
        assert_eq!(
            sorted(sql_names),
            sorted(table_names),
            "{table}: SQL CHECK and transition table differ"
        );
    }
    // Migration 002's kind CHECK, both directions against TaskKind (M3L-02).
    let kind_sql = column_check(MIGRATIONS[1].1, "tasks_new", "kind")?;
    let kind_rust: Vec<String> = crate::decision::TaskKind::ALL
        .iter()
        .map(|kind| kind.as_str().to_owned())
        .collect();
    assert_eq!(
        sorted(kind_sql),
        sorted(kind_rust),
        "tasks.kind: SQL CHECK and TaskKind differ"
    );
    Ok(())
}

#[test]
fn allowed_values_are_read_from_the_schema() {
    let runs = allowed_values("runs", "state").expect("runs.state");
    assert_eq!(runs.len(), 15);
    assert_eq!(
        (runs[0].as_str(), runs[14].as_str()),
        ("CREATED", "COMPLETED")
    );
    assert_eq!(
        allowed_values("runs", "mode"),
        Some(vec![
            "PLAN".to_owned(),
            "BUILD".to_owned(),
            "AUTO".to_owned()
        ])
    );
    assert_eq!(allowed_values("tasks", "state").map(|v| v.len()), Some(9));
    assert_eq!(allowed_values("runs", "no_such_column"), None);
    assert_eq!(allowed_values("no_such_table", "state"), None);
}

/// `scratch_task` gives an empty scratch database (`hoh doctor --live`) a project, spec, RUNNING run and LEASED task
/// to hang attempts on, and is refused, writing nothing, wherever a run exists: it never stands in for the command
/// path of a real project.
#[tokio::test]
async fn a_scratch_task_is_only_for_an_empty_database() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&db_in(&dir), test_options())?;
    store.scratch_task("p1", "/repo", "R", "T1").await?;
    store
        .create_attempt(NewAttempt {
            attempt_id: "A1".to_owned(),
            task_id: "T1".to_owned(),
            session_id: None,
            role_epoch: 1,
            host_epoch: 1,
            config_revision: 0,
            agent: Some("claude".to_owned()),
        })
        .await?;
    let reader = store.reader()?;
    let states: (String, String, i64) = reader.with(|c| {
        Ok((
            c.query_row("SELECT state FROM runs WHERE run_id = 'R'", [], |r| {
                r.get(0)
            })?,
            c.query_row("SELECT state FROM tasks WHERE task_id = 'T1'", [], |r| {
                r.get(0)
            })?,
            c.query_row("SELECT count(*) FROM attempts", [], |r| r.get(0))?,
        ))
    })?;
    assert_eq!(states, ("RUNNING".to_owned(), "LEASED".to_owned(), 1));
    let again = store.scratch_task("p2", "/other", "R2", "T2").await;
    assert!(
        matches!(again, Err(PersistError::NotScratch(_))),
        "{again:?}"
    );
    let counts: (i64, i64, i64) = reader.with(|c| {
        Ok((
            c.query_row("SELECT count(*) FROM projects", [], |r| r.get(0))?,
            c.query_row("SELECT count(*) FROM runs", [], |r| r.get(0))?,
            c.query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))?,
        ))
    })?;
    assert_eq!(counts, (1, 1, 1), "nothing written by the refused call");
    Ok(())
}

/// A PauseRun for `r1` with key `key` and payload hash `hash`.
fn pause(key: &str, hash: &str, expected: i64) -> SubmitCommand {
    SubmitCommand {
        command_id: format!("c-{key}-{hash}"),
        idempotency_key: key.to_owned(),
        kind: "PauseRun".to_owned(),
        run_id: "r1".to_owned(),
        expected_revision: expected,
        payload: json!({"reason": "test"}),
        payload_sha256: hash.repeat(64),
        target: RunTarget::To(RunState::PauseRequested),
        event: event(&format!("e-{key}-{hash}")),
        outbox: Some(message(&format!("m-{key}-{hash}"), 0)),
    }
}

/// (commands, events, outbox) row counts.
fn command_rows(store: &Store) -> Result<(i64, i64, i64), PersistError> {
    store.reader()?.with(|c| {
        c.query_row(
            "SELECT (SELECT count(*) FROM commands), (SELECT count(*) FROM events), (SELECT count(*) FROM outbox)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    })
}

/// The same key and payload apply once and replay the stored result byte for byte; another payload under the key is
/// KEY_REUSE and writes nothing (REQ-022, REQ-041).
#[tokio::test]
async fn a_command_applies_once_per_key_and_another_payload_is_key_reuse() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let first = store.submit_command(pause("k", "a", 0)).await?;
    let CommandOutcome::Accepted {
        result_json,
        revision,
        ..
    } = &first
    else {
        return Err(format!("{first:?}").into());
    };
    assert_eq!(*revision, 1);
    let body: serde_json::Value = serde_json::from_str(result_json)?;
    assert_eq!(
        body,
        json!({"command_id": "c-k-a", "run_id": "r1", "revision": 1, "status": "ACCEPTED"})
    );
    let again = store.submit_command(pause("k", "a", 0)).await?;
    assert_eq!(
        again,
        CommandOutcome::Replayed {
            result_json: result_json.clone()
        }
    );
    let reuse = store.submit_command(pause("k", "b", 1)).await;
    assert!(
        matches!(&reuse, Err(PersistError::KeyReuse(key)) if key == "k"),
        "{reuse:?}"
    );
    assert_eq!(
        reuse.err().and_then(|e| e.rejection()),
        Some(crate::protocol::RejectionReason::KeyReuse)
    );
    assert_eq!(command_rows(&store)?, (1, 1, 1));
    assert_eq!(snapshot(&path)?.0, "PAUSE_REQUESTED");
    Ok(())
}

/// A commit that fails as a full disk would is retryable DB_FULL and leaves nothing: no command, event or outbox row,
/// the run unchanged, the watermark where it was; the same command then applies (REQ-036, CR-006).
#[tokio::test]
async fn a_failed_commit_is_retryable_and_leaves_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let full = Arc::new(FullDisk(std::sync::atomic::AtomicBool::new(true)));
    let options = Options {
        faults: full.clone(),
        ..test_options()
    };
    let store = Store::open(&path, options)?;
    seed(&path)?;
    let watermark = store.watermark();
    let before = *watermark.borrow();
    let failed = store.submit_command(pause("k", "a", 0)).await;
    let error = failed.err().ok_or("the commit did not fail")?;
    assert!(matches!(error, PersistError::Full(_)), "{error:?}");
    assert!(error.retryable());
    assert_eq!(error.error_code(), Some(crate::protocol::ErrorCode::DbFull));
    assert_eq!(command_rows(&store)?, (0, 0, 0));
    assert_eq!(snapshot(&path)?.0, "CREATED");
    assert_eq!(*watermark.borrow(), before);
    full.0.store(false, std::sync::atomic::Ordering::SeqCst);
    let applied = store.submit_command(pause("k", "a", 0)).await?;
    assert!(
        matches!(applied, CommandOutcome::Accepted { revision: 1, .. }),
        "{applied:?}"
    );
    assert_eq!(command_rows(&store)?, (1, 1, 1));
    Ok(())
}

/// The watermark moves to the event's seq only once its transaction has committed (REQ-036).
#[tokio::test]
async fn the_watermark_follows_committed_events() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let mut watermark = store.watermark();
    assert_eq!(*watermark.borrow_and_update(), 0);
    let CommandOutcome::Accepted { event_seq, .. } =
        store.submit_command(pause("k", "a", 0)).await?
    else {
        return Err("not applied".into());
    };
    tokio::time::timeout(Duration::from_secs(5), watermark.changed()).await??;
    assert_eq!(*watermark.borrow(), event_seq);
    let reader = store.reader()?;
    assert_eq!(reader.max_seq()?, event_seq);
    let events = reader.events_after(0, 10)?;
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].seq, events[0].kind.as_str()),
        (event_seq, "run.started")
    );
    let (run, seen) = reader.snapshot("r1")?.ok_or("no run")?;
    assert_eq!(
        (run.state.as_str(), run.revision, seen),
        ("PAUSE_REQUESTED", 1, event_seq)
    );
    assert!(reader.snapshot("missing")?.is_none());
    assert!(reader.refuses_writes());
    Ok(())
}

/// Each host start checks the database and takes the next host epoch of its project, made on the first start
/// (REQ-041).
#[tokio::test]
async fn each_host_start_takes_the_next_epoch() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    let first = store.begin_host("p-new", "/somewhere").await?;
    assert_eq!(
        first,
        HostStart {
            project_id: "p-new".to_owned(),
            host_epoch: 1
        }
    );
    // A later start keeps the project made first, whatever id it proposes.
    let second = store.begin_host("p-other", "/somewhere").await?;
    assert_eq!(
        second,
        HostStart {
            project_id: "p-new".to_owned(),
            host_epoch: 2
        }
    );
    let pragmas = store.writer_pragmas().await?;
    assert_eq!(pragmas, store.reader()?.pragmas()?);
    Ok(())
}

/// A disk that is full while its flag is set: the test's fault hook (the product's does nothing, CR-006).
#[derive(Debug)]
struct FullDisk(std::sync::atomic::AtomicBool);

impl FaultHooks for FullDisk {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err(sqlite_error(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
                Some("injected".to_owned()),
            )))
        } else {
            Ok(())
        }
    }
}

/// SQLITE_FULL is DB_FULL and retryable, as the host answers it (CR-006).
#[test]
fn a_full_disk_is_db_full_and_retryable() {
    let full = sqlite_error(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
        None,
    ));
    assert!(matches!(full, PersistError::Full(_)), "{full:?}");
    assert!(full.retryable());
    assert_eq!(full.error_code(), Some(crate::protocol::ErrorCode::DbFull));
}

/// What a store keeps is dropped only after the writer ended, so after every queued write: a commit held in its hook
/// keeps it while it waits, and the writer ends only once it is done (ADR-016 decision 12).
#[tokio::test]
async fn what_the_writer_keeps_goes_after_the_last_write() -> R {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    #[derive(Debug)]
    struct Held(Arc<AtomicBool>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    #[derive(Debug)]
    struct Latched(std::sync::Mutex<(mpsc::Sender<()>, mpsc::Receiver<()>)>);
    impl FaultHooks for Latched {
        fn before_commit(&self) -> Result<(), PersistError> {
            let latch = self
                .0
                .lock()
                .map_err(|_| PersistError::Storage("latch".to_owned()))?;
            let _ = latch.0.send(());
            let _ = latch.1.recv();
            Ok(())
        }
    }
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Arc::new(Store::open(
        &path,
        Options {
            faults: Arc::new(Latched(std::sync::Mutex::new((entered_tx, release_rx)))),
            ..test_options()
        },
    )?);
    seed(&path)?;
    let dropped = Arc::new(AtomicBool::new(false));
    store
        .keep_until_closed(Box::new(Held(dropped.clone())))
        .await?;
    let ended = store.writer_ended();
    let writer = store.clone();
    let command = tokio::spawn(async move { writer.submit_command(pause("k", "a", 0)).await });
    drop(store);
    // Waited for off the runtime's thread, so the command's task can reach the writer.
    tokio::task::spawn_blocking(move || entered.recv_timeout(Duration::from_secs(5))).await??;
    // The commit waits in its hook; the command's task holds the last handle.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !dropped.load(Ordering::SeqCst),
        "kept item dropped while a write was pending"
    );
    release.send(())?;
    assert!(matches!(command.await??, CommandOutcome::Accepted { .. }));
    assert!(
        tokio::time::timeout(Duration::from_secs(5), ended).await?,
        "a writer that finished read as failed"
    );
    assert!(dropped.load(Ordering::SeqCst));
    let (state, revision, events, outbox) = snapshot(&path)?;
    assert_eq!(
        (state.as_str(), revision, events, outbox),
        ("PAUSE_REQUESTED", 1, 1, 1)
    );
    Ok(())
}

#[tokio::test]
async fn a_write_of_a_host_whose_epoch_moved_on_changes_nothing() -> R {
    // REQ-041 failure mode 4, ADR-019 decision 2: host A began at epoch 1, host B on the same database at 2; A's next
    // write is an IntegrityViolation and changes 0 rows, B's goes on.
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let old = Store::open(&path, test_options())?;
    seed(&path)?;
    let first = old.begin_host("p1", "/repo").await?;
    let new = Store::open(&path, test_options())?;
    let second = new.begin_host("p1", "/repo").await?;
    assert_eq!(
        (first.host_epoch + 1, &second.project_id),
        (second.host_epoch, &first.project_id)
    );
    let refused = old
        .commit(Commit {
            events: vec![event("old")],
            ..Commit::default()
        })
        .await
        .expect_err("fenced");
    assert!(
        matches!(&refused, PersistError::IntegrityViolation(m) if m.contains("0 rows")),
        "{refused:?}"
    );
    new.commit(Commit {
        events: vec![event("new")],
        ..Commit::default()
    })
    .await?;
    let conn = Connection::open(&path)?;
    let ids: Vec<String> = conn
        .prepare("SELECT event_id FROM events ORDER BY seq")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(ids, ["new"]);
    Ok(())
}

#[tokio::test]
async fn a_store_whose_host_never_began_is_not_fenced() -> R {
    // ADR-019 decision 2: only a store that began a host is fenced (a scratch store, a test store).
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    let other = Store::open(&path, test_options())?;
    other.begin_host("p1", "/repo").await?;
    store
        .commit(Commit {
            events: vec![event("free")],
            ..Commit::default()
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn an_attempt_left_unfinished_is_disposed_of_again_with_events_of_its_own() -> R {
    // ADR-019 decision 5: a redelivered (or unreaped) attempt is still unfinished at the next start; its second
    // disposition must not collide with the first's event ids.
    use crate::reconcile::{Disposition, Process};
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES ('t1', 'r1', 's1', 'LEASED', 'developer', 1);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES ('a1', 't1', 'PREPARED', 1, 1, 1);",
    )?;
    for _ in 0..2 {
        let rows = store
            .reconcile_scan("p1", std::time::SystemTime::now())
            .await?;
        assert_eq!(rows.len(), 1);
        store
            .reconcile_apply(
                rows[0].clone(),
                Disposition::Redeliver,
                Process::NotStarted,
                "reconcile",
                std::time::SystemTime::now(),
                0,
            )
            .await?;
    }
    let conn = Connection::open(&path)?;
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind = 'reconcile.attempt'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(n, 2);
    Ok(())
}

#[tokio::test]
async fn a_renewal_extends_only_leases_that_are_still_unexpired() -> R {
    // REQ-041 (renewed every 30 s for 120 s), ADR-019 decision 7: an expired lease is the runner's to settle, never
    // revived by a renewal.
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES
           ('t1', 'r1', 's1', 'RUNNING', 'developer', 1), ('t2', 'r1', 's1', 'RUNNING', 'developer', 2);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
           ('a1', 't1', 'RUNNING', 1, 1, 1), ('a2', 't2', 'RUNNING', 1, 1, 1);
         INSERT INTO leases(project_id, kind, attempt_id, epoch, expires_at) VALUES
           ('p1', 'reader-1', 'a1', 1, '2026-11-07T00:02:00Z'), ('p1', 'reader-2', 'a2', 1, '2026-11-07T00:00:30Z');",
    )?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:01:00Z").ok_or("a time")?;
    let renewed = store
        .renew_leases(vec!["a1".to_owned(), "a2".to_owned()], now)
        .await?;
    assert_eq!(renewed, 1);
    let conn = Connection::open(&path)?;
    let leases: Vec<(String, String)> = conn
        .prepare("SELECT attempt_id, expires_at FROM leases ORDER BY attempt_id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert_eq!(
        leases,
        [
            ("a1".to_owned(), "2026-11-07T00:03:00Z".to_owned()),
            ("a2".to_owned(), "2026-11-07T00:00:30Z".to_owned())
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_cancel_overtakes_the_writes_queued_before_it() -> R {
    // REQ-043 behaviour 3 (docs/adr/ADR-021.md decision 8a): a CancelRun goes through the writer's priority lane. With
    // the writer busy (each request stalls) and three writes queued, the cancel is written right after the one in
    // progress, before them.
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let options = Options {
        queue: 8,
        ..test_options()
    };
    let store = std::sync::Arc::new(store_with(
        &path,
        options,
        Fault::Stall(Duration::from_millis(300)),
    )?);
    seed(&path)?;
    let only_event = |id: &str| Commit {
        cas: vec![],
        events: vec![event(id)],
        outbox: vec![],
    };
    let mut writes = Vec::new();
    for id in ["first", "b", "c", "d"] {
        let (store, commit) = (store.clone(), only_event(id));
        writes.push(tokio::spawn(async move { store.commit(commit).await }));
        // `first` is taken and stalls; the others queue behind it in order.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let cancel = SubmitCommand {
        kind: "CancelRun".to_owned(),
        target: RunTarget::To(RunState::CancelRequested),
        event: event("cancel"),
        ..pause("cancel", "c", 0)
    };
    let accepted = store.submit_command(cancel).await?;
    assert!(
        matches!(accepted, CommandOutcome::Accepted { .. }),
        "{accepted:?}"
    );
    for write in writes {
        write.await??;
    }
    let order: Vec<String> = store.reader()?.with(|c| {
        let mut stmt = c.prepare("SELECT event_id FROM events ORDER BY seq")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    })?;
    assert_eq!(order, ["first", "cancel", "b", "c", "d"]);
    Ok(())
}

/// An inactivity watchdog's event is written only while its attempt runs and no cancel has begun, neither of its own
/// nor of its run (docs/adr/ADR-022.md decision 19 items 6 and 11, WD-01, WD-52): a look taken before the attempt
/// ended, or before a cancel, records nothing after.
#[tokio::test]
async fn a_watchdog_event_is_recorded_only_while_its_attempt_runs_with_no_cancel_begun() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id, repo_path, host_epoch, created_at) VALUES ('p1', '/repo', 1, '2026-11-04T00:00:00Z');
         INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES
           ('r1', 'p1', 's1', 'RUNNING', 'AUTO', '2026-11-04T00:00:00Z'),
           ('r2', 'p1', 's1', 'CANCEL_REQUESTED', 'AUTO', '2026-11-04T00:00:00Z');
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq) VALUES
           ('t1', 'r1', 's1', 'RUNNING', 1, 'developer', 1), ('t2', 'r1', 's1', 'RUNNING', 1, 'developer', 2),
           ('t3', 'r1', 's1', 'READY', 1, 'developer', 3), ('t4', 'r2', 's1', 'RUNNING', 1, 'developer', 4);
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, cancel_requested) VALUES
           ('a1', 't1', 'RUNNING', 1, 1, 1, 0), ('a2', 't2', 'RUNNING', 1, 1, 1, 1),
           ('a3', 't3', 'SETTLED', 1, 1, 1, 0), ('a4', 't4', 'RUNNING', 1, 1, 1, 0);",
    )?;
    let watched = |attempt: &str, run: &str| NewEvent {
        intent: Intent::Progress,
        project_id: "p1".to_owned(),
        event_id: format!("{attempt}/watchdog/1/inactive"),
        run_id: Some(run.to_owned()),
        kind: crate::kinds::ProducedEventKind::AttemptInactive,
        payload: json!({"attempt_id": attempt}),
    };
    let mut recorded = Vec::new();
    for (attempt, run) in [("a1", "r1"), ("a2", "r1"), ("a3", "r1"), ("a4", "r2")] {
        recorded.push((
            attempt,
            store.runner_watched(attempt, watched(attempt, run)).await?,
        ));
    }
    assert_eq!(
        recorded,
        [("a1", true), ("a2", false), ("a3", false), ("a4", false)]
    );
    let written: Vec<String> = store.reader()?.with(|c| {
        c.prepare("SELECT event_id FROM events WHERE kind = 'attempt.inactive' ORDER BY seq")?
            .query_map([], |r| r.get(0))?
            .collect()
    })?;
    assert_eq!(written, ["a1/watchdog/1/inactive"]);
    Ok(())
}

#[test]
fn a_commit_that_failed_writing_is_db_full_only_when_the_stores_directory_has_no_room()
-> Result<(), Box<dyn std::error::Error>> {
    // docs/09 fault matrix item 7 (ADR-016's note, round 3): a commit's write, fsync, truncate or -shm growth that
    // failed is judged by the room seen in the store's directory, here a directory with room: a storage error naming
    // the I/O and SQLite's extended code; SQLITE_FULL stays DB_FULL and a lock stays DB_BUSY, unprobed; the probe
    // leaves nothing.
    use rusqlite::ffi;
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("state.db");
    let failed = |code: i32, text: &str| {
        rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some(text.to_owned()))
    };
    match commit_error(failed(ffi::SQLITE_IOERR_FSYNC, "disk I/O error"), Some(&db)) {
        PersistError::Storage(detail) => assert_eq!(
            detail,
            "disk I/O error (an fsync failed, SQLite extended code 1034); not for want of room: the store's \
             directory took a 64 KiB write and fsync"
        ),
        other => return Err(format!("{other:?}").into()),
    }
    match commit_error(failed(ffi::SQLITE_IOERR_WRITE, "disk I/O error"), None) {
        PersistError::Storage(detail) => assert_eq!(
            detail,
            "disk I/O error (a write failed, SQLite extended code 778)"
        ),
        other => return Err(format!("{other:?}").into()),
    }
    assert!(matches!(
        commit_error(
            failed(ffi::SQLITE_FULL, "database or disk is full"),
            Some(&db)
        ),
        PersistError::Full(_)
    ));
    assert!(matches!(
        commit_error(failed(ffi::SQLITE_BUSY, "database is locked"), Some(&db)),
        PersistError::Busy(_)
    ));
    match commit_error(failed(ffi::SQLITE_IOERR_READ, "disk I/O error"), Some(&db)) {
        PersistError::Storage(detail) => assert_eq!(detail, "disk I/O error"),
        other => return Err(format!("{other:?}").into()),
    }
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "the probe left a file"
    );
    Ok(())
}

/// Seed the question that a fixture's manually blocked task is waiting for; never used by product code.
pub(super) fn seed_task_question(path: &Path, task: &str) -> R {
    let conn = Connection::open(path)?;
    conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) SELECT r.project_id,?1,t.run_id,'need_decision',json_object('task_id',t.task_id,'reason','retries_exhausted'),'2026-11-07T00:00:00Z' FROM tasks t JOIN runs r USING(run_id) WHERE t.task_id=?2", rusqlite::params![format!("fixture-question/{task}"),task])?;
    Ok(())
}

#[tokio::test]
async fn test_013_05_writer_attributes_interleaved_runs_and_close_to_stable_round() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    {
        let conn = Connection::open(&path)?;
        // Prepare the adopted structures independently of the migration-runner test.
        if user_version(&conn)? < 3 {
            conn.execute_batch(include_str!(
                "../../../../contracts/sql/003_ui_observability.sql"
            ))?;
        }
        conn.execute_batch("INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r2','p1','CREATED','AUTO','now');")?;
    }
    let mut closed = event("close-1");
    closed.kind = crate::kinds::ProducedEventKind::IterationCompleted;
    closed.payload = json!({"iteration":1});
    let mut other = event("other");
    other.run_id = Some("r2".into());
    let mut project = event("project");
    project.run_id = None;
    project.payload = json!({"run_id":"r1"});
    let done = store
        .commit(Commit {
            events: vec![event("open"), other, closed, event("next"), project],
            ..Default::default()
        })
        .await?;
    let indexed: Vec<(i64, Option<String>, Option<String>)> = store.reader()?.with(|c| {
        c.prepare("SELECT seq,run_id,iteration_key FROM ui_event_index ORDER BY seq")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    })?;
    let i1 = crate::ids::child_id("r1", "iteration/1");
    assert_eq!(
        indexed,
        vec![
            (done.event_seqs[0], Some("r1".into()), Some(i1.clone())),
            (
                done.event_seqs[1],
                Some("r2".into()),
                Some(crate::ids::child_id("r2", "iteration/1"))
            ),
            (done.event_seqs[2], Some("r1".into()), Some(i1)),
            (
                done.event_seqs[3],
                Some("r1".into()),
                Some(crate::ids::child_id("r1", "iteration/2"))
            ),
            (done.event_seqs[4], None, None),
        ]
    );
    assert_eq!(
        store
            .reader()?
            .with(|c| c.query_row("SELECT count(*) FROM iterations", [], |r| r
                .get::<_, i64>(0)))?,
        0,
        "UI attribution must not manufacture engineering closes"
    );
    Ok(())
}

#[tokio::test]
async fn test_013_05_invalid_close_preserves_authoritative_event_but_refuses_complete_index() -> R {
    let dir = tempfile::tempdir()?;
    let path = db_in(&dir);
    let store = Store::open(&path, test_options())?;
    seed(&path)?;
    store
        .commit(Commit {
            events: vec![event("first")],
            ..Default::default()
        })
        .await?;
    let mut bad = event("missing-close-one");
    bad.kind = crate::kinds::ProducedEventKind::IterationCompleted;
    bad.payload = json!({"iteration":2});
    let result = store
        .commit(Commit {
            events: vec![bad],
            ..Default::default()
        })
        .await;
    assert!(
        result.is_ok(),
        "a broken derived index must not roll back engineering facts: {result:?}"
    );
    assert!(!store.reader()?.ui_index_status()?.index_ready);
    assert!(
        store
            .reader()?
            .events("r1")?
            .iter()
            .any(|(k, p)| k == "iteration.completed" && p["iteration"] == 2)
    );
    assert!(matches!(
        store
            .reader()?
            .ui_identities("r1", store.reader()?.max_seq()?),
        Err(PersistError::Busy(_))
    ));
    Ok(())
}

/// CR-044 §7: separate nonempty authority-index migration component, never C5 evidence.
#[tokio::test]
#[ignore = "explicit migration cost component; 20,000 synthetic authority rows"]
async fn cr044_nonempty_evidence_first_open_component() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-s5-migration-cost-")
        .tempdir()?;
    let path = db_in(&dir);
    std::fs::create_dir_all(path.parent().expect("fixture parent"))?;
    let conn = Connection::open(&path)?;
    configure(&conn, &test_options(), true)?;
    migrate(&conn, &MIGRATIONS[..3])?;
    conn.execute_batch("BEGIN;
      INSERT INTO projects VALUES('p','/repo',0,'now');
      INSERT INTO specs VALUES('s','p',printf('%064d',0),1);
      INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','BUILD','now');
      INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t','r','s','RUNNING','qa',0,0);
      INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);
      INSERT INTO candidates VALUES('c','r',printf('%040d',0),printf('%040d',0),printf('%064d',0),printf('%064d',0),printf('%064d',0),'/repo','VERIFYING','now');
      INSERT INTO artifacts VALUES('art',printf('%064d',0),'object',0,'application/json');")?;
    for i in 0..20_000 {
        conn.execute(
            "INSERT INTO evidence VALUES(?1,'c','a','art','unit','check','PASS','product','now')",
            [format!("e{i}")],
        )?;
    }
    conn.execute_batch("COMMIT; PRAGMA wal_checkpoint(TRUNCATE);")?;
    drop(conn);
    let before = std::fs::metadata(&path)?.len();
    let started = Instant::now();
    let store = Store::open(&path, test_options())?;
    let elapsed = started.elapsed();
    let reader = store.reader()?;
    let (version, count, integrity):(i64,i64,String) = reader.with(|db| Ok((db.pragma_query_value(None,"user_version",|r|r.get(0))?,db.query_row("SELECT count(*) FROM evidence INDEXED BY evidence_candidate_outcome WHERE candidate_id='c' AND outcome='PASS'",[],|r|r.get(0))?,db.query_row("PRAGMA integrity_check",[],|r|r.get(0))?)))?;
    let latest = MIGRATIONS.last().ok_or("no migrations")?.0;
    assert_eq!((version, count, integrity.as_str()), (latest, 20_000, "ok"));
    println!(
        "CR044_COMPONENT {{\"mode\":\"product\",\"fixture\":\"synthetic authority rows\",\"events\":0,\"evidence\":20000,\"store_open_seconds\":{},\"db_bytes_before\":{},\"db_bytes_after\":{},\"wal_bytes_after\":{}}}",
        elapsed.as_secs_f64(),
        before,
        std::fs::metadata(&path)?.len(),
        std::fs::metadata(path.with_extension("db-wal"))?.len()
    );
    Ok(())
}

#[cfg(debug_assertions)]
mod typed_s3_runtime {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn reader() -> Result<Reader, Box<dyn std::error::Error>> {
        let mut conn = Connection::open_in_memory()?;
        migrate(&conn, MIGRATIONS)?;
        let trace = get_run_trace::install(&mut conn)?;
        Ok(Reader {
            conn,
            resource_version: test_options().resource_bundle.version(),
            trace,
        })
    }

    #[test]
    fn dc_typed_g6_runtime_openings_during_get_run_are_refused() -> R {
        let mut missing = Vec::new();
        for site in ["reader", "writer", "selftest"] {
            let dir = tempfile::Builder::new().prefix("typed-s3-g6-").tempdir()?;
            let path = dir.path().join("absent-parent/db");
            let root = dir.path().to_owned();
            let run = format!("typed-s3-g6-{site}");
            let db = reader()?;
            let _hook = ui_projection::debug_install_ui_projection_read_barrier_at(
                run.clone(),
                ui_projection::DebugUiProjectionReadPoint::AfterH,
                move || match site {
                    "reader" => {
                        let _ = open_reader(&path, &test_options());
                    }
                    "writer" => {
                        let _ = Store::open_checked(&path, test_options(), MIGRATIONS);
                    }
                    "selftest" => {
                        let _ = selftest::run(
                            &root,
                            &selftest::test_probe(None),
                            crate::spawn::Direct::shared().as_ref(),
                            &|step| {
                                if step == selftest::Step::EnableWal {
                                    Err("stop after the opening".into())
                                } else {
                                    Ok(())
                                }
                            },
                        );
                    }
                    _ => unreachable!(),
                },
            );
            let result = catch_unwind(AssertUnwindSafe(|| db.run_projection(&run)));
            let message = result.err().map(|error| {
                error
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| error.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_default()
            });
            println!("G6 runtime {site}: {message:?}");
            if !message
                .as_deref()
                .is_some_and(|m| m.starts_with("G6: opening a connection"))
            {
                missing.push(site);
            }
        }
        assert!(missing.is_empty(), "G6 did not reject: {missing:?}");
        Ok(())
    }

    #[test]
    fn dc_typed_s3_unwind_ends_the_read_transaction() -> R {
        let db = reader()?;
        let run = "typed-s3-panic";
        let trace = get_run_trace::observe(run);
        let _hook = ui_projection::debug_install_ui_projection_read_barrier_at(
            run,
            ui_projection::DebugUiProjectionReadPoint::AfterH,
            || panic!("typed-s3 deliberate unwind"),
        );
        assert!(catch_unwind(AssertUnwindSafe(|| db.run_projection(run))).is_err());
        assert!(
            db.conn.is_autocommit(),
            "unwind must end the read transaction"
        );
        let traces = trace.take();
        assert_eq!(traces.len(), 1);
        assert_eq!(
            traces[0].statements.first().map(String::as_str),
            Some("BEGIN")
        );
        assert_eq!(
            traces[0].statements.last().map(String::as_str),
            Some("COMMIT")
        );
        assert_eq!(
            traces[0]
                .statements
                .iter()
                .filter(|sql| *sql == "COMMIT")
                .count(),
            1
        );
        Ok(())
    }
    #[test]
    fn dc_typed_s3_result_and_begin_errors_release_only_owned_transaction() -> R {
        let db = reader()?;
        assert!(db.run_projection("typed-s3-absent")?.is_none());
        assert!(db.conn.is_autocommit());
        read_handle::debug_assert_can_open();

        // A failure before H still finishes the transaction that begin succeeded in opening.
        db.conn.execute_batch("DROP TABLE events")?;
        let trace = get_run_trace::observe("typed-s3-read-error");
        assert!(db.run_projection("typed-s3-read-error").is_err());
        assert!(db.conn.is_autocommit());
        read_handle::debug_assert_can_open();
        let traces = trace.take();
        assert_eq!(traces.len(), 1);
        assert_eq!(
            traces[0].statements.first().map(String::as_str),
            Some("BEGIN")
        );
        assert_eq!(
            traces[0].statements.last().map(String::as_str),
            Some("COMMIT")
        );

        // Failed acquisition does not COMMIT a transaction owned by the caller or leave G6 armed.
        db.conn.execute_batch("BEGIN")?;
        assert!(db.run_projection("typed-s3-begin-error").is_err());
        assert!(!db.conn.is_autocommit());
        read_handle::debug_assert_can_open();
        db.conn.execute_batch("ROLLBACK")?;
        Ok(())
    }
}

#[test]
fn t10h_r_200_event_page_query_in_tx_refuses_autocommit() -> R {
    let conn = Connection::open_in_memory()?;
    migrate(&conn, MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-12-12T00:00:00Z');",
    )?;
    assert!(conn.is_autocommit(), "connection starts in autocommit");
    let filter = EventFilter {
        project_id: "p".into(),
        run_id: None,
        attempt_id: None,
        kinds: None,
        descending: false,
        after_seq: None,
        before_seq: None,
        watermark: None,
        limit: 10,
        cursor: None,
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_page::query_in_tx(&conn, &filter)
    }));
    if cfg!(debug_assertions) {
        assert!(
            outcome.is_err(),
            "T10H-R-200: debug_assert!(!conn.is_autocommit()) must panic when query_in_tx is called in autocommit; got {outcome:?}"
        );
    } else {
        assert!(
            matches!(outcome, Ok(Err(_))),
            "T10H-R-200: query_in_tx must refuse autocommit in release too; got {outcome:?}"
        );
    }
    // Calling through event_page::query opens a read transaction and succeeds.
    let page = event_page::query(&conn, &filter).map_err(|e| format!("{e:?}"))?;
    assert!(page.items.is_empty());
    assert!(conn.is_autocommit());
    Ok(())
}

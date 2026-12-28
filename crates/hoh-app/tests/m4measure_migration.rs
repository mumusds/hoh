//! M4-T10 S4 R3.1 (docs/adr/ADR-042.md, REQ-064): migration 003 fails inside its transaction on a small database of
//! schema 2, and the database is what it was; the normal open then upgrades it. The upgraded database is kept as this
//! check's `migration` subcase for the fixture phase, which has the pinned old release refuse it (S4 R3.3).
//! A debug subcase: the fault is a seam of debug builds, in the product's own open and migration.

#![cfg(debug_assertions)]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_core::persistence::{Options, PersistError, Store, selftest};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The last statement of the failing migration 003: what 003 wrote is all there, and this version is a second row.
const FAULT: &str =
    "INSERT INTO schema_migrations SELECT * FROM schema_migrations WHERE version=3;";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn python(code: &str, args: &[&Path]) -> R<String> {
    let out = Command::new("python3")
        .arg("-c")
        .arg(code)
        .args(args)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// What another process reads in the database: its version, schema, rows and integrity.
fn facts(db: &Path) -> R<Value> {
    Ok(serde_json::from_str(&python(
        "import json,sqlite3,sys; c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro', uri=True); \
         one=lambda q: c.execute(q).fetchone()[0]; all=lambda q: [list(map(str,r)) for r in c.execute(q)]; \
         names=[r[0] for r in c.execute(\"SELECT name FROM sqlite_master WHERE type='table' ORDER BY name\")]; \
         print(json.dumps({'version': one('PRAGMA user_version'), 'journal': one('PRAGMA journal_mode'), \
           'schema': all('SELECT type,name,tbl_name,rootpage,sql FROM sqlite_master ORDER BY type,name'), \
           'rows': {n: all(f'SELECT * FROM \"{n}\" ORDER BY 1') for n in names}, \
           'integrity': one('PRAGMA integrity_check'), 'foreign_keys': all('PRAGMA foreign_key_check')}))",
        &[db],
    )?)?)
}

fn options(db: &Path) -> Options {
    let mut options = hoh_app::host::HostConfig::new(db.parent().unwrap_or(db)).store;
    options.wal_probe = Some(selftest::ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![selftest::PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    });
    options
}

/// The subcase record with the upgraded database, one consistent file, when in a check.
fn keep(db: &Path, record: &Value) -> R {
    let Some(evidence) = std::env::var_os("HOH_EVIDENCE_DIR").map(PathBuf::from) else {
        return Ok(());
    };
    let dir = evidence.join("m4/migration");
    std::fs::create_dir_all(&dir)?;
    let (copy, input) = (dir.join("upgraded.db"), dir.join("record-input.json"));
    python(
        "import sqlite3,sys; a=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro', uri=True); b=sqlite3.connect(sys.argv[2]); \
         a.backup(b); b.close()",
        &[db, &copy],
    )?;
    std::fs::write(&input, serde_json::to_vec_pretty(record)?)?;
    let out = Command::new("python3")
        .arg(repository().join("scripts/product/m4measure"))
        .args(["subrecord", "--name", "migration", "--record"])
        .arg(&input)
        .arg("--raw")
        .arg(&copy)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    assert!(
        out.status.success(),
        "subrecord: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

#[test]
fn test_064_01_migration_003_rolls_back_and_reopens() -> R {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("state.db");
    python(
        "import pathlib,sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute('PRAGMA journal_mode=WAL'); \
         [c.executescript((pathlib.Path(sys.argv[2])/n).read_text()) for n in ('001_initial.sql','002_spec_drafting.sql')]; \
         c.executescript('''\
         INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/project','now');\
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);\
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');\
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','READY','developer',1);\
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e1','r','task.started','{}','now');'''); \
         c.close()",
        &[&db, &repository().join("contracts/sql")],
    )?;
    let before = facts(&db)?;
    assert_eq!(before["version"], 2, "{before}");
    assert_eq!(before["rows"]["events"].as_array().map(Vec::len), Some(1));

    let failed = Store::open_with_migration_fault(&db, options(&db), 3, FAULT);
    let Err(PersistError::Migration { version, detail }) = failed else {
        return Err(format!("the open did not fail in its migration: {failed:?}").into());
    };
    assert_eq!(version, 3, "{detail}");
    assert!(
        detail.contains("UNIQUE constraint failed: schema_migrations.version"),
        "{detail}"
    );
    assert_eq!(facts(&db)?, before, "the failed migration left something");

    drop(Store::open(&db, options(&db))?);
    let after = facts(&db)?;
    assert_eq!(after["version"], 8);
    assert_eq!(after["integrity"], "ok");
    assert_eq!(after["foreign_keys"], json!([]));
    for table in ["projects", "specs", "runs", "events"] {
        assert_eq!(
            after["rows"][table].as_array().map(Vec::len),
            Some(1),
            "{table}"
        );
    }
    keep(
        &db,
        &json!({"mode": "component", "gate": false, "database": "m4/migration/upgraded.db",
                "versions": {"before": 2, "failed": version, "after_failure": 2, "after_upgrade": 8}, "error": detail}),
    )
}

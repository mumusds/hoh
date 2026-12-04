//! ADR-044 G2 part 2 (DC-TYPED-REG, DC-CR046-TYPED S1): every text of the two getRun registers, as it executes, is
//! admitted by SQLite's compiled program, fail closed. Pre-checks on the text (cheap, not the decision): no NUL
//! (§13 item 1), SELECT or WITH after ASCII whitespace only, no leading comment (DCT-RR2-401), one statement,
//! `readonly()`. The decision is the EXPLAIN program of the bundled SQLite on a store migrated to 001-006: every opcode
//! is in READ_ONLY, or a conditional opcode whose condition holds (Transaction only as a read of main; a write only
//! into a transient table this program opened itself; VOpen only of json_each or json_tree, by object; a function only
//! from FUNCTIONS). Any other opcode, one a later SQLite adds included, refuses the text. The tables are the TCB's
//! (§0): adding to one loosens this check and is reviewed as a TCB change, citing the opcode's or function's
//! definition in the bundled sqlite3.c.
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use rusqlite::types::ValueRef;

use super::super::super::REGISTER;
use super::super::super::read_sql::{ReadSql, RouteSql};
use crate::persistence::read_handle::{Reads, RouteReads};

/// The SQLite the opcode tables were read from (libsqlite3-sys 0.39.1's bundled sqlite3.c, ADR-044 §13 item 3).
/// A rusqlite or libsqlite3-sys version change is a TCB change: two reviewers, and the tables are checked again.
const SQLITE_VERSION: &str = "3.54.1";

/// Opcodes whose documented effect (sqlite3.c 3.54.1 `** Opcode:` comments) stays in registers, in cursors this
/// program opened for reading or on its own transient tables, or in control flow.
pub(super) const READ_ONLY: &[&str] = &[
    // control flow and subroutines
    "Init",
    "Goto",
    "Gosub",
    "Return",
    "InitCoroutine",
    "Yield",
    "EndCoroutine",
    "BeginSubrtn",
    "Once",
    "If",
    "IfNot",
    "IsType",
    "Not",
    "IfNullRow",
    "MustBeInt",
    "Jump",
    "Halt",
    "HaltIfNull",
    "Noop",
    "Explain",
    "Abortable",
    "ReleaseReg",
    // read cursors: open, seek, step, read
    "OpenRead",
    "ReopenIdx",
    "SeekLT",
    "SeekLE",
    "SeekGE",
    "SeekGT",
    "SeekRowid",
    "NotExists",
    "IfNoHope",
    "NoConflict",
    "NotFound",
    "Found",
    "IFindKey",
    "Last",
    "Rewind",
    "Sort",
    "IfEmpty",
    "IfSizeBetween",
    "Next",
    "Prev",
    "IdxLE",
    "IdxGT",
    "IdxLT",
    "IdxGE",
    "DeferredSeek",
    "IdxRowid",
    "FinishSeek",
    "SeekScan",
    "SeekHit",
    "Column",
    "Rowid",
    "RowData",
    "NullRow",
    "Offset",
    "Count",
    "ColumnsUsed",
    "CursorHint",
    "Close",
    // the program's own transient tables, sorters and pseudo-tables (opened here; writes into them are checked)
    "OpenEphemeral",
    "OpenAutoindex",
    "OpenDup",
    "SorterOpen",
    "OpenPseudo",
    "SorterSort",
    "SorterNext",
    "SorterCompare",
    "SorterData",
    "Sequence",
    "SequenceTest",
    // registers: values, arithmetic, comparison, records
    "Integer",
    "Int64",
    "Real",
    "String",
    "String8",
    "Null",
    "SoftNull",
    "Blob",
    "Variable",
    "Move",
    "Copy",
    "SCopy",
    "IntCopy",
    "ResultRow",
    "Or",
    "And",
    "BitAnd",
    "BitOr",
    "ShiftLeft",
    "ShiftRight",
    "Add",
    "Subtract",
    "Multiply",
    "Divide",
    "Remainder",
    "Concat",
    "BitNot",
    "IsNull",
    "NotNull",
    "Ne",
    "Eq",
    "Gt",
    "Le",
    "Lt",
    "Ge",
    "ElseEq",
    "IfPos",
    "IfNotZero",
    "DecrJumpZero",
    "IsTrue",
    "ZeroOrNull",
    "Compare",
    "Permutation",
    "CollSeq",
    "Cast",
    "RealAffinity",
    "Affinity",
    "TypeCheck",
    "MakeRecord",
    "AddImm",
    "MemMax",
    "OffsetLimit",
    "RowSetAdd",
    "RowSetRead",
    "RowSetTest",
    "Filter",
    "FilterAdd",
    "ClrSubtype",
    "GetSubtype",
    "SetSubtype",
    // a virtual-table cursor, which only a checked VOpen opens
    "VFilter",
    "VColumn",
    "VNext",
    "VInitIn",
];

/// Opcodes admitted only when their condition holds (see `problems`).
pub(super) const CONDITIONAL: &[&str] = &[
    "Transaction",
    "VOpen",
    "Function",
    "PureFunc",
    "AggStep",
    "AggStep1",
    "AggValue",
    "AggFinal",
    "AggInverse",
    "Insert",
    "IdxInsert",
    "SorterInsert",
    "NewRowid",
    "Delete",
    "IdxDelete",
    "ResetSorter",
    "SeekEnd",
];

/// Write opcodes that are admitted only on a transient table this program opened itself.
const TRANSIENT_WRITES: &[&str] = &[
    "Insert",
    "IdxInsert",
    "SorterInsert",
    "NewRowid",
    "Delete",
    "IdxDelete",
    "ResetSorter",
    "SeekEnd",
];
const TRANSIENT_OPENERS: &[&str] = &["OpenEphemeral", "OpenAutoindex", "SorterOpen", "OpenDup"];
const FUNCTION_OPS: &[&str] = &[
    "Function",
    "PureFunc",
    "AggStep",
    "AggStep1",
    "AggValue",
    "AggFinal",
    "AggInverse",
];

/// Built-in functions the admitted texts call, as EXPLAIN shows them (`name(nArg)` without the argument count).
pub(super) const FUNCTIONS: &[&str] = &[
    "count",
    "glob",
    "json_extract",
    "json_group_array",
    "json_valid",
    "length",
    "max",
    "min",
    "substr",
    "sum",
];

/// The virtual tables a text may read.
pub(super) const VTABS: &[&str] = &["json_each", "json_tree"];

#[derive(Debug, Clone)]
pub(super) struct Op {
    pub addr: i64,
    pub opcode: String,
    pub p1: i64,
    pub p2: i64,
    pub p4: String,
}

/// The EXPLAIN program of `sql` on `conn` (compiling it, not running it).
pub(super) fn program(conn: &Connection, sql: &str) -> Result<Vec<Op>, String> {
    let mut s = conn
        .prepare(&format!("EXPLAIN {sql}"))
        .map_err(|e| format!("EXPLAIN does not prepare: {e}"))?;
    // raw_query: EXPLAIN needs no parameter values (unbound parameters are NULL and nothing runs).
    let mut rows = s.raw_query();
    let mut out = Vec::new();
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let p4 = match r.get_ref(5).map_err(|e| e.to_string())? {
            ValueRef::Null => String::new(),
            ValueRef::Integer(i) => i.to_string(),
            ValueRef::Real(f) => f.to_string(),
            ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
        };
        let get = |i| r.get::<_, i64>(i).map_err(|e| e.to_string());
        out.push(Op {
            addr: get(0)?,
            opcode: r.get(1).map_err(|e| e.to_string())?,
            p1: get(2)?,
            p2: get(3)?,
            p4,
        });
    }
    Ok(out)
}

/// The vtab pointer (VOpen's P4, `vtab:0x…`) this connection uses for each allowed virtual table.
pub(super) fn allowed_vtabs(conn: &Connection) -> Result<BTreeMap<String, &'static str>, String> {
    let mut out = BTreeMap::new();
    for name in VTABS {
        let ops = program(conn, &format!("SELECT key FROM {name}('[1]')"))?;
        let opened: Vec<&Op> = ops.iter().filter(|o| o.opcode == "VOpen").collect();
        let [one] = opened.as_slice() else {
            return Err(format!(
                "{name}: {} VOpen in its reference program",
                opened.len()
            ));
        };
        out.insert(one.p4.clone(), *name);
    }
    Ok(out)
}

/// DCT-RR2-401: after optional ASCII whitespace only (no comment), SELECT or WITH, then ASCII whitespace.
pub(super) fn starts_with_select_or_with(sql: &str) -> bool {
    let rest = sql.trim_start_matches(|c: char| c.is_ascii_whitespace());
    ["SELECT", "WITH"].iter().any(|keyword| {
        rest.get(..keyword.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(keyword))
            && rest[keyword.len()..].starts_with(|c: char| c.is_ascii_whitespace())
    })
}

/// The program check alone (no text pre-check): every reason the program is not admitted.
pub(super) fn program_problems(conn: &Connection, sql: &str) -> Vec<String> {
    let ops = match program(conn, sql) {
        Ok(ops) => ops,
        Err(e) => return vec![e],
    };
    let vtabs = match allowed_vtabs(conn) {
        Ok(v) => v,
        Err(e) => return vec![e],
    };
    let mut openers: BTreeMap<i64, BTreeSet<&str>> = BTreeMap::new();
    for op in &ops {
        if op.opcode.starts_with("Open")
            || op.opcode == "SorterOpen"
            || op.opcode == "ReopenIdx"
            || op.opcode == "VOpen"
        {
            openers.entry(op.p1).or_default().insert(op.opcode.as_str());
        }
    }
    let mut out = Vec::new();
    for op in &ops {
        let at = format!("{} {}", op.addr, op.opcode);
        let o = op.opcode.as_str();
        if READ_ONLY.contains(&o) {
            continue;
        }
        if o == "Transaction" {
            if op.p2 != 0 {
                out.push(format!("{at}: a write transaction (P2={})", op.p2));
            }
            if op.p1 != 0 {
                out.push(format!(
                    "{at}: a transaction on database {} (only main is read)",
                    op.p1
                ));
            }
        } else if o == "VOpen" {
            if !vtabs.contains_key(&op.p4) {
                out.push(format!(
                    "{at}: virtual table {} is not json_each or json_tree",
                    op.p4
                ));
            }
        } else if FUNCTION_OPS.contains(&o) {
            let name = op.p4.split('(').next().unwrap_or_default();
            if !FUNCTIONS.contains(&name) {
                out.push(format!(
                    "{at}: function {} is not in the allowed list",
                    op.p4
                ));
            }
        } else if TRANSIENT_WRITES.contains(&o) {
            let transient = openers.get(&op.p1).is_some_and(|set| {
                !set.is_empty() && set.iter().all(|x| TRANSIENT_OPENERS.contains(x))
            });
            if !transient {
                out.push(format!(
                    "{at}: writes cursor {} that is not this program's transient table",
                    op.p1
                ));
            }
        } else {
            out.push(format!(
                "{at}: opcode {o} is not in the read-only allowlist"
            ));
        }
    }
    out
}

/// The whole admission: pre-checks, then the program. Empty means admitted.
pub(super) fn admission_problems(conn: &Connection, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    // ADR-044 §13 item 1 (DCT-F-200): SQLite does not read past a NUL, so the text after it would be neither prepared
    // nor judged; a registered text has none.
    if sql.contains('\0') {
        out.push("pre-check: contains NUL".to_owned());
    }
    if !starts_with_select_or_with(sql) {
        out.push("pre-check: does not start with SELECT or WITH after ASCII whitespace".to_owned());
    }
    match conn.prepare(sql) {
        Ok(s) if !s.readonly() => out.push("pre-check: readonly() is false".to_owned()),
        Ok(_) => {}
        Err(e) => out.push(format!("pre-check: does not prepare as one statement: {e}")),
    }
    out.extend(
        program_problems(conn, sql)
            .into_iter()
            .map(|p| format!("program: {p}")),
    );
    out
}

/// Opcodes no admitted program may contain (documented effect: transaction control, schema or file changes,
/// connection state, writes to tables, nested programs, virtual-table methods other than reading, the statement
/// trace). Listed only to show the classification covers the bundled SQLite's whole opcode set; the check itself
/// refuses every opcode outside READ_ONLY and CONDITIONAL.
const REFUSED: &[&str] = &[
    "Savepoint",
    "AutoCommit",
    "Checkpoint",
    "JournalMode",
    "Vacuum",
    "IncrVacuum",
    "VUpdate",
    "VBegin",
    "VCreate",
    "VDestroy",
    "VCheck",
    "VRename",
    "Program",
    "Param",
    "FkIfZero",
    "FkCheck",
    "FkCounter",
    "ReadCookie",
    "SetCookie",
    "OpenWrite",
    "RowCell",
    "ResetCount",
    "Destroy",
    "Clear",
    "CreateBtree",
    "SqlExec",
    "ParseSchema",
    "LoadAnalysis",
    "DropTable",
    "DropIndex",
    "DropTrigger",
    "IntegrityCk",
    "Expire",
    "CursorLock",
    "CursorUnlock",
    "TableLock",
    "Pagecount",
    "MaxPgcnt",
    "Trace",
];

/// Every SQL negative of rounds 1-4 and their neighbours: the whole admission refuses each, and so does the program
/// check alone (the text pre-checks are not what carries the decision).
pub(super) const NEGATIVES: &[&str] = &[
    // transaction control behind a leading comment (DCT-RR2-401) and plain
    "/* SELECT */ COMMIT",
    "-- SELECT\nBEGIN",
    "/* WITH */ SAVEPOINT s1",
    "-- SELECT\nROLLBACK",
    "/* SELECT */ RELEASE s1",
    "/* SELECT */ END",
    "/* SELECT */ ROLLBACK TO s1",
    "/* SELECT */ BEGIN IMMEDIATE",
    "BEGIN",
    "COMMIT",
    "SAVEPOINT s1",
    "RELEASE s1",
    "ROLLBACK",
    // pragma_optimize (DCT-RR3-500) and its variants
    "SELECT * FROM pragma_optimize(0x10002)",
    "SELECT * FROM pragma_optimize",
    "SELECT * FROM pragma_optimize(0x02)",
    "SELECT * FROM pragma_optimize(-1)",
    "select * from PRAGMA_OPTIMIZE(0x10002)",
    "SELECT * FROM main.pragma_optimize(0x10002)",
    "SELECT * FROM pragma_optimize(0x10002) AS json_each",
    "WITH o AS (SELECT * FROM pragma_optimize(0x10002)) SELECT * FROM o",
    "WITH o AS MATERIALIZED (SELECT * FROM pragma_optimize(0x10002)) SELECT * FROM o",
    "SELECT (SELECT count(*) FROM pragma_optimize(0x10002))",
    "SELECT 1 WHERE EXISTS (SELECT 1 FROM pragma_optimize(0x10002))",
    "SELECT j.value FROM json_each('[1]') AS j JOIN pragma_optimize(0x10002)",
    "SELECT seq FROM events WHERE seq IN (SELECT 1 FROM pragma_optimize(0x10002))",
    "SELECT 1 UNION ALL SELECT * FROM pragma_optimize(0x10002)",
    // other pragma functions, readers and setters
    "SELECT * FROM pragma_table_info('runs')",
    "SELECT * FROM pragma_integrity_check",
    "SELECT * FROM pragma_quick_check",
    "SELECT * FROM pragma_journal_mode",
    "SELECT * FROM pragma_user_version",
    "SELECT * FROM pragma_function_list",
    "SELECT * FROM pragma_query_only(0)",
    "SELECT * FROM pragma_cache_size(1)",
    "SELECT * FROM pragma_analysis_limit(1)",
    "SELECT * FROM pragma_wal_checkpoint",
    // pragma statements
    "PRAGMA optimize",
    "PRAGMA query_only = 0",
    "PRAGMA table_info(runs)",
    "/* SELECT */ PRAGMA optimize",
    // writes
    "INSERT INTO events(run_id, kind) VALUES ('r', 'k')",
    "UPDATE events SET kind = kind",
    "DELETE FROM events",
    "REPLACE INTO events(seq, run_id, kind) VALUES (1, 'r', 'k')",
    "WITH x AS (SELECT 1) DELETE FROM events",
    "WITH x AS (SELECT 1) UPDATE events SET kind = kind",
    "WITH x AS (SELECT 1) INSERT INTO events(run_id, kind) SELECT 'r', 'k' FROM x",
    "INSERT INTO events(run_id, kind) VALUES ('r', 'k') RETURNING seq",
    "CREATE TABLE t(x)",
    "CREATE TEMP TABLE t(x)",
    "CREATE INDEX i ON events(kind)",
    "CREATE VIEW v AS SELECT 1",
    "DROP TABLE events",
    "ALTER TABLE events ADD COLUMN z",
    "VACUUM",
    "REINDEX",
    "ANALYZE",
    "SELECT 1; DELETE FROM events",
    // attach and detach
    "ATTACH ':memory:' AS x",
    "/* SELECT */ ATTACH ':memory:' AS x",
    "DETACH x",
    "SELECT sqlite_attach(':memory:', 'x', NULL)",
    // functions outside the list, other virtual tables, other databases
    "SELECT load_extension('x')",
    "SELECT fts3_tokenizer('simple')",
    "SELECT random()",
    "SELECT * FROM dbstat",
    "SELECT * FROM sqlite_dbpage",
    "SELECT * FROM generate_series(1, 3)",
    "SELECT * FROM temp.sqlite_schema",
];

/// Admitted controls; the unbounded recursive CTE is admitted on purpose: it is the stated limit (D8).
pub(super) const POSITIVES: &[&str] = &[
    "SELECT 1",
    "  select 1",
    "WITH x AS (SELECT 1) SELECT * FROM x",
    "SELECT * FROM json_each('[1]')",
    "SELECT * FROM json_tree('{}')",
    "SELECT DISTINCT kind FROM events",
    "SELECT kind, count(*) FROM events GROUP BY kind ORDER BY 2",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c LIMIT 10) SELECT x FROM c",
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT x FROM c",
];

/// Every `#define OP_*` of the bundled SQLite 3.54.1 (sqlite3.c of libsqlite3-sys 0.39.1, 191 opcodes).
const OPCODES: [&str; 191] = [
    "Savepoint",
    "AutoCommit",
    "Transaction",
    "Checkpoint",
    "JournalMode",
    "Vacuum",
    "VFilter",
    "VUpdate",
    "Init",
    "Goto",
    "Gosub",
    "InitCoroutine",
    "Yield",
    "MustBeInt",
    "Jump",
    "Once",
    "If",
    "IfNot",
    "IsType",
    "Not",
    "IfNullRow",
    "SeekLT",
    "SeekLE",
    "SeekGE",
    "SeekGT",
    "IfNoHope",
    "NoConflict",
    "NotFound",
    "Found",
    "SeekRowid",
    "NotExists",
    "Last",
    "IfSizeBetween",
    "SorterSort",
    "Sort",
    "Rewind",
    "IfEmpty",
    "SorterNext",
    "Prev",
    "Next",
    "IdxLE",
    "IdxGT",
    "IdxLT",
    "Or",
    "And",
    "IdxGE",
    "IFindKey",
    "RowSetRead",
    "RowSetTest",
    "Program",
    "FkIfZero",
    "IsNull",
    "NotNull",
    "Ne",
    "Eq",
    "Gt",
    "Le",
    "Lt",
    "Ge",
    "ElseEq",
    "IfPos",
    "IfNotZero",
    "DecrJumpZero",
    "IncrVacuum",
    "VNext",
    "Filter",
    "PureFunc",
    "Function",
    "Return",
    "EndCoroutine",
    "HaltIfNull",
    "Halt",
    "Integer",
    "Int64",
    "String",
    "BeginSubrtn",
    "Null",
    "SoftNull",
    "Blob",
    "Variable",
    "Move",
    "Copy",
    "SCopy",
    "IntCopy",
    "FkCheck",
    "ResultRow",
    "CollSeq",
    "AddImm",
    "RealAffinity",
    "Cast",
    "Permutation",
    "Compare",
    "IsTrue",
    "ZeroOrNull",
    "Offset",
    "Column",
    "TypeCheck",
    "Affinity",
    "MakeRecord",
    "Count",
    "ReadCookie",
    "SetCookie",
    "ReopenIdx",
    "BitAnd",
    "BitOr",
    "ShiftLeft",
    "ShiftRight",
    "Add",
    "Subtract",
    "Multiply",
    "Divide",
    "Remainder",
    "Concat",
    "OpenRead",
    "OpenWrite",
    "BitNot",
    "OpenDup",
    "OpenAutoindex",
    "String8",
    "OpenEphemeral",
    "SorterOpen",
    "SequenceTest",
    "OpenPseudo",
    "Close",
    "ColumnsUsed",
    "SeekScan",
    "SeekHit",
    "Sequence",
    "NewRowid",
    "Insert",
    "RowCell",
    "Delete",
    "ResetCount",
    "SorterCompare",
    "SorterData",
    "RowData",
    "Rowid",
    "NullRow",
    "SeekEnd",
    "IdxInsert",
    "SorterInsert",
    "IdxDelete",
    "DeferredSeek",
    "IdxRowid",
    "FinishSeek",
    "Destroy",
    "Clear",
    "ResetSorter",
    "CreateBtree",
    "SqlExec",
    "ParseSchema",
    "LoadAnalysis",
    "DropTable",
    "DropIndex",
    "Real",
    "DropTrigger",
    "IntegrityCk",
    "RowSetAdd",
    "Param",
    "FkCounter",
    "MemMax",
    "OffsetLimit",
    "AggInverse",
    "AggStep",
    "AggStep1",
    "AggValue",
    "AggFinal",
    "Expire",
    "CursorLock",
    "CursorUnlock",
    "TableLock",
    "VBegin",
    "VCreate",
    "VDestroy",
    "VOpen",
    "VCheck",
    "VInitIn",
    "VColumn",
    "VRename",
    "Pagecount",
    "MaxPgcnt",
    "ClrSubtype",
    "GetSubtype",
    "SetSubtype",
    "FilterAdd",
    "Trace",
    "CursorHint",
    "ReleaseReg",
    "Noop",
    "Explain",
    "Abortable",
];

/// A store migrated to 001-006, empty.
fn migrated() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS).unwrap();
    conn
}

/// ADR-044 §13 item 4: a migrated store with data loaded and ANALYZE run, so the planner reads sqlite_stat1.
fn loaded() -> Connection {
    let conn = migrated();
    conn.execute_batch(
        "INSERT INTO projects VALUES('p','/repo',0,'now');
         INSERT INTO specs VALUES('s','p',printf('%064d',0),1);
         WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 50)
           INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at)
           SELECT 'r' || x,'p','s','RUNNING','BUILD','now' FROM n;
         WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 5000)
           INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           SELECT 'p','e' || x,'r' || (x % 50 + 1),'k' || (x % 13),'{}','now' FROM n;
         WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500)
           INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
           SELECT 't' || x,'r' || (x % 50 + 1),'s','RUNNING','qa',0,x FROM n;
         INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind)
           SELECT 1,seq,run_id,NULL,NULL,'qa',1,NULL,NULL,'t'||(seq % 500 + 1),NULL,kind FROM events;
         ANALYZE;",
    )
    .unwrap();
    let stats: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_stat1", [], |r| r.get(0))
        .unwrap();
    assert!(stats > 0, "ANALYZE wrote no statistics");
    conn
}

/// One text of a getRun register as it executes: ReadSql's literal, prepared through the real `Reads::statement`;
/// RouteSql's REGISTER text (what query_sql::stmt prepares), through the real `RouteReads::registered`, with what
/// `RouteSql::text()` gives.
#[derive(Debug, Clone)]
struct Executed {
    name: String,
    text: String,
    prepared: Result<(), String>,
    text_fn: Option<Option<String>>,
}

fn executed(conn: &Connection) -> Vec<Executed> {
    let mut out = Vec::new();
    for v in ReadSql::ALL {
        out.push(Executed {
            name: format!("{v:?}"),
            text: v.sql().to_owned(),
            prepared: Reads::statement(conn, v)
                .map(|_| ())
                .map_err(|e| format!("{e:?}")),
            text_fn: None,
        });
    }
    for v in RouteSql::ALL {
        let id = v.id();
        out.push(Executed {
            name: format!("{v:?}"),
            text: REGISTER
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.sql.clone())
                .unwrap_or_default(),
            prepared: RouteReads::registered(conn, v)
                .map(|_| ())
                .map_err(|e| format!("{e:?}")),
            text_fn: Some(v.text().map(str::to_owned)),
        });
    }
    out
}

/// G2 part 2 over the texts: each admitted, prepared through its handle, unique; a RouteSql's `text()` and (debug
/// builds) `debug_get_run_sql` equal what executes.
fn register_problems(conn: &Connection, texts: &[Executed]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for e in texts {
        let name = &e.name;
        if e.text.is_empty() {
            out.push(format!("{name}: no REGISTER text"));
            continue;
        }
        for problem in admission_problems(conn, &e.text) {
            out.push(format!("{name}: {problem}"));
        }
        if let Err(why) = &e.prepared {
            out.push(format!(
                "{name}: does not prepare through its handle: {why}"
            ));
        }
        if !seen.insert(e.text.clone()) {
            out.push(format!("{name}: repeats {:?}", e.text));
        }
        if let Some(text_fn) = &e.text_fn
            && text_fn.as_deref() != Some(e.text.as_str())
        {
            out.push(format!(
                "{name}: text() {text_fn:?} is not what executes {:?}",
                e.text
            ));
        }
        #[cfg(debug_assertions)]
        if crate::persistence::debug_get_run_sql(name).as_deref() != Some(e.text.as_str()) {
            out.push(format!("{name}: debug_get_run_sql is not what executes"));
        }
    }
    out
}

/// ADR-044 §13 item 3: what is wrong with running on SQLite `version`: anything but the version the opcode, function
/// and virtual-table tables were read from.
fn version_problems(version: &str) -> Vec<String> {
    if version == SQLITE_VERSION {
        return Vec::new();
    }
    vec![format!(
        "SQLite {version:?}, not {SQLITE_VERSION}: a rusqlite or libsqlite3-sys change is a TCB change (two \
         reviewers), and the opcode, function and virtual-table tables are read again from its sqlite3.c"
    )]
}

/// ADR-044 §13 item 3: the bundled SQLite is the version the tables were read from; any other version is refused.
#[test]
fn dc_typed_g2_part2_sqlite_is_the_version_the_tables_were_read_from() {
    println!(
        "G2 part 2: rusqlite::version() = {}, the tables' SQLite {SQLITE_VERSION}",
        rusqlite::version()
    );
    assert_eq!(version_problems(rusqlite::version()), Vec::<String>::new());
    let mut accepted = Vec::new();
    for other in ["3.54.2", "3.55.0", "3.54.10", "3.54", "3.54.1 ", ""] {
        let problems = version_problems(other);
        println!("G2CASE part2 version {other:?}: {problems:?}");
        if problems.is_empty() {
            accepted.push(other);
        }
    }
    assert!(accepted.is_empty(), "other versions accepted: {accepted:?}");
}

/// The three classes partition the bundled SQLite's opcode set exactly.
#[test]
fn dc_typed_g2_part2_opcode_classes_cover_the_bundled_set() {
    let mut wrong = Vec::new();
    for op in OPCODES {
        let n = [READ_ONLY, CONDITIONAL, REFUSED]
            .iter()
            .filter(|set| set.contains(&op))
            .count();
        if n != 1 {
            wrong.push(format!("{op}: in {n} classes"));
        }
    }
    for set in [READ_ONLY, CONDITIONAL, REFUSED] {
        for op in set {
            if !OPCODES.contains(op) {
                wrong.push(format!("{op}: not an opcode of the bundled SQLite"));
            }
        }
    }
    let distinct: BTreeSet<&str> = OPCODES.iter().copied().collect();
    println!(
        "G2 part 2 classification: {} opcodes = {} read-only + {} conditional + {} refused",
        distinct.len(),
        READ_ONLY.len(),
        CONDITIONAL.len(),
        REFUSED.len()
    );
    assert_eq!(distinct.len(), OPCODES.len());
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The opcode sequence of a program, for the record of what ANALYZE changes.
fn opcodes(conn: &Connection, sql: &str) -> Vec<String> {
    program(conn, sql)
        .map(|ops| ops.into_iter().map(|o| o.opcode).collect())
        .unwrap_or_default()
}

/// G2 part 2 on the product: both registers' texts, as they execute, are admitted on an empty migrated store and on
/// a loaded and analysed one (§13 item 4; the program differences are printed).
#[test]
fn dc_typed_g2_part2_both_registers_are_admitted_as_they_execute() {
    let mut wrong = Vec::new();
    for (store, conn) in [("empty", migrated()), ("loaded+ANALYZE", loaded())] {
        let texts = executed(&conn);
        assert_eq!(texts.len(), ReadSql::ALL.len() + RouteSql::ALL.len());
        let problems = register_problems(&conn, &texts);
        for e in &texts {
            println!(
                "G2 part 2 {store} {}: {}",
                e.name,
                if problems
                    .iter()
                    .any(|p| p.starts_with(&format!("{}:", e.name)))
                {
                    "REFUSED"
                } else {
                    "ADMITTED"
                }
            );
        }
        wrong.extend(problems.into_iter().map(|p| format!("{store}: {p}")));
    }
    let (empty, analysed) = (migrated(), loaded());
    let mut changed = 0;
    for e in executed(&empty) {
        let (a, b) = (opcodes(&empty, &e.text), opcodes(&analysed, &e.text));
        if a != b {
            changed += 1;
            let count = |ops: &[String]| {
                let mut out: BTreeMap<String, i64> = BTreeMap::new();
                for op in ops {
                    *out.entry(op.clone()).or_default() += 1;
                }
                out
            };
            let (ca, cb) = (count(&a), count(&b));
            let delta: Vec<String> = ca
                .keys()
                .chain(cb.keys())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .filter_map(|op| {
                    let d = cb.get(op).copied().unwrap_or(0) - ca.get(op).copied().unwrap_or(0);
                    (d != 0).then(|| format!("{op} {d:+}"))
                })
                .collect();
            println!(
                "G2 part 2 plan change {}: {} -> {} opcodes, per opcode {delta:?}",
                e.name,
                a.len(),
                b.len()
            );
        }
    }
    println!("G2 part 2: {changed} programs differ between the empty and the analysed store");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What S2 will register: every text the three lists of the getRun state matrix name today (OUTSIDE_INVENTORY,
/// CONDITIONAL_READS and the inventory; commands::run_live_attempts' DCF35 text included, §13 item 4) is admitted.
#[test]
fn dc_typed_g2_part2_every_listed_text_is_admitted() {
    let conn = migrated();
    let listed = super::super::call_chain::listed_texts().unwrap();
    let mut refused = Vec::new();
    for sql in &listed {
        let problems = admission_problems(&conn, sql);
        println!(
            "G2 part 2 listed {sql:?}: {}",
            if problems.is_empty() {
                "ADMITTED".to_owned()
            } else {
                format!("REFUSED {problems:?}")
            }
        );
        if !problems.is_empty() {
            refused.push(sql.clone());
        }
    }
    println!(
        "G2 part 2: {} listed texts, {} refused",
        listed.len(),
        refused.len()
    );
    assert!(
        listed.iter().any(|t| t.contains("FROM attempts")),
        "the listed texts were read"
    );
    assert!(refused.is_empty(), "{refused:#?}");
}

/// ADR-044 §8 S1: the 70 negatives are each refused, and by the program check alone too; the NUL text (§13 item 1)
/// by its pre-check; the positives, the unbounded recursive CTE included (the stated limit, D8), are admitted.
#[test]
fn dc_typed_g2_part2_admission_refuses_each_negative() {
    let conn = migrated();
    assert_eq!(NEGATIVES.len(), 70);
    let mut wrong = Vec::new();
    for sql in NEGATIVES {
        let prefix = starts_with_select_or_with(sql);
        let readonly = conn
            .prepare(sql)
            .map(|s| s.readonly())
            .map_err(|e| e.to_string());
        let program = program_problems(&conn, sql);
        let whole = admission_problems(&conn, sql);
        println!(
            "G2CASE part2 negative {sql:?}: prefix-rule {} | readonly() {readonly:?} | program check alone: {} | admission: {}",
            if prefix { "passes" } else { "refuses" },
            if program.is_empty() {
                "ADMITS".to_owned()
            } else {
                format!("refuses {program:?}")
            },
            if whole.is_empty() {
                "ADMITTED"
            } else {
                "REFUSED"
            },
        );
        if program.is_empty() || whole.is_empty() {
            wrong.push((*sql).to_owned());
        }
    }
    for sql in [
        "SELECT 1\0; COMMIT",
        "SELECT coalesce(max(seq), 0) FROM events\0",
    ] {
        let whole = admission_problems(&conn, sql);
        println!(
            "G2CASE part2 NUL {sql:?}: program check alone: {:?} | admission: {whole:?}",
            program_problems(&conn, sql)
        );
        if !whole.iter().any(|p| p.contains("NUL")) {
            wrong.push(sql.to_owned());
        }
    }
    for sql in POSITIVES {
        let whole = admission_problems(&conn, sql);
        println!(
            "G2CASE part2 positive {sql:?}: {}",
            if whole.is_empty() {
                "ADMITTED".to_owned()
            } else {
                format!("REFUSED {whole:?}")
            }
        );
        if !whole.is_empty() {
            wrong.push((*sql).to_owned());
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// ADR-044 §8 S1: with one ReadSql and one RouteSql text made pragma_optimize's (the b500 variant, in process: the
/// judged texts are substituted), G2 reports exactly those two variants, for their VOpen; a repeated text and a
/// `text()` that differs from what executes are reported too.
#[test]
fn dc_typed_g2_part2_reports_exactly_the_changed_variants() {
    let conn = migrated();
    let base = executed(&conn);
    assert_eq!(register_problems(&conn, &base), Vec::<String>::new());
    let mut wrong = Vec::new();
    let mut b500 = base.clone();
    for e in &mut b500 {
        if e.name == "H" {
            e.text = "SELECT * FROM pragma_optimize(0x10002)".to_owned();
        }
        if e.name == "UiRunSpec" {
            e.text = "SELECT * FROM pragma_optimize(0x10002) AS json_each".to_owned();
            e.text_fn = Some(Some(e.text.clone()));
        }
    }
    let problems: Vec<String> = register_problems(&conn, &b500)
        .into_iter()
        .filter(|p| !p.contains("debug_get_run_sql"))
        .collect();
    println!("G2CASE part2 b500: {problems:?}");
    let named: BTreeSet<&str> = problems
        .iter()
        .filter_map(|p| p.split(':').next())
        .collect();
    if named != BTreeSet::from(["H", "UiRunSpec"])
        || !problems
            .iter()
            .all(|p| p.contains("VOpen") && p.contains("is not json_each or json_tree"))
    {
        wrong.push("b500");
    }
    let mut repeated = base.clone();
    let watermark = repeated
        .iter()
        .find(|e| e.name == "Watermark")
        .unwrap()
        .text
        .clone();
    repeated[0].text = watermark;
    let problems = register_problems(&conn, &repeated);
    println!("G2CASE part2 repeated text: {problems:?}");
    if !problems.iter().any(|p| p.contains("repeats")) {
        wrong.push("repeated");
    }
    let mut diverging = base.clone();
    for e in &mut diverging {
        if e.name == "TaskRework" {
            e.text_fn = Some(Some("SELECT 1".to_owned()));
        }
    }
    let problems = register_problems(&conn, &diverging);
    println!("G2CASE part2 text() diverges: {problems:?}");
    if problems.len() != 1
        || !problems[0].starts_with("TaskRework: text() Some(\"SELECT 1\") is not what executes")
    {
        wrong.push("text() diverges");
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The negatives are real: on a read-write connection `SELECT * FROM pragma_optimize(0x10002)` (prefix rule and
/// readonly() both pass) runs ANALYZE and writes sqlite_stat1 (DCT-RR3-500); `/* SELECT */ COMMIT` ends the read
/// transaction (DCT-RR2-401).
#[test]
fn dc_typed_g2_part2_negatives_have_effects() {
    let conn = migrated();
    conn.execute_batch(
        "INSERT INTO projects VALUES('p','/repo',0,'now');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e',NULL,'k','{}','now');",
    )
    .unwrap();
    let stat1 = |c: &Connection| -> i64 {
        c.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name = 'sqlite_stat1'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let sql = "SELECT * FROM pragma_optimize(0x10002)";
    let mut s = conn.prepare(sql).unwrap();
    let ro = s.readonly();
    let before = stat1(&conn);
    let _ = s.raw_query().next();
    drop(s);
    let after = stat1(&conn);
    println!(
        "G2 part 2 effect {sql:?}: prefix-rule passes={} readonly()={ro} sqlite_stat1 tables {before} -> {after}",
        starts_with_select_or_with(sql)
    );
    assert_eq!((ro, before, after), (true, 0, 1));
    conn.execute_batch("BEGIN").unwrap();
    let auto_before = conn.is_autocommit();
    conn.execute_batch("/* SELECT */ COMMIT").unwrap();
    println!(
        "G2 part 2 effect \"/* SELECT */ COMMIT\" inside BEGIN: is_autocommit {auto_before} -> {}",
        conn.is_autocommit()
    );
    assert!(!auto_before && conn.is_autocommit());
}

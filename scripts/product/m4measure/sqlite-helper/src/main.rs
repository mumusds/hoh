//! m4-sqlite: the SQLite helper of the M4 release measurement (docs/adr/ADR-042.md decision 3).
//!
//! It links only the bundled SQLite of `libsqlite3-sys =0.39.1` (3.54.1), never the system library, and opens every
//! source database read-only. Subcommands, each printing one JSON object on stdout:
//!
//! - `version`: `sqlite3_libversion()`, `sqlite3_libversion_number()` and `sqlite3_sourceid()`.
//! - `backup <src> <dst>`: an online backup `sqlite3_backup_init/step(-1)/finish` of `src` (read-only) into the new
//!   file `dst` (refused if it exists), the WAL's committed pages included.
//! - `integrity <db>`: `PRAGMA integrity_check`; exit 0 only when its single row is `ok`.
//! - `readback --fixture <db>`: `user_version`, `journal_mode`, every `sqlite_master` object, the row count of each
//!   table, the largest event `seq` and every `artifacts` row, for the caller to compare and digest.
//!
//! Exit codes: 0 done, 1 a SQLite failure or a failed check, 2 a usage error.

use libsqlite3_sys as ffi;
use std::ffi::{CStr, CString, c_int};
use std::fmt::Write as _;
use std::process::ExitCode;

const USAGE: &str =
    "usage: m4-sqlite version | backup <src> <dst> | integrity <db> | readback --fixture <db>";

/// A parsed command line.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Backup { src: String, dst: String },
    Integrity { db: String },
    Readback { db: String },
}

fn parse(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["version"] => Ok(Command::Version),
        ["backup", src, dst] if !src.is_empty() && !dst.is_empty() => Ok(Command::Backup {
            src: (*src).to_owned(),
            dst: (*dst).to_owned(),
        }),
        ["integrity", db] if !db.is_empty() => Ok(Command::Integrity {
            db: (*db).to_owned(),
        }),
        ["readback", "--fixture", db] if !db.is_empty() => Ok(Command::Readback {
            db: (*db).to_owned(),
        }),
        _ => Err(USAGE.to_owned()),
    }
}

/// One SQLite value as JSON.
enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(usize),
}

fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_value(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Real(r) if r.is_finite() => {
            let _ = write!(out, "{r:?}");
        }
        Value::Real(_) => out.push_str("null"),
        Value::Text(s) => json_string(out, s),
        Value::Blob(n) => {
            let _ = write!(out, "{{\"blob_bytes\":{n}}}");
        }
    }
}

fn json_rows(out: &mut String, rows: &[Vec<Value>]) {
    out.push('[');
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        for (j, v) in row.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            json_value(out, v);
        }
        out.push(']');
    }
    out.push(']');
}

fn cstring(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("{s:?} holds a NUL byte"))
}

/// An open connection, closed on drop.
struct Db {
    raw: *mut ffi::sqlite3,
    path: String,
}

impl Db {
    fn open(path: &str, flags: c_int) -> Result<Db, String> {
        let c_path = cstring(path)?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: c_path is a valid NUL-terminated string; raw receives the handle (or NULL on out-of-memory).
        let rc =
            unsafe { ffi::sqlite3_open_v2(c_path.as_ptr(), &mut raw, flags, std::ptr::null()) };
        let db = Db {
            raw,
            path: path.to_owned(),
        };
        if rc != ffi::SQLITE_OK {
            return Err(format!("open {path}: {}", db.error(rc)));
        }
        Ok(db)
    }

    fn read_only(path: &str) -> Result<Db, String> {
        if !std::path::Path::new(path).is_file() {
            return Err(format!("open {path}: no such file"));
        }
        Db::open(path, ffi::SQLITE_OPEN_READONLY)
    }

    fn error(&self, rc: c_int) -> String {
        if self.raw.is_null() {
            return format!("code {rc}");
        }
        // SAFETY: raw is a connection handle; sqlite3_errmsg returns a NUL-terminated string it owns.
        let msg = unsafe { CStr::from_ptr(ffi::sqlite3_errmsg(self.raw)) };
        format!("code {rc}: {}", msg.to_string_lossy())
    }

    /// Every row of `sql`, which takes no parameters.
    fn rows(&self, sql: &str) -> Result<Vec<Vec<Value>>, String> {
        let c_sql = cstring(sql)?;
        let mut stmt = std::ptr::null_mut();
        // SAFETY: raw is open; c_sql is NUL-terminated (-1: read to the NUL); stmt receives the statement.
        let rc = unsafe {
            ffi::sqlite3_prepare_v2(
                self.raw,
                c_sql.as_ptr(),
                -1,
                &mut stmt,
                std::ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            return Err(format!("{}: prepare {sql}: {}", self.path, self.error(rc)));
        }
        let mut rows = Vec::new();
        let result = loop {
            // SAFETY: stmt is a prepared statement of this connection, finalized below.
            let rc = unsafe { ffi::sqlite3_step(stmt) };
            if rc == ffi::SQLITE_DONE {
                break Ok(rows);
            }
            if rc != ffi::SQLITE_ROW {
                break Err(format!("{}: step {sql}: {}", self.path, self.error(rc)));
            }
            // SAFETY: stmt holds a row; each column index is below the column count.
            let n = unsafe { ffi::sqlite3_column_count(stmt) };
            let mut row = Vec::new();
            for i in 0..n {
                row.push(unsafe { column(stmt, i) });
            }
            rows.push(row);
        };
        // SAFETY: stmt was prepared above and is not used after this.
        unsafe { ffi::sqlite3_finalize(stmt) };
        result
    }

    fn int(&self, sql: &str) -> Result<i64, String> {
        match self.rows(sql)?.as_slice() {
            [row] => match row.as_slice() {
                [Value::Int(i)] => Ok(*i),
                [Value::Null] => Ok(0),
                _ => Err(format!("{}: {sql}: not one integer", self.path)),
            },
            _ => Err(format!("{}: {sql}: not one row", self.path)),
        }
    }

    fn text(&self, sql: &str) -> Result<String, String> {
        match self.rows(sql)?.as_slice() {
            [row] => match row.as_slice() {
                [Value::Text(s)] => Ok(s.clone()),
                _ => Err(format!("{}: {sql}: not one text", self.path)),
            },
            _ => Err(format!("{}: {sql}: not one row", self.path)),
        }
    }
}

/// Column `i` of the current row of `stmt`.
///
/// # Safety
/// `stmt` must hold a row and `i` must be below its column count.
unsafe fn column(stmt: *mut ffi::sqlite3_stmt, i: c_int) -> Value {
    // SAFETY: the caller's contract; text pointers are valid until the next step, and are copied here.
    unsafe {
        match ffi::sqlite3_column_type(stmt, i) {
            ffi::SQLITE_INTEGER => Value::Int(ffi::sqlite3_column_int64(stmt, i)),
            ffi::SQLITE_FLOAT => Value::Real(ffi::sqlite3_column_double(stmt, i)),
            ffi::SQLITE_TEXT => {
                let p = ffi::sqlite3_column_text(stmt, i);
                let n = ffi::sqlite3_column_bytes(stmt, i);
                let bytes = std::slice::from_raw_parts(p, usize::try_from(n).unwrap_or(0));
                Value::Text(String::from_utf8_lossy(bytes).into_owned())
            }
            ffi::SQLITE_BLOB => {
                Value::Blob(usize::try_from(ffi::sqlite3_column_bytes(stmt, i)).unwrap_or(0))
            }
            _ => Value::Null,
        }
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        // SAFETY: raw is this connection's handle (or NULL, which sqlite3_close accepts); every statement is
        // finalized and every backup finished before a Db is dropped.
        unsafe { ffi::sqlite3_close(self.raw) };
    }
}

fn version() -> Result<String, String> {
    // SAFETY: these return static NUL-terminated strings and an integer.
    let (lib, number, source) = unsafe {
        (
            CStr::from_ptr(ffi::sqlite3_libversion()),
            ffi::sqlite3_libversion_number(),
            CStr::from_ptr(ffi::sqlite3_sourceid()),
        )
    };
    let mut out = String::from("{\"libversion\":");
    json_string(&mut out, &lib.to_string_lossy());
    let _ = write!(out, ",\"libversion_number\":{number},\"sourceid\":");
    json_string(&mut out, &source.to_string_lossy());
    out.push('}');
    Ok(out)
}

fn backup(src: &str, dst: &str) -> Result<String, String> {
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(format!("backup: {dst} exists; the copy goes to a new file"));
    }
    let from = Db::read_only(src)?;
    let to = Db::open(dst, ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE)?;
    let main = cstring("main")?;
    // SAFETY: both connections are open and outlive the backup handle, which is finished below.
    let handle =
        unsafe { ffi::sqlite3_backup_init(to.raw, main.as_ptr(), from.raw, main.as_ptr()) };
    if handle.is_null() {
        return Err(format!("backup_init {src} -> {dst}: {}", to.error(0)));
    }
    // SAFETY: handle is live until sqlite3_backup_finish.
    let (step, remaining, pages) = unsafe {
        let step = ffi::sqlite3_backup_step(handle, -1);
        (
            step,
            ffi::sqlite3_backup_remaining(handle),
            ffi::sqlite3_backup_pagecount(handle),
        )
    };
    // SAFETY: handle was returned by sqlite3_backup_init and is not used after this.
    let finish = unsafe { ffi::sqlite3_backup_finish(handle) };
    if step != ffi::SQLITE_DONE {
        return Err(format!("backup_step {src} -> {dst}: {}", to.error(step)));
    }
    if finish != ffi::SQLITE_OK {
        return Err(format!(
            "backup_finish {src} -> {dst}: {}",
            to.error(finish)
        ));
    }
    if remaining != 0 {
        return Err(format!("backup {src} -> {dst}: {remaining} pages remain"));
    }
    Ok(format!("{{\"pages\":{pages},\"remaining\":{remaining}}}"))
}

/// The `PRAGMA integrity_check` rows and whether they are exactly `ok`.
fn integrity(db: &str) -> Result<(String, bool), String> {
    let conn = Db::read_only(db)?;
    let rows = conn.rows("PRAGMA integrity_check")?;
    let ok =
        matches!(rows.as_slice(), [row] if matches!(row.as_slice(), [Value::Text(s)] if s == "ok"));
    let mut out = String::from("{\"integrity_check\":");
    json_rows(&mut out, &rows);
    let _ = write!(out, ",\"ok\":{ok}}}");
    Ok((out, ok))
}

fn readback(db: &str) -> Result<String, String> {
    let conn = Db::read_only(db)?;
    let user_version = conn.int("PRAGMA user_version")?;
    let journal_mode = conn.text("PRAGMA journal_mode")?;
    let objects =
        conn.rows("SELECT type, name, tbl_name FROM sqlite_master ORDER BY type, name")?;
    let mut out = format!("{{\"user_version\":{user_version},\"journal_mode\":");
    json_string(&mut out, &journal_mode);
    out.push_str(",\"schema\":");
    json_rows(&mut out, &objects);
    out.push_str(",\"tables\":{");
    let tables: Vec<String> = objects
        .iter()
        .filter_map(|row| match row.as_slice() {
            [Value::Text(kind), Value::Text(name), _]
                if kind == "table" && !name.starts_with("sqlite_") =>
            {
                Some(name.clone())
            }
            _ => None,
        })
        .collect();
    for (i, table) in tables.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let quoted = table.replace('"', "\"\"");
        let n = conn.int(&format!("SELECT count(*) FROM \"{quoted}\""))?;
        json_string(&mut out, table);
        let _ = write!(out, ":{n}");
    }
    out.push('}');
    let has = |name: &str| tables.iter().any(|t| t == name);
    if has("events") {
        let max_seq = conn.int("SELECT max(seq) FROM events")?;
        let _ = write!(out, ",\"max_seq\":{max_seq}");
    } else {
        out.push_str(",\"max_seq\":null");
    }
    out.push_str(",\"artifacts\":");
    if has("artifacts") {
        let rows = conn.rows(
            "SELECT artifact_id, sha256, path, bytes, mime FROM artifacts ORDER BY artifact_id",
        )?;
        json_rows(&mut out, &rows);
    } else {
        out.push_str("null");
    }
    out.push('}');
    Ok(out)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse(&args) {
        Ok(command) => command,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Version => version().map(|out| (out, true)),
        Command::Backup { src, dst } => backup(&src, &dst).map(|out| (out, true)),
        Command::Integrity { db } => integrity(&db),
        Command::Readback { db } => readback(&db).map(|out| (out, true)),
    };
    match result {
        Ok((out, ok)) => {
            println!("{out}");
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("m4-sqlite: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn parse_takes_each_subcommand_and_refuses_the_rest() {
        assert_eq!(parse(&words("version")), Ok(Command::Version));
        assert_eq!(
            parse(&words("backup a b")),
            Ok(Command::Backup {
                src: "a".into(),
                dst: "b".into()
            })
        );
        assert_eq!(
            parse(&words("integrity a")),
            Ok(Command::Integrity { db: "a".into() })
        );
        assert_eq!(
            parse(&words("readback --fixture a")),
            Ok(Command::Readback { db: "a".into() })
        );
        for bad in [
            "",
            "version x",
            "backup a",
            "backup a b c",
            "integrity",
            "readback a",
            "readback --fixture",
            "readback --other a",
            "vacuum a",
        ] {
            assert_eq!(parse(&words(bad)), Err(USAGE.to_owned()), "{bad:?}");
        }
        assert!(parse(&["backup".into(), String::new(), "b".into()]).is_err());
    }

    #[test]
    fn json_string_escapes_quotes_and_controls() {
        let mut out = String::new();
        json_string(&mut out, "a\"b\\c\n\u{1}");
        assert_eq!(out, "\"a\\\"b\\\\c\\n\\u0001\"");
    }
}

//! m4-sqlite: the SQLite helper of the M4 release measurement (docs/adr/ADR-042.md decision 3, CR-042).
//!
//! It links only the bundled SQLite of `libsqlite3-sys =0.39.1` (3.54.1), never the system library, and opens every
//! source database read-only. A member of the fixture identity file set: it only reads back, generically. Candidate
//! side queries and digests are computed outside it (Q-helper-freeze). Subcommands, each printing one JSON object:
//!
//! - `version`: `sqlite3_libversion()`, `sqlite3_libversion_number()` and `sqlite3_sourceid()`.
//! - `backup --immutable <src> <dst>`: an online backup `sqlite3_backup_init/step(-1)/finish` of `src`, opened as the
//!   URI `file:<src>?immutable=1` read-only (no lock, no WAL opened: the main file is the snapshot), into the new file
//!   `dst` (refused if it exists).
//! - `integrity <db>`: `PRAGMA integrity_check` of `db` opened read-only; exit 0 only when its single row is `ok`.
//! - `readback --fixture --immutable <db> --ranges <file> --objects <dir>`: the old-schema fixture read back from `db`
//!   opened as `file:<db>?immutable=1` read-only: header bytes 18 and 19, `user_version`, every `sqlite_master`
//!   object, each table's rows, the largest event seq and the events sequence, events by kind, runs, tasks, attempts,
//!   effects, candidates and reports by state, the outbox by event kind, recipient and state, the specifications and
//!   their `spec.changed` events, each iteration's start and close seq, each attempt's fixture events (`adapter.item`)
//!   with its end, the artifact rows and their references, every object file under `dir` (path, bytes, sha256) against
//!   the artifact rows, and, for each `before after` line of the ranges file, the events of seq range `(before, after]`
//!   recomputed: rows, bytes (the UTF-8 bytes of `event_id`, `kind` and `payload_json`), and the fixture's own.
//! - `select --readonly|--immutable <db> <sql>`: one statement that SQLite reports read-only and the authorizer allows
//!   (SELECT, reads, functions, recursive CTEs: no PRAGMA, ATTACH or write), run on `db` opened read-only (plainly, or
//!   as an immutable URI); `{"columns": [...], "rows": [[...], ...]}`, a BLOB as `{"blob_hex": "..."}`.
//!
//! Exit codes: 0 done, 1 a SQLite failure or a failed check, 2 a usage error.

use libsqlite3_sys as ffi;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt::Write as _;
use std::process::ExitCode;

const USAGE: &str = "usage: m4-sqlite version | backup --immutable <src> <dst> | integrity <db> | \
     readback --fixture --immutable <db> --ranges <file> --objects <dir> | \
     select --readonly|--immutable <db> <sql>";

/// How a source database is opened.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Open {
    /// `SQLITE_OPEN_READONLY` on the path.
    ReadOnly,
    /// `SQLITE_OPEN_READONLY | SQLITE_OPEN_URI` on `file:<path>?immutable=1`.
    Immutable,
}

/// A parsed command line.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Backup {
        src: String,
        dst: String,
    },
    Integrity {
        db: String,
    },
    Readback {
        db: String,
        ranges: String,
        objects: String,
    },
    Select {
        open: Open,
        db: String,
        sql: String,
    },
}

fn parse(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let given = |s: &&str| !s.is_empty();
    match words.as_slice() {
        ["version"] => Ok(Command::Version),
        ["backup", "--immutable", src, dst] if given(src) && given(dst) => Ok(Command::Backup {
            src: (*src).to_owned(),
            dst: (*dst).to_owned(),
        }),
        ["integrity", db] if given(db) => Ok(Command::Integrity {
            db: (*db).to_owned(),
        }),
        [
            "readback",
            "--fixture",
            "--immutable",
            db,
            "--ranges",
            ranges,
            "--objects",
            objects,
        ] if given(db) && given(ranges) && given(objects) => Ok(Command::Readback {
            db: (*db).to_owned(),
            ranges: (*ranges).to_owned(),
            objects: (*objects).to_owned(),
        }),
        ["select", mode @ ("--readonly" | "--immutable"), db, sql] if given(db) && given(sql) => {
            Ok(Command::Select {
                open: if *mode == "--readonly" {
                    Open::ReadOnly
                } else {
                    Open::Immutable
                },
                db: (*db).to_owned(),
                sql: (*sql).to_owned(),
            })
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// SHA-256 (FIPS 180-4), for the object files and the digests of the readback (the helper's only dependency is
/// libsqlite3-sys, so it carries its own).
struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    filled: usize,
    length: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Sha256 {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            filled: 0,
            length: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.filled).min(data.len());
            self.block[self.filled..self.filled + take].copy_from_slice(&data[..take]);
            self.filled += take;
            data = &data[take..];
            if self.filled == 64 {
                Sha256::compress(&mut self.state, &self.block);
                self.filled = 0;
            }
        }
    }

    fn hex(mut self) -> String {
        let bits = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        while self.filled != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.state {
            let _ = write!(out, "{word:08x}");
        }
        out
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.hex()
}

/// The sha256 and size of a regular file, read in blocks.
fn sha256_file(path: &std::path::Path) -> Result<(String, u64), String> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n: u64 = 0;
    loop {
        let got = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if got == 0 {
            break;
        }
        h.update(&buf[..got]);
        n += got as u64;
    }
    Ok((h.hex(), n))
}

/// One SQLite value as JSON.
#[derive(Debug, Clone, PartialEq)]
enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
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
        Value::Blob(b) => {
            out.push_str("{\"blob_hex\":\"");
            for byte in b {
                let _ = write!(out, "{byte:02x}");
            }
            out.push_str("\"}");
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

/// `{"<k>": <n>, ...}` of rows `[key..., count]`: the key columns joined by `/`.
fn json_counts(out: &mut String, rows: &[Vec<Value>]) {
    out.push('{');
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let (count, keys) = row
            .split_last()
            .map_or((&Value::Null, &[][..]), |(c, k)| (c, k));
        let key: Vec<String> = keys
            .iter()
            .map(|v| match v {
                Value::Null => "null".to_owned(),
                Value::Int(i) => i.to_string(),
                Value::Text(s) => s.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        json_string(out, &key.join("/"));
        out.push(':');
        json_value(out, count);
    }
    out.push('}');
}

fn cstring(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("{s:?} holds a NUL byte"))
}

/// The URI of a path, each byte outside the unreserved set and `/` percent-encoded (RFC 3986; sqlite3.c's URI
/// parser decodes `%HH`), with `immutable=1`.
fn immutable_uri(path: &str) -> String {
    let mut out = String::from("file:");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out.push_str("?immutable=1");
    out
}

/// An open connection, closed on drop.
struct Db {
    raw: *mut ffi::sqlite3,
    path: String,
}

impl Db {
    fn open_with(name: &str, path: &str, flags: c_int) -> Result<Db, String> {
        let c_name = cstring(name)?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: c_name is a valid NUL-terminated string; raw receives the handle (or NULL on out-of-memory).
        let rc =
            unsafe { ffi::sqlite3_open_v2(c_name.as_ptr(), &mut raw, flags, std::ptr::null()) };
        let db = Db {
            raw,
            path: path.to_owned(),
        };
        if rc != ffi::SQLITE_OK {
            return Err(format!("open {path}: {}", db.error(rc)));
        }
        Ok(db)
    }

    /// `path` opened read-only (plainly or immutable); a missing or non-regular file is refused first.
    fn source(path: &str, open: Open) -> Result<Db, String> {
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_file() => {}
            Ok(_) => return Err(format!("open {path}: not a regular file")),
            Err(e) => return Err(format!("open {path}: {e}")),
        }
        match open {
            Open::ReadOnly => Db::open_with(path, path, ffi::SQLITE_OPEN_READONLY),
            Open::Immutable => Db::open_with(
                &immutable_uri(path),
                path,
                ffi::SQLITE_OPEN_READONLY | ffi::SQLITE_OPEN_URI,
            ),
        }
    }

    fn error(&self, rc: c_int) -> String {
        if self.raw.is_null() {
            return format!("code {rc}");
        }
        // SAFETY: raw is a connection handle; sqlite3_errmsg returns a NUL-terminated string it owns.
        let msg = unsafe { CStr::from_ptr(ffi::sqlite3_errmsg(self.raw)) };
        format!("code {rc}: {}", msg.to_string_lossy())
    }

    /// The column names and every row of `sql` (one statement, the integer `params` bound in order).
    fn query(&self, sql: &str, params: &[i64]) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
        let c_sql = cstring(sql)?;
        let mut stmt = std::ptr::null_mut();
        let mut tail: *const c_char = std::ptr::null();
        // SAFETY: raw is open; c_sql is NUL-terminated (-1: read to the NUL); stmt receives the statement, tail the
        // rest of the text.
        let rc =
            unsafe { ffi::sqlite3_prepare_v2(self.raw, c_sql.as_ptr(), -1, &mut stmt, &mut tail) };
        if rc != ffi::SQLITE_OK {
            return Err(format!("{}: prepare {sql}: {}", self.path, self.error(rc)));
        }
        let result = Stmt(stmt).rows(self, sql, params, tail);
        // SAFETY: stmt was prepared above (or is NULL for an empty text, which finalize accepts) and is not used after.
        unsafe { ffi::sqlite3_finalize(stmt) };
        result
    }

    fn rows(&self, sql: &str) -> Result<Vec<Vec<Value>>, String> {
        Ok(self.query(sql, &[])?.1)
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

/// A prepared statement of a `Db` (finalized by `Db::query`).
struct Stmt(*mut ffi::sqlite3_stmt);

impl Stmt {
    fn rows(
        &self,
        db: &Db,
        sql: &str,
        params: &[i64],
        tail: *const c_char,
    ) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
        let stmt = self.0;
        if stmt.is_null() {
            return Err(format!("{}: {sql}: no statement", db.path));
        }
        // SAFETY: tail points into the NUL-terminated text prepared (or is NULL).
        let rest = if tail.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(tail) }
                .to_string_lossy()
                .into_owned()
        };
        if !rest
            .trim_matches(|c: char| c.is_whitespace() || c == ';')
            .is_empty()
        {
            return Err(format!("{}: {sql}: more than one statement", db.path));
        }
        for (i, p) in params.iter().enumerate() {
            let index = c_int::try_from(i + 1).map_err(|_| "too many parameters".to_owned())?;
            // SAFETY: stmt is a prepared statement; index is in 1..=params.len().
            let rc = unsafe { ffi::sqlite3_bind_int64(stmt, index, *p) };
            if rc != ffi::SQLITE_OK {
                return Err(format!("{}: bind {sql}: {}", db.path, db.error(rc)));
            }
        }
        // SAFETY: stmt is a prepared statement of this connection.
        let n = unsafe { ffi::sqlite3_column_count(stmt) };
        let mut columns = Vec::new();
        for i in 0..n {
            // SAFETY: i is below the column count; the name is a NUL-terminated string valid until finalize.
            let name = unsafe { ffi::sqlite3_column_name(stmt, i) };
            columns.push(if name.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(name) }
                    .to_string_lossy()
                    .into_owned()
            });
        }
        let mut rows = Vec::new();
        loop {
            // SAFETY: stmt is a prepared statement of this connection.
            let rc = unsafe { ffi::sqlite3_step(stmt) };
            if rc == ffi::SQLITE_DONE {
                return Ok((columns, rows));
            }
            if rc != ffi::SQLITE_ROW {
                return Err(format!("{}: step {sql}: {}", db.path, db.error(rc)));
            }
            let mut row = Vec::with_capacity(columns.len());
            for i in 0..n {
                // SAFETY: stmt holds a row and i is below its column count.
                row.push(unsafe { column(stmt, i) });
            }
            rows.push(row);
        }
    }
}

/// Column `i` of the current row of `stmt`.
///
/// # Safety
/// `stmt` must hold a row and `i` must be below its column count.
unsafe fn column(stmt: *mut ffi::sqlite3_stmt, i: c_int) -> Value {
    // SAFETY: the caller's contract; text and blob pointers are valid until the next step, and are copied here.
    unsafe {
        match ffi::sqlite3_column_type(stmt, i) {
            ffi::SQLITE_INTEGER => Value::Int(ffi::sqlite3_column_int64(stmt, i)),
            ffi::SQLITE_FLOAT => Value::Real(ffi::sqlite3_column_double(stmt, i)),
            ffi::SQLITE_TEXT => {
                let p = ffi::sqlite3_column_text(stmt, i);
                let n = usize::try_from(ffi::sqlite3_column_bytes(stmt, i)).unwrap_or(0);
                let bytes = if p.is_null() || n == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(p, n)
                };
                Value::Text(String::from_utf8_lossy(bytes).into_owned())
            }
            ffi::SQLITE_BLOB => {
                let p = ffi::sqlite3_column_blob(stmt, i).cast::<u8>();
                let n = usize::try_from(ffi::sqlite3_column_bytes(stmt, i)).unwrap_or(0);
                Value::Blob(if p.is_null() || n == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(p, n).to_vec()
                })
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
    let from = Db::source(src, Open::Immutable)?;
    let to = Db::open_with(
        dst,
        dst,
        ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE,
    )?;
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
    Ok(format!(
        "{{\"source\":\"immutable\",\"pages\":{pages},\"remaining\":{remaining}}}"
    ))
}

/// The `PRAGMA integrity_check` rows and whether they are exactly `ok`.
fn integrity(db: &str) -> Result<(String, bool), String> {
    let conn = Db::source(db, Open::ReadOnly)?;
    let rows = conn.rows("PRAGMA integrity_check")?;
    let ok =
        matches!(rows.as_slice(), [row] if matches!(row.as_slice(), [Value::Text(s)] if s == "ok"));
    let mut out = String::from("{\"integrity_check\":");
    json_rows(&mut out, &rows);
    let _ = write!(out, ",\"ok\":{ok}}}");
    Ok((out, ok))
}

/// The authorizer of `select`: only reading (SELECT, column reads, functions, recursive CTEs).
extern "C" fn read_only_authorizer(
    _user: *mut c_void,
    action: c_int,
    _a: *const c_char,
    _b: *const c_char,
    _c: *const c_char,
    _d: *const c_char,
) -> c_int {
    match action {
        ffi::SQLITE_SELECT | ffi::SQLITE_READ | ffi::SQLITE_FUNCTION | ffi::SQLITE_RECURSIVE => {
            ffi::SQLITE_OK
        }
        _ => ffi::SQLITE_DENY,
    }
}

fn select(open: Open, db: &str, sql: &str) -> Result<String, String> {
    let conn = Db::source(db, open)?;
    // SAFETY: conn.raw is open; the callback is a plain function that ignores its user pointer.
    let rc = unsafe {
        ffi::sqlite3_set_authorizer(conn.raw, Some(read_only_authorizer), std::ptr::null_mut())
    };
    if rc != ffi::SQLITE_OK {
        return Err(format!("{db}: set_authorizer: {}", conn.error(rc)));
    }
    let c_sql = cstring(sql)?;
    let mut stmt = std::ptr::null_mut();
    let mut tail: *const c_char = std::ptr::null();
    // SAFETY: as in Db::query.
    let rc = unsafe { ffi::sqlite3_prepare_v2(conn.raw, c_sql.as_ptr(), -1, &mut stmt, &mut tail) };
    if rc != ffi::SQLITE_OK {
        return Err(format!("{db}: prepare: {}", conn.error(rc)));
    }
    let statement = Stmt(stmt);
    // SAFETY: stmt is NULL (refused below) or a prepared statement of this connection.
    let readonly = !stmt.is_null() && unsafe { ffi::sqlite3_stmt_readonly(stmt) } != 0;
    let result = if readonly {
        statement.rows(&conn, sql, &[], tail)
    } else {
        Err(format!("{db}: not one read-only statement: {sql}"))
    };
    // SAFETY: stmt was prepared above and is not used after this.
    unsafe { ffi::sqlite3_finalize(stmt) };
    let (columns, rows) = result?;
    let mut out = String::from("{\"columns\":[");
    for (i, c) in columns.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_string(&mut out, c);
    }
    out.push_str("],\"rows\":");
    json_rows(&mut out, &rows);
    out.push('}');
    Ok(out)
}

/// Bytes 18 and 19 of the database header (file format write and read versions; 2 and 2 is WAL), read from the file.
fn header_bytes(db: &str) -> Result<(u8, u8), String> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(db).map_err(|e| format!("{db}: {e}"))?;
    let mut header = [0u8; 100];
    f.read_exact(&mut header)
        .map_err(|e| format!("{db}: header: {e}"))?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(format!("{db}: not a SQLite 3 database file"));
    }
    Ok((header[18], header[19]))
}

/// The `before after` lines of a ranges file.
fn read_ranges(path: &str) -> Result<Vec<(i64, i64)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let parts: Vec<&str> = line.split(' ').collect();
        let pair = match parts.as_slice() {
            [a, b] => a.parse::<i64>().ok().zip(b.parse::<i64>().ok()),
            _ => None,
        };
        match pair {
            Some((a, b)) if 0 <= a && a <= b => out.push((a, b)),
            _ => {
                return Err(format!(
                    "{path}:{}: not `before after` with 0 <= before <= after",
                    n + 1
                ));
            }
        }
    }
    Ok(out)
}

/// Every regular file under `dir` (relative path, bytes, sha256), sorted; a symbolic link or another file type is an
/// error (an object store holds regular files only).
fn object_files(dir: &std::path::Path) -> Result<Vec<(String, u64, String)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", d.display()))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let rel = path
                    .strip_prefix(dir)
                    .map_err(|_| format!("{}: outside {}", path.display(), dir.display()))?
                    .to_str()
                    .ok_or_else(|| format!("{}: not UTF-8", path.display()))?
                    .to_owned();
                let (sha, bytes) = sha256_file(&path)?;
                out.push((rel, bytes, sha));
            } else {
                return Err(format!("{}: not a regular file", path.display()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The SQL queries of the readback, by name: each runs on the immutable fixture copy.
const COUNTS: [(&str, &str); 10] = [
    (
        "events_by_kind",
        "SELECT kind, count(*) FROM events GROUP BY kind ORDER BY kind",
    ),
    (
        "runs_by_state",
        "SELECT state, count(*) FROM runs GROUP BY state ORDER BY state",
    ),
    (
        "tasks_by_role_state",
        "SELECT role, state, count(*) FROM tasks GROUP BY role, state ORDER BY role, state",
    ),
    (
        "tasks_by_run_state",
        "SELECT r.state, t.state, count(*) FROM tasks t JOIN runs r ON r.run_id = t.run_id GROUP BY 1, 2 \
         ORDER BY 1, 2",
    ),
    (
        "attempts_by_state",
        "SELECT state, count(*) FROM attempts GROUP BY state ORDER BY state",
    ),
    (
        "effects_by_state",
        "SELECT state, count(*) FROM effects GROUP BY state ORDER BY state",
    ),
    (
        "outbox_by_kind_recipient_state",
        "SELECT coalesce(e.kind, 'no-event'), o.recipient_role, o.state, count(*) FROM outbox o \
         LEFT JOIN events e ON e.seq = o.event_seq GROUP BY 1, 2, 3 ORDER BY 1, 2, 3",
    ),
    (
        "candidates_by_state",
        "SELECT state, count(*) FROM candidates GROUP BY state ORDER BY state",
    ),
    (
        "reports_by_role_status_state",
        "SELECT role, status, state, count(*) FROM independent_reports GROUP BY role, status, state \
         ORDER BY role, status, state",
    ),
    (
        "artifacts_by_bytes",
        "SELECT bytes, count(*) FROM artifacts GROUP BY bytes ORDER BY bytes",
    ),
];

/// Each iteration of each run: closed by its `iteration.completed` event (the close seq), started after the previous
/// close of the run, the first after the run's `plan.imported`.
const ITERATIONS: &str = "WITH closes AS (SELECT run_id, seq, \
     json_extract(payload_json, '$.iteration') AS number, json_extract(payload_json, '$.candidate_id') AS candidate, \
     json_extract(payload_json, '$.verdict') AS verdict FROM events WHERE kind = 'iteration.completed') \
     SELECT c.run_id, c.number, c.candidate, c.verdict, \
     coalesce(lag(c.seq) OVER (PARTITION BY c.run_id ORDER BY c.seq), \
              (SELECT min(p.seq) FROM events p WHERE p.run_id = c.run_id AND p.kind = 'plan.imported')) AS start_seq, \
     c.seq AS close_seq, \
     (SELECT i.iteration_id FROM iterations i WHERE i.run_id = c.run_id AND i.number = c.number) AS iteration_id \
     FROM closes c ORDER BY c.run_id, c.seq";

/// Each attempt that carries fixture events (`adapter.item`, the kind of the fixture driver's own events,
/// scripts/product/m4measure/fixture/m4_fixture.rs): its task's role and run, its state, its fixture events (rows,
/// bytes, the first and last seq), its last `attempt.moved` (seq and target state: its end, written in the same
/// transaction as the fixture events it carried), and the candidate it froze (its `candidate_ready`) or reported on
/// (its `independent_reports` row). Each kind is scanned once (no correlated scan of `events` per attempt).
const ATTEMPTS: &str = "WITH f AS MATERIALIZED (SELECT json_extract(payload_json, '$.attempt_id') AS attempt_id, \
     count(*) AS rows, sum(octet_length(event_id) + octet_length(kind) + octet_length(payload_json)) AS bytes, \
     min(seq) AS first_seq, max(seq) AS last_seq FROM events WHERE kind = 'adapter.item' GROUP BY 1), \
     moved AS MATERIALIZED (SELECT json_extract(payload_json, '$.attempt_id') AS attempt_id, max(seq) AS seq \
       FROM events WHERE kind = 'attempt.moved' GROUP BY 1), \
     ready AS MATERIALIZED (SELECT json_extract(payload_json, '$.attempt_id') AS attempt_id, \
       json_extract(payload_json, '$.candidate_id') AS candidate FROM events WHERE kind = 'candidate_ready') \
     SELECT f.attempt_id, t.role, t.run_id, a.state, f.rows, f.bytes, f.first_seq, f.last_seq, \
     mv.seq AS ended_seq, json_extract(m.payload_json, '$.to') AS ended_to, \
     coalesce(r.candidate_id, rd.candidate) AS candidate \
     FROM f LEFT JOIN attempts a ON a.attempt_id = f.attempt_id LEFT JOIN tasks t ON t.task_id = a.task_id \
     LEFT JOIN moved mv ON mv.attempt_id = f.attempt_id LEFT JOIN events m ON m.seq = mv.seq \
     LEFT JOIN ready rd ON rd.attempt_id = f.attempt_id \
     LEFT JOIN independent_reports r ON r.attempt_id = f.attempt_id ORDER BY f.first_seq";

/// The references of artifact rows by `attempt.artifacts` events.
const REFERENCES: &str = "SELECT e.seq, json_extract(e.payload_json, '$.attempt_id'), \
     json_extract(j.value, '$.artifact_id') FROM events e, json_each(e.payload_json, '$.items') j \
     WHERE e.kind = 'attempt.artifacts' ORDER BY e.seq, j.key";

/// The events of one seq range: rows, bytes, and the fixture's own rows and bytes.
const RANGE: &str = "SELECT count(*), \
     coalesce(sum(octet_length(event_id) + octet_length(kind) + octet_length(payload_json)), 0), \
     coalesce(sum(kind = 'adapter.item'), 0), \
     coalesce(sum(CASE WHEN kind = 'adapter.item' THEN octet_length(event_id) + octet_length(kind) \
        + octet_length(payload_json) ELSE 0 END), 0), min(seq), max(seq) FROM events WHERE seq > ?1 AND seq <= ?2";

fn push_key(out: &mut String, first: &mut bool, key: &str) {
    if !*first {
        out.push(',');
    }
    *first = false;
    json_string(out, key);
    out.push(':');
}

fn readback(db: &str, ranges: &str, objects: &str) -> Result<String, String> {
    let (write_version, read_version) = header_bytes(db)?;
    let ranges = read_ranges(ranges)?;
    let files = object_files(std::path::Path::new(objects))?;
    let conn = Db::source(db, Open::Immutable)?;
    let mut out = String::from("{");
    let mut first = true;
    push_key(&mut out, &mut first, "header");
    let _ = write!(
        out,
        "{{\"write_version\":{write_version},\"read_version\":{read_version}}}"
    );
    let user_version = conn.int("PRAGMA user_version")?;
    push_key(&mut out, &mut first, "user_version");
    let _ = write!(out, "{user_version}");
    // Under immutable=1 this is not the header's reading (CR042-402): recorded, never judged.
    push_key(&mut out, &mut first, "journal_mode_immutable");
    json_string(&mut out, &conn.text("PRAGMA journal_mode")?);
    let schema = conn.rows("SELECT type, name, tbl_name FROM sqlite_master ORDER BY type, name")?;
    push_key(&mut out, &mut first, "schema");
    json_rows(&mut out, &schema);
    let tables: Vec<String> = schema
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
    push_key(&mut out, &mut first, "tables");
    out.push('{');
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
    for needed in [
        "events",
        "runs",
        "tasks",
        "attempts",
        "effects",
        "outbox",
        "artifacts",
        "iterations",
        "specs",
        "candidates",
        "independent_reports",
    ] {
        if !has(needed) {
            return Err(format!("{db}: no table {needed}: not an old-schema store"));
        }
    }
    push_key(&mut out, &mut first, "max_seq");
    let max_seq = conn.int("SELECT max(seq) FROM events")?;
    let _ = write!(out, "{max_seq}");
    push_key(&mut out, &mut first, "events_sequence");
    let sequence = conn.rows("SELECT seq FROM sqlite_sequence WHERE name = 'events'")?;
    json_value(
        &mut out,
        sequence
            .first()
            .and_then(|r| r.first())
            .unwrap_or(&Value::Null),
    );
    for (name, sql) in COUNTS {
        push_key(&mut out, &mut first, name);
        json_counts(&mut out, &conn.rows(sql)?);
    }
    push_key(&mut out, &mut first, "specs");
    json_rows(
        &mut out,
        &conn.rows("SELECT spec_id, sha256, revision FROM specs ORDER BY revision")?,
    );
    push_key(&mut out, &mut first, "spec_changes");
    json_rows(
        &mut out,
        &conn.rows(
            "SELECT seq, run_id, payload_json FROM events WHERE kind = 'spec.changed' ORDER BY seq",
        )?,
    );
    push_key(&mut out, &mut first, "iterations");
    json_rows(&mut out, &conn.rows(ITERATIONS)?);
    push_key(&mut out, &mut first, "iteration_rows_unclosed");
    json_rows(
        &mut out,
        &conn.rows(
            "SELECT i.iteration_id, i.run_id, i.number FROM iterations i WHERE NOT EXISTS (SELECT 1 FROM events e \
             WHERE e.kind = 'iteration.completed' AND e.run_id = i.run_id \
             AND json_extract(e.payload_json, '$.iteration') = i.number) ORDER BY i.run_id, i.number",
        )?,
    );
    push_key(&mut out, &mut first, "fixture_attempts");
    json_rows(&mut out, &conn.rows(ATTEMPTS)?);
    // The artifact rows: their count, bytes and digest (sha256 of the sorted lines `artifact_id sha256 path bytes
    // mime`), and the object files against them by path.
    let artifacts = conn.rows(
        "SELECT artifact_id, sha256, path, bytes, mime FROM artifacts ORDER BY artifact_id",
    )?;
    let mut lines = Vec::with_capacity(artifacts.len());
    let mut by_path: BTreeMap<String, (String, i64)> = BTreeMap::new();
    let mut total: i64 = 0;
    for row in &artifacts {
        let text = |i: usize| row.get(i).and_then(Value::as_text).unwrap_or_default();
        let bytes = row.get(3).and_then(Value::as_int).unwrap_or(-1);
        total += bytes.max(0);
        lines.push(format!(
            "{} {} {} {bytes} {}\n",
            text(0),
            text(1),
            text(2),
            text(4)
        ));
        by_path.insert(text(2).to_owned(), (text(1).to_owned(), bytes));
    }
    lines.sort();
    push_key(&mut out, &mut first, "artifacts");
    let _ = write!(
        out,
        "{{\"rows\":{},\"bytes\":{total},\"digest\":\"{}\"}}",
        artifacts.len(),
        sha256_hex(lines.concat().as_bytes())
    );
    // The object files: every file under the objects directory, by its path relative to the project
    // (`.hoh/objects/...`, as artifact rows name them).
    let mut listed = Vec::with_capacity(files.len());
    let mut unregistered = Vec::new();
    let mut mismatched = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut file_bytes: u64 = 0;
    for (rel, bytes, sha) in &files {
        let path = format!(".hoh/objects/{rel}");
        listed.push(format!("{path} {bytes} {sha}\n"));
        file_bytes += bytes;
        match by_path.get(&path) {
            Some((want, size)) => {
                seen.insert(path.clone());
                if want != sha || u64::try_from(*size).ok() != Some(*bytes) {
                    mismatched.push(vec![
                        Value::Text(path),
                        Value::Int(i64::try_from(*bytes).unwrap_or(-1)),
                        Value::Text(sha.clone()),
                    ]);
                }
            }
            None => unregistered.push(vec![
                Value::Text(path),
                Value::Int(i64::try_from(*bytes).unwrap_or(-1)),
                Value::Text(sha.clone()),
            ]),
        }
    }
    let missing: Vec<Vec<Value>> = by_path
        .keys()
        .filter(|p| !seen.contains(*p))
        .map(|p| vec![Value::Text(p.clone())])
        .collect();
    push_key(&mut out, &mut first, "objects");
    let _ = write!(
        out,
        "{{\"files\":{},\"bytes\":{file_bytes},\"digest\":\"{}\",\"unregistered\":",
        files.len(),
        sha256_hex(listed.concat().as_bytes())
    );
    json_rows(&mut out, &unregistered);
    out.push_str(",\"mismatched\":");
    json_rows(&mut out, &mismatched);
    out.push_str(",\"missing\":");
    json_rows(&mut out, &missing);
    out.push('}');
    // References: each `attempt.artifacts` item names an artifact row; the rows no such item names, by size.
    let references = conn.rows(REFERENCES)?;
    let ids: std::collections::BTreeSet<&str> = artifacts
        .iter()
        .filter_map(|r| r.first().and_then(Value::as_text))
        .collect();
    let named: std::collections::BTreeSet<&str> = references
        .iter()
        .filter_map(|r| r.get(2).and_then(Value::as_text))
        .collect();
    let dangling: Vec<Vec<Value>> = references
        .iter()
        .filter(|r| {
            r.get(2)
                .and_then(Value::as_text)
                .is_none_or(|id| !ids.contains(id))
        })
        .cloned()
        .collect();
    let mut unreferenced: BTreeMap<i64, i64> = BTreeMap::new();
    for row in &artifacts {
        if let Some(id) = row.first().and_then(Value::as_text)
            && !named.contains(id)
        {
            *unreferenced
                .entry(row.get(3).and_then(Value::as_int).unwrap_or(-1))
                .or_default() += 1;
        }
    }
    let mut referenced_by_bytes: BTreeMap<i64, i64> = BTreeMap::new();
    for row in &artifacts {
        if let Some(id) = row.first().and_then(Value::as_text)
            && named.contains(id)
        {
            *referenced_by_bytes
                .entry(row.get(3).and_then(Value::as_int).unwrap_or(-1))
                .or_default() += 1;
        }
    }
    let counts = |m: &BTreeMap<i64, i64>| -> Vec<Vec<Value>> {
        m.iter()
            .map(|(k, v)| vec![Value::Int(*k), Value::Int(*v)])
            .collect()
    };
    push_key(&mut out, &mut first, "references");
    let _ = write!(
        out,
        "{{\"items\":{},\"rows_named\":{},\"dangling\":",
        references.len(),
        named.len()
    );
    json_rows(&mut out, &dangling);
    out.push_str(",\"referenced_by_bytes\":");
    json_counts(&mut out, &counts(&referenced_by_bytes));
    out.push_str(",\"unreferenced_by_bytes\":");
    json_counts(&mut out, &counts(&unreferenced));
    out.push('}');
    // The ranges of the batch report, recomputed.
    push_key(&mut out, &mut first, "ranges");
    let mut rows = Vec::with_capacity(ranges.len());
    for (before, after) in &ranges {
        let (_, got) = conn.query(RANGE, &[*before, *after])?;
        let mut row = vec![Value::Int(*before), Value::Int(*after)];
        row.extend(got.into_iter().next().unwrap_or_default());
        rows.push(row);
    }
    json_rows(&mut out, &rows);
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
        Command::Readback {
            db,
            ranges,
            objects,
        } => readback(&db, &ranges, &objects).map(|out| (out, true)),
        Command::Select { open, db, sql } => select(open, &db, &sql).map(|out| (out, true)),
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
            parse(&words("backup --immutable a b")),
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
            parse(&words(
                "readback --fixture --immutable a --ranges r --objects o"
            )),
            Ok(Command::Readback {
                db: "a".into(),
                ranges: "r".into(),
                objects: "o".into()
            })
        );
        assert_eq!(
            parse(&[
                "select".into(),
                "--readonly".into(),
                "a".into(),
                "SELECT 1".into()
            ]),
            Ok(Command::Select {
                open: Open::ReadOnly,
                db: "a".into(),
                sql: "SELECT 1".into()
            })
        );
        assert_eq!(
            parse(&words("select --immutable a x")),
            Ok(Command::Select {
                open: Open::Immutable,
                db: "a".into(),
                sql: "x".into()
            })
        );
        for bad in [
            "",
            "version x",
            "backup a b",
            "backup --immutable a",
            "backup --immutable a b c",
            "integrity",
            "readback --fixture a",
            "readback --fixture --immutable a",
            "readback --fixture --immutable a --objects o --ranges r",
            "readback --other --immutable a --ranges r --objects o",
            "select a x",
            "select --write a x",
            "select --readonly a",
            "vacuum a",
        ] {
            assert_eq!(parse(&words(bad)), Err(USAGE.to_owned()), "{bad:?}");
        }
        assert!(parse(&["integrity".into(), String::new()]).is_err());
    }

    #[test]
    fn json_string_escapes_quotes_and_controls() {
        let mut out = String::new();
        json_string(&mut out, "a\"b\\c\n\u{1}");
        assert_eq!(out, "\"a\\\"b\\\\c\\n\\u0001\"");
    }

    #[test]
    fn sha256_matches_the_fips_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let mut h = Sha256::new();
        for _ in 0..1000 {
            h.update(&[b'a'; 1000]);
        }
        assert_eq!(
            h.hex(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn immutable_uri_encodes_what_a_uri_cannot_hold() {
        assert_eq!(
            immutable_uri("/a b/c?d#e%f.db"),
            "file:/a%20b/c%3Fd%23e%25f.db?immutable=1"
        );
    }

    #[test]
    fn a_blob_is_hex_and_counts_join_their_keys() {
        let mut out = String::new();
        json_value(&mut out, &Value::Blob(vec![0, 255]));
        assert_eq!(out, "{\"blob_hex\":\"00ff\"}");
        let mut out = String::new();
        json_counts(
            &mut out,
            &[
                vec![Value::Text("a".into()), Value::Null, Value::Int(2)],
                vec![Value::Int(7), Value::Int(1)],
            ],
        );
        assert_eq!(out, "{\"a/null\":2,\"7\":1}");
    }

    /// A database of its own (rollback journal) under a new directory of the temporary directory: one table `t` with
    /// three rows. The directory goes on drop.
    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new(name: &str) -> TempDb {
            let dir =
                std::env::temp_dir().join(format!("m4-sqlite-test-{}-{name}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let db = TempDb(dir);
            let conn = Db::open_with(
                &db.path(),
                &db.path(),
                ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE,
            )
            .unwrap();
            for sql in [
                "CREATE TABLE t(a INTEGER, b TEXT)",
                "INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z')",
            ] {
                conn.query(sql, &[]).unwrap();
            }
            db
        }

        fn path(&self) -> String {
            self.0.join("t.db").display().to_string()
        }

        /// Every file of the directory: nothing beside the database appears (no journal, WAL, or other file).
        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// M4T03F1-101: `select` refuses all but one read-only statement, whichever check refuses it (the authorizer:
    /// PRAGMA, ATTACH, BEGIN and the TEMP writes that SQLite itself reports read-only; `sqlite3_stmt_readonly`; the
    /// tail; load_extension, which is off), plainly read-only and immutable alike; the database is unchanged.
    #[test]
    fn select_refuses_every_statement_but_one_read_only() {
        let db = TempDb::new("refuse");
        let refused = [
            "PRAGMA user_version",
            "PRAGMA user_version = 7",
            "PRAGMA journal_mode = WAL",
            "SELECT * FROM pragma_table_info('t')",
            "ATTACH DATABASE ':memory:' AS other",
            "DETACH DATABASE main",
            "INSERT INTO t VALUES (4, 'w')",
            "REPLACE INTO t VALUES (5, 'v')",
            "UPDATE t SET a = 0",
            "DELETE FROM t",
            "WITH x(a) AS (SELECT 6) INSERT INTO t(a) SELECT a FROM x",
            "WITH x(a) AS (SELECT 1) DELETE FROM t WHERE a IN (SELECT a FROM x) RETURNING a",
            "SELECT load_extension('/nonexistent/m4-sqlite-test')",
            "SELECT 1; SELECT 2",
            "SELECT a FROM t; DELETE FROM t",
            "SELECT 1; -- a second statement's comment",
            "BEGIN",
            "BEGIN IMMEDIATE",
            "COMMIT",
            "SAVEPOINT s",
            "CREATE TEMP TABLE tt(a)",
            "CREATE TEMP TABLE tt AS SELECT a FROM t",
            "CREATE TEMP VIEW tv AS SELECT a FROM t",
            "CREATE TABLE u(a)",
            "ANALYZE",
            "VACUUM",
            "",
        ];
        for open in [Open::ReadOnly, Open::Immutable] {
            let accepted: Vec<&str> = refused
                .iter()
                .copied()
                .filter(|sql| select(open, &db.path(), sql).is_ok())
                .collect();
            assert!(accepted.is_empty(), "{open:?} accepted {accepted:?}");
        }
        assert_eq!(
            select(Open::ReadOnly, &db.path(), "SELECT count(*), sum(a) FROM t").unwrap(),
            r#"{"columns":["count(*)","sum(a)"],"rows":[[3,6]]}"#
        );
        assert_eq!(db.files(), ["t.db"]);
    }

    /// M4T03F1-101: what `select` is for: one SELECT, VALUES or recursive CTE, its columns and rows as JSON.
    #[test]
    fn select_returns_the_rows_of_one_read_only_statement() {
        let db = TempDb::new("accept");
        for open in [Open::ReadOnly, Open::Immutable] {
            assert_eq!(
                select(open, &db.path(), "SELECT a, b FROM t ORDER BY a").unwrap(),
                r#"{"columns":["a","b"],"rows":[[1,"x"],[2,"y"],[3,"z"]]}"#
            );
            assert_eq!(
                select(open, &db.path(), "VALUES (1, 'v'), (2, NULL);").unwrap(),
                r#"{"columns":["column1","column2"],"rows":[[1,"v"],[2,null]]}"#
            );
            assert_eq!(
                select(
                    open,
                    &db.path(),
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4) SELECT i FROM n"
                )
                .unwrap(),
                r#"{"columns":["i"],"rows":[[1],[2],[3],[4]]}"#
            );
        }
        assert_eq!(db.files(), ["t.db"]);
    }
}

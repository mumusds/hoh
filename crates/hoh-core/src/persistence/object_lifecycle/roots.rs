//! Explicit authoritative-root resolvers (CR-028 §5). A failure prevents the entire sweep.
use super::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::num::NonZeroI64;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

// The mark holds the whole reference history at once, and glibc keeps most of what it frees (IDLERSS-01): its sets
// hold a sha256 as its 32 bytes, an owner as its number in one table of names, an artifact as its rowid (the product
// never deletes a registration), and no text per reference.
type Digest = [u8; 32];
type Rowid = NonZeroI64;
type DocumentKey = (u32, Digest, Parser);
type FileIdentity = (u64, u64, u64, i64, i64, i64, i64);

/// One object a root names, ordered by owner, then object, then the registration it is named through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Reference {
    owner: u32,
    digest: Digest,
    pub artifact: Option<Rowid>,
}
impl Reference {
    pub(super) fn sha256(&self) -> String {
        text(&self.digest)
    }
    pub(super) fn same_object(&self, other: &Reference) -> bool {
        self.digest == other.digest
    }
}

/// The bytes of a lower-case sha256, as `objects::object_path` takes one.
fn digest(sha256: &str) -> Option<Digest> {
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut bytes = Digest::default();
    if sha256.len() != 2 * bytes.len() {
        return None;
    }
    for (byte, [high, low]) in bytes.iter_mut().zip(sha256.as_bytes().as_chunks().0) {
        *byte = nibble(*high)? << 4 | nibble(*low)?;
    }
    Some(bytes)
}

/// The lower-case sha256 of these bytes.
fn text(digest: &Digest) -> String {
    const HEX: &str = "0123456789abcdef";
    let digits = digest.iter().flat_map(|b| [b >> 4, b & 15]);
    let digits = digits.map(usize::from).map(|n| &HEX[n..=n]);
    digits.collect()
}

fn rowid(rowid: i64) -> Result<Rowid, PersistError> {
    Rowid::new(rowid).ok_or_else(|| PersistError::IntegrityViolation("artifact rowid 0".into()))
}

/// Each owner's kind and id once, numbered as they come.
#[derive(Debug, Default, Clone)]
struct Owners {
    numbers: BTreeMap<String, HashMap<Box<str>, u32>>,
    count: u32,
}
impl Owners {
    fn number(&mut self, kind: &str, id: &str) -> u32 {
        if let Some(number) = self.numbers.get(kind).and_then(|ids| ids.get(id)) {
            return *number;
        }
        let number = self.count;
        self.count += 1;
        let ids = self.numbers.entry(kind.into()).or_default();
        ids.insert(id.into(), number);
        number
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct Closure {
    owners: Owners,
    refs: BTreeSet<Reference>,
    pub diagnostics: Vec<String>,
    seen_diagnostics: HashSet<String>,
    hashes: HashSet<Digest>,
    documents: HashMap<DocumentKey, FileIdentity>,
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Parser {
    Candidate,
    Release,
    Execution,
    Report,
    Handoff,
    Context,
    Index,
}
/// The registrations of the paths the walk looks up, and of no other path: they are read before the walk, which
/// refuses a path missing here. The locked schema has no path-only index, so one scan of the table serves them all.
/// Registration is append-only: a refresh reads only the new rowid tail, unless a root committed since the last scan
/// looks up a path for the first time; then it reads the table again.
#[derive(Debug, Clone, Default)]
pub(super) struct ArtifactPaths {
    rows: HashMap<String, Vec<(String, Rowid)>>,
    through: i64,
}
/// The owner tables that name an object by its path.
const PATH_ROOTS: [(&str, &str); 3] = [
    (
        "candidate",
        "SELECT candidate_id,source_path FROM candidates",
    ),
    (
        "active_attempt",
        "SELECT attempt_id,raw_log_path FROM attempts WHERE state IN ('PREPARED','STARTING','RUNNING','UNKNOWN_EFFECT') AND raw_log_path IS NOT NULL",
    ),
    (
        "prompt_history",
        "SELECT revision_id,path FROM prompt_revisions",
    ),
];
impl ArtifactPaths {
    /// Makes room for every path a walk of the events after `after` looks up; whether one was new.
    fn look_up(&mut self, conn: &Connection, after: i64) -> Result<bool, PersistError> {
        let known = self.rows.len();
        for (_, sql) in PATH_ROOTS {
            for (_, path) in query(conn, sql, [])? {
                self.rows.entry(path).or_default();
            }
        }
        let mut statement = conn
            .prepare(
                "SELECT kind,payload_json FROM events WHERE seq>?1 AND kind IN ('run.baseline_process','run.baseline_process_ended','run.baseline_tests','bridge.rejected')",
            )
            .map_err(sqlite_error)?;
        let mut rows = statement.query([after]).map_err(sqlite_error)?;
        while let Some(row) = rows.next().map_err(sqlite_error)? {
            let kind: String = row.get(0).map_err(sqlite_error)?;
            let raw: String = row.get(1).map_err(sqlite_error)?;
            // The walk diagnoses a payload it cannot read; it looks nothing up in one.
            let payload: Value = serde_json::from_str(&raw).unwrap_or_default();
            let mut path = |named: Option<&Value>| {
                if let Some(path) = named.and_then(Value::as_str) {
                    self.rows.entry(path.into()).or_default();
                }
            };
            match kind.as_str() {
                "bridge.rejected" => path(payload.get("evidence")),
                "run.baseline_tests" => {
                    let commands = payload.get("commands").and_then(Value::as_array);
                    commands
                        .into_iter()
                        .flatten()
                        .for_each(|command| path(command.get("log")));
                }
                _ => path(payload.get("log")),
            }
        }
        Ok(self.rows.len() > known)
    }
    /// Before the walk of the events after `after`; returns the registrations it read.
    pub(super) fn refresh(&mut self, conn: &Connection, after: i64) -> Result<usize, PersistError> {
        if self.look_up(conn, after)? {
            self.rows.values_mut().for_each(Vec::clear);
            self.through = 0;
        }
        let mut statement = conn
            .prepare("SELECT rowid,path,sha256 FROM artifacts WHERE rowid>?1 ORDER BY rowid")
            .map_err(sqlite_error)?;
        let mut rows = statement.query([self.through]).map_err(sqlite_error)?;
        let mut visited = 0;
        while let Some(row) = rows.next().map_err(sqlite_error)? {
            self.through = row.get(0).map_err(sqlite_error)?;
            let path = row.get_ref(1).map_err(sqlite_error)?;
            let path = path.as_str().map_err(|e| sqlite_error(e.into()))?;
            if let Some(registered) = self.rows.get_mut(path) {
                let sha = row.get(2).map_err(sqlite_error)?;
                registered.push((sha, rowid(self.through)?));
            }
            visited += 1;
        }
        Ok(visited)
    }
}
struct Resolver<'a> {
    conn: &'a Connection,
    root: &'a Path,
    closure: &'a mut Closure,
    visited: HashSet<DocumentKey>,
    /// The closure is an earlier mark's: what it already holds is known.
    after_mark: bool,
    paths: &'a ArtifactPaths,
    /// Documents parsed because they appeared or changed after the mark (M4T03S4-202).
    resolved_after_mark: usize,
    remaining_bytes: u64,
}
/// Documents one sweep may parse inside its writer transaction when they appeared or changed after the mark.
/// Each is bounded like at the mark (16 MiB, digest verified); past this the round waits for a fresh scan.
const RESOLVE_AFTER_MARK_BOUND: usize = 64;
/// LOW9-R-104: all late documents, including nested references, share this writer transaction's budget.
const RESOLVE_AFTER_MARK_BYTES: u64 = 16 * 1024 * 1024;
impl Resolver<'_> {
    fn diagnostic(&mut self, kind: &str, id: &str, why: impl std::fmt::Display) {
        let line = format!("object root {kind}/{id}: {why}");
        // Index every line, including at the mark. Only the refresh suppresses repeats.
        let first = self.closure.seen_diagnostics.insert(line.clone());
        if !self.after_mark || first {
            self.closure.diagnostics.push(line);
        }
    }
    fn hash(&mut self, kind: &str, id: &str, sha: &str, artifact: Option<Rowid>) {
        let Some(digest) = digest(sha) else {
            self.diagnostic(kind, id, "invalid sha256");
            return;
        };
        self.closure.hashes.insert(digest);
        let owner = self.closure.owners.number(kind, id);
        self.closure.refs.insert(Reference {
            owner,
            digest,
            artifact,
        });
    }
    fn artifact(
        &mut self,
        kind: &str,
        id: &str,
        artifact: &str,
        parser: Option<Parser>,
    ) -> Result<(), PersistError> {
        let row = self
            .conn
            .query_row(
                "SELECT sha256,path,rowid FROM artifacts WHERE artifact_id=?1",
                [artifact],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sqlite_error)?;
        match row {
            Some((sha, path, registered)) => {
                let registered = rowid(registered)?;
                if parser == Some(Parser::Handoff) && !self.root.join(&path).exists() {
                    self.hash(kind, id, &sha, Some(registered));
                    let mut statement=self.conn.prepare("SELECT payload_json FROM outbox WHERE json_extract(payload_json,'$.kind')='session.start'").map_err(sqlite_error)?;
                    let bodies = statement
                        .query_map([], |row| row.get::<_, String>(0))
                        .map_err(sqlite_error)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(sqlite_error)?;
                    for raw in bodies {
                        let v: Value = serde_json::from_str(&raw)
                            .map_err(|e| PersistError::IntegrityViolation(e.to_string()))?;
                        if let Some(package) = v.get("package")
                            && crate::context::sha256_hex(package.to_string().as_bytes()) == sha
                        {
                            self.document(kind, id, package, Parser::Handoff)?;
                            return Ok(());
                        }
                    }
                }

                self.hash(kind, id, &sha, Some(registered));
                if let Some(parser) = parser {
                    self.object(kind, id, &sha, Some(&path), parser);
                }
            }
            None => self.diagnostic(kind, id, format!("unresolved artifact {artifact}")),
        }
        Ok(())
    }
    fn path(
        &mut self,
        kind: &str,
        id: &str,
        path: &str,
        parser: Option<Parser>,
    ) -> Result<(), PersistError> {
        let Some(rows) = self.paths.rows.get(path) else {
            self.diagnostic(kind, id, format!("path {path} was not looked up"));
            return Ok(());
        };
        if rows.is_empty() {
            // A persisted path outside the managed tree is protected by the GC's path boundary.
            if let Some(sha) = path.rsplit('/').next()
                && crate::objects::object_path(self.root, sha).is_ok()
                && path == crate::objects::relative_path(sha)
            {
                self.hash(kind, id, sha, None);
                if let Some(parser) = parser {
                    self.object(kind, id, sha, Some(path), parser);
                }
            } else if parser.is_some() {
                self.diagnostic(kind, id, format!("unresolved manifest path {path}"));
            }
        }
        for (sha, artifact) in rows {
            self.hash(kind, id, sha, Some(*artifact));
            if let Some(parser) = parser {
                self.object(kind, id, sha, Some(path), parser);
            }
        }
        Ok(())
    }
    fn reference(
        &mut self,
        kind: &str,
        id: &str,
        v: &Value,
        parser: Option<Parser>,
    ) -> Result<(), PersistError> {
        let (Some(sha), Some(path)) = (
            v.get("sha256").and_then(Value::as_str),
            v.get("path").and_then(Value::as_str),
        ) else {
            self.diagnostic(kind, id, "malformed FileRef/ArtifactRef");
            return Ok(());
        };
        let artifact = self
            .conn
            .query_row(
                "SELECT rowid FROM artifacts WHERE sha256=?1 AND path=?2",
                params![sha, path],
                |r| r.get(0),
            )
            .optional()
            .map_err(sqlite_error)?
            .map(rowid)
            .transpose()?;
        self.hash(kind, id, sha, artifact);
        if let Some(parser) = parser {
            self.object(kind, id, sha, Some(path), parser);
        }
        Ok(())
    }
    fn hashes(&mut self, kind: &str, id: &str, v: &Value, key: &str) {
        if let Some(sha) = v.get(key).and_then(Value::as_str) {
            self.hash(kind, id, sha, None);
        } else if !v.get(key).is_none_or(Value::is_null) {
            self.diagnostic(kind, id, format!("malformed {key}"));
        }
    }
    fn required_hash(&mut self, kind: &str, id: &str, v: &Value, key: &str) {
        if v.get(key).and_then(Value::as_str).is_none() {
            self.diagnostic(kind, id, format!("missing or malformed required {key}"));
        } else {
            self.hashes(kind, id, v, key);
        }
    }
    fn array<'a>(
        &mut self,
        kind: &str,
        id: &str,
        v: &'a Value,
        key: &str,
        required: bool,
    ) -> &'a [Value] {
        match v.get(key) {
            Some(Value::Array(a)) => a,
            None | Some(Value::Null) if !required => &[],
            _ => {
                self.diagnostic(kind, id, format!("malformed {key} array"));
                &[]
            }
        }
    }
    fn refs(
        &mut self,
        kind: &str,
        id: &str,
        v: &Value,
        key: &str,
        required: bool,
    ) -> Result<(), PersistError> {
        for r in self.array(kind, id, v, key, required) {
            self.reference(kind, id, r, None)?;
        }
        Ok(())
    }
    fn object(&mut self, kind: &str, id: &str, sha: &str, path: Option<&str>, parser: Parser) {
        let Some(digest) = digest(sha) else {
            self.diagnostic(kind, id, "invalid manifest sha256");
            return;
        };
        self.hash(kind, id, sha, None);
        let key = (self.closure.owners.number(kind, id), digest, parser);
        if !self.visited.insert(key) {
            return;
        }
        // Manifests are structured metadata, bounded independently of opaque body objects.
        let parsed = (|| -> Result<Option<Value>, String> {
            let canonical = crate::objects::relative_path(sha);
            let path = path.unwrap_or(&canonical);
            let path = if self.root.join(&canonical).is_file() {
                canonical.as_str()
            } else {
                path
            };
            let mut file =
                crate::objects::open_relative(self.root, path).map_err(|e| e.to_string())?;
            let metadata = file.metadata().map_err(|e| e.to_string())?;
            let identity = (
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            );
            if self.after_mark {
                if self.closure.documents.get(&key) == Some(&identity) {
                    return Ok(None);
                }
                // Appeared or changed after the mark: resolve it now, bounded as at the mark, so one late root does
                // not defer the whole round to the next hour. Past the bound the round still waits for a fresh scan.
                self.resolved_after_mark += 1;
                if self.resolved_after_mark > RESOLVE_AFTER_MARK_BOUND {
                    return Err(
                        "manifest appeared or changed after mark; retained for a fresh scan".into(),
                    );
                }
            }
            if metadata.len() > 16 * 1024 * 1024 {
                return Err("manifest exceeds resolver bound".into());
            }
            if self.after_mark {
                // Charge before any read, even if the digest or the document turns out to be invalid.
                self.remaining_bytes = self
                    .remaining_bytes
                    .checked_sub(metadata.len())
                    .ok_or("late manifest byte budget exceeded; retained for a fresh scan")?;
            }
            // A concurrent append must neither exceed the charge nor let a valid prefix pass as the file.
            let mut bytes = Vec::new();
            file.by_ref()
                .take(metadata.len())
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if file.metadata().map_err(|e| e.to_string())?.len() != metadata.len()
                || crate::context::sha256_hex(&bytes) != sha
            {
                return Err("manifest digest mismatch".into());
            }
            let value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            self.closure.documents.insert(key, identity);
            Ok(Some(value))
        })();
        match parsed {
            Ok(None) => {}
            Ok(Some(v)) => {
                if let Err(e) = self.document(kind, id, &v, parser) {
                    self.diagnostic(kind, id, e);
                }
            }
            Err(e) => self.diagnostic(kind, id, e),
        }
    }
    fn provenance(&mut self, kind: &str, id: &str, v: &Value) {
        for entry in self.array(kind, id, v, "override_chain", false) {
            self.hashes(kind, id, entry, "sha256");
        }
        for key in ["inputs", "skills", "resource_drift"] {
            for entry in self.array(kind, id, v, key, false) {
                self.hashes(kind, id, entry, "sha256");
                self.hashes(kind, id, entry, "registry_sha256");
            }
        }
        if let Some(sources) = v.get("sources") {
            if !sources.is_object() {
                self.diagnostic(kind, id, "malformed sources");
                return;
            }
            for key in ["role_contract", "evidence", "skills"] {
                for entry in self.array(kind, id, sources, key, false) {
                    self.hashes(kind, id, entry, "sha256");
                    self.hashes(kind, id, entry, "registry_sha256");
                }
            }
            if let Some(project) = sources.get("project") {
                for key in ["spec", "conventions"] {
                    if let Some(v) = project.get(key) {
                        self.hashes(kind, id, v, "sha256");
                    }
                }
                for entry in self.array(kind, id, project, "adrs", false) {
                    self.hashes(kind, id, entry, "sha256");
                }
            }
        }
    }
    fn document(
        &mut self,
        kind: &str,
        id: &str,
        v: &Value,
        parser: Parser,
    ) -> Result<(), PersistError> {
        if !v.is_object() {
            self.diagnostic(kind, id, "manifest is not an object");
            return Ok(());
        }
        let version = v.get("schema_version").and_then(Value::as_str);
        let known = match parser {
            Parser::Candidate => version == Some("1.0"),
            Parser::Execution | Parser::Release => version == Some("1.1"),
            Parser::Report => matches!(version, Some("1.0" | "1.1")),
            _ => true,
        };
        if !known {
            self.diagnostic(kind, id, "unknown manifest schema version");
            return Ok(());
        }
        match parser {
            Parser::Candidate => {
                for key in ["spec", "environment", "test_plan"] {
                    self.reference(kind, id, &v[key], None)?;
                }
                self.refs(kind, id, v, "source_files", true)?;
            }
            Parser::Release => {
                for check in self.array(kind, id, v, "checks", true) {
                    self.reference(kind, id, &check["execution"], Some(Parser::Execution))?;
                    if let Some(d) = check.get("degradation").filter(|v| !v.is_null()) {
                        self.refs(kind, id, d, "diagnostic", true)?;
                    }
                }
                for entry in self.array(kind, id, v, "acceptance", true) {
                    self.reference(kind, id, &entry["observation"], None)?;
                }
                for entry in self.array(kind, id, v, "independent_reports", true) {
                    self.reference(kind, id, &entry["artifact"], Some(Parser::Report))?;
                }
                for (key, parser) in [
                    ("release_artifact", None),
                    ("candidate_manifest", Some(Parser::Candidate)),
                ] {
                    if let Some(v) = v.get(key).filter(|v| !v.is_null()) {
                        self.reference(kind, id, v, parser)?;
                    }
                }
                if let Some(soak) = v.get("soak").filter(|v| !v.is_null()) {
                    self.reference(kind, id, &soak["timeline"], None)?;
                }
            }
            Parser::Execution => {
                for key in ["stdout", "stderr", "candidate_manifest"] {
                    self.reference(
                        kind,
                        id,
                        &v[key],
                        if key == "candidate_manifest" {
                            Some(Parser::Candidate)
                        } else {
                            None
                        },
                    )?;
                }
                self.refs(kind, id, v, "artifacts", true)?;
            }
            Parser::Report => {
                for key in ["raw_session", "native_attempt"] {
                    if let Some(r) = v.get(key).filter(|v| !v.is_null()) {
                        self.reference(kind, id, r, None)?;
                    }
                }
                for finding in self.array(kind, id, v, "findings", true) {
                    if !finding.is_object() {
                        self.diagnostic(kind, id, "malformed report finding");
                        continue;
                    }
                    // Both locked report schemas make finding evidence optional. If present it must
                    // still be an array; malformed evidence is not an empty reference set.
                    if finding.get("evidence").is_some() {
                        self.refs(kind, id, finding, "evidence", true)?;
                    }
                }
            }
            Parser::Handoff => {
                self.refs(kind, id, v, "references", true)?;
            }
            Parser::Context => {
                if v.get("format").and_then(Value::as_str) != Some(crate::context::FORMAT) {
                    self.diagnostic(kind, id, "unknown context format");
                    return Ok(());
                }
                self.required_hash(kind, id, &v["template"], "sha256");
                for entry in self.array(kind, id, v, "entries", true) {
                    self.required_hash(kind, id, entry, "sha256");
                    self.hashes(kind, id, entry, "summary_sha256");
                }
                self.provenance(kind, id, v);
            }
            Parser::Index => {
                for entry in self.array(kind, id, v, "items", true) {
                    self.required_hash(kind, id, entry, "sha256");
                }
            }
        }
        Ok(())
    }
}
fn query<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<(String, String)>, PersistError> {
    conn.prepare(sql)
        .map_err(sqlite_error)?
        .query_map(params, |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)
}

/// Every reference of the owner tables and the event history.
pub(super) fn resolve(
    conn: &Connection,
    root: &Path,
    paths: &ArtifactPaths,
) -> Result<Closure, PersistError> {
    let mut closure = Closure::default();
    walk(conn, root, 0, &mut closure, false, paths)?;
    Ok(closure)
}

/// Adds to a mark's `closure` what the owner tables and the events after `after` name now. After an error the closure
/// is not whole: the caller drops it with its collection.
pub(super) fn resolve_after(
    conn: &Connection,
    root: &Path,
    after: i64,
    closure: &mut Closure,
    paths: &ArtifactPaths,
) -> Result<(), PersistError> {
    walk(conn, root, after, closure, true, paths)
}

fn walk(
    conn: &Connection,
    root: &Path,
    after: i64,
    closure: &mut Closure,
    after_mark: bool,
    paths: &ArtifactPaths,
) -> Result<(), PersistError> {
    let mut r = Resolver {
        conn,
        root,
        closure,
        visited: HashSet::new(),
        after_mark,
        paths,
        resolved_after_mark: 0,
        remaining_bytes: RESOLVE_AFTER_MARK_BYTES,
    };
    for (kind, sql, parser) in [
        (
            "evidence",
            "SELECT evidence_id,artifact_id FROM evidence",
            Some(Parser::Execution),
        ),
        (
            "independent_report",
            "SELECT report_id,report_artifact_id FROM independent_reports",
            Some(Parser::Report),
        ),
        (
            "raw_session",
            "SELECT report_id,raw_session_artifact_id FROM independent_reports",
            None,
        ),
        (
            "handoff",
            "SELECT handoff_id,package_artifact_id FROM handoffs",
            Some(Parser::Handoff),
        ),
        (
            "public_block",
            "SELECT block_id,artifact_id FROM public_segments",
            None,
        ),
    ] {
        for (id, a) in query(conn, sql, [])? {
            r.artifact(kind, &id, &a, parser)?;
        }
    }
    for (kind, sql) in PATH_ROOTS {
        for (id, path) in query(conn, sql, [])? {
            r.path(
                kind,
                &id,
                &path,
                if kind == "candidate" {
                    Some(Parser::Candidate)
                } else {
                    None
                },
            )?;
        }
    }
    for (kind, sql) in [
        (
            "candidate",
            "SELECT candidate_id,spec_sha256 FROM candidates UNION ALL SELECT candidate_id,environment_sha256 FROM candidates UNION ALL SELECT candidate_id,test_plan_sha256 FROM candidates",
        ),
        (
            "prompt_history",
            "SELECT revision_id,content_sha256 FROM prompt_revisions",
        ),
        (
            "attempt_replay",
            "SELECT attempt_id,prompt_sha256 FROM attempts WHERE prompt_sha256 IS NOT NULL",
        ),
        (
            "effect",
            "SELECT effect_key,artifact_sha256 FROM effects WHERE artifact_sha256 IS NOT NULL",
        ),
    ] {
        for (id, sha) in query(conn, sql, [])? {
            r.hash(kind, &id, &sha, None);
        }
    }
    for (id, sha) in query(conn, "SELECT release_id,manifest_sha256 FROM releases", [])? {
        r.object("release", &id, &sha, None, Parser::Release);
    }
    events(&mut r, after)
}

fn events(r: &mut Resolver<'_>, after: i64) -> Result<(), PersistError> {
    // Only named producer structures are traversed. Unknown kinds cannot establish an empty root set.
    let mut statement = r
        .conn
        .prepare("SELECT event_id,kind,payload_json FROM events WHERE seq>?1 ORDER BY seq")
        .map_err(sqlite_error)?;
    let mut rows = statement.query([after]).map_err(sqlite_error)?;
    while let Some(row) = rows.next().map_err(sqlite_error)? {
        let id: String = row.get(0).map_err(sqlite_error)?;
        let kind: String = row.get(1).map_err(sqlite_error)?;
        if crate::kinds::EventKind::from_wire(&kind).is_unknown() {
            r.diagnostic(&kind, &id, "missing event resolver");
            continue;
        }
        let relevant = matches!(
            kind.as_str(),
            "resource.pinned"
                | "context.packed"
                | "resource.drift"
                | "spec_review.reported"
                | "report.native_sessions"
                | "report.rejected"
                | "handoff.delivered"
                | "run.baseline_process"
                | "run.baseline_process_ended"
                | "run.baseline_tests"
                | "candidate_ready"
                | "task_result.rejected"
                | "team.binding_blocked"
                | "team.binding_change_pending"
                | "team.binding_fallback"
                | "attempt.artifacts"
                | "bridge.rejected"
                | "evidence.recorded"
                | "candidate.frozen"
        ) || kind.starts_with("public.");
        if !relevant {
            continue;
        }
        let raw: String = row.get(2).map_err(sqlite_error)?;
        let v: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                r.diagnostic(&kind, &id, e);
                continue;
            }
        };
        match kind.as_str() {
            "resource.pinned" => {
                if v.get("bundle_sha256").and_then(Value::as_str).is_none() {
                    r.diagnostic(&kind, &id, "missing bundle_sha256");
                }
                r.hashes(&kind, &id, &v, "bundle_sha256");
            }
            "context.packed" => {
                for (key, parser) in [("manifest", Parser::Context), ("index", Parser::Index)] {
                    if let Some(sha) = v.get(key).and_then(Value::as_str) {
                        r.object(&kind, &id, sha, None, parser);
                    } else {
                        r.diagnostic(&kind, &id, format!("missing {key}"));
                    }
                }
                r.provenance(&kind, &id, &v);
            }
            "resource.drift" => {
                for e in r.array(&kind, &id, &v, "reports", true) {
                    r.hashes(&kind, &id, e, "sha256");
                }
            }
            "spec_review.reported" => {
                for key in ["report", "raw_session", "native_attempt"] {
                    if let Some(v) = v.get(key).filter(|v| !v.is_null()) {
                        r.reference(
                            &kind,
                            &id,
                            v,
                            if key == "report" {
                                Some(Parser::Report)
                            } else {
                                None
                            },
                        )?;
                    }
                }
                r.hashes(&kind, &id, &v, "raw_sha256");
            }
            "report.native_sessions" => {
                if let Some(report) = v.get("report_id").and_then(Value::as_str) {
                    let a = r
                        .conn
                        .query_row(
                            "SELECT report_artifact_id FROM independent_reports WHERE report_id=?1",
                            [report],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(sqlite_error)?;
                    if let Some(a) = a {
                        r.artifact(&kind, &id, &a, Some(Parser::Report))?;
                    } else {
                        r.diagnostic(&kind, &id, "unresolved report identity");
                    }
                } else {
                    r.diagnostic(&kind, &id, "missing report_id");
                }
            }
            "report.rejected" => r.reference(&kind, &id, &v["report"], Some(Parser::Report))?,
            "handoff.delivered" => {
                if let Some(package) = v.get("package") {
                    r.reference(&kind, &id, package, Some(Parser::Handoff))?;
                } else if let Some(message) = v.get("message_id").and_then(Value::as_str) {
                    let artifact: Option<String> = r
                        .conn
                        .query_row(
                            "SELECT package_artifact_id FROM handoffs WHERE handoff_id=?1",
                            [message],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(sqlite_error)?;
                    if let Some(artifact) = artifact {
                        r.artifact(&kind, &id, &artifact, Some(Parser::Handoff))?;
                    } else {
                        r.diagnostic(&kind, &id, "unresolved handoff message_id");
                    }
                } else {
                    r.diagnostic(&kind, &id, "missing package or handoff message_id");
                }
            }
            "run.baseline_process" | "run.baseline_process_ended" => {
                if let Some(path) = v.get("log").and_then(Value::as_str) {
                    r.path(&kind, &id, path, None)?;
                } else if kind == "run.baseline_process" || v.get("process").is_none() {
                    r.diagnostic(&kind, &id, "missing log path/process");
                }
            }
            "run.baseline_tests" => {
                for c in r.array(&kind, &id, &v, "commands", true) {
                    if let Some(path) = c.get("log").and_then(Value::as_str) {
                        r.path(&kind, &id, path, None)?;
                    } else {
                        r.diagnostic(&kind, &id, "missing command log");
                    }
                }
            }
            "candidate_ready" | "task_result.rejected" => {
                if let Some(result) = v.get("task_result_json").and_then(Value::as_str) {
                    match serde_json::from_str::<Value>(result) {
                        Ok(result) => r.refs(&kind, &id, &result, "evidence", true)?,
                        Err(e) => r.diagnostic(&kind, &id, e),
                    }
                } else {
                    r.diagnostic(&kind, &id, "missing TaskResult");
                }
            }
            "team.binding_blocked" | "team.binding_change_pending" | "team.binding_fallback" => {
                if let Some(a) = v.get("probe_artifact_id").and_then(Value::as_str) {
                    r.artifact(&kind, &id, a, None)?;
                }
                r.hashes(&kind, &id, &v, "probe_sha256");
            }
            "bridge.rejected" => {
                if let Some(path) = v.get("evidence").and_then(Value::as_str) {
                    r.path(&kind, &id, path, None)?;
                    r.hashes(&kind, &id, &v, "sha256");
                }
            }
            "attempt.artifacts" => {
                r.refs(&kind, &id, &v, "items", true)?;
                for item in r.array(&kind, &id, &v, "failed", false) {
                    r.hashes(&kind, &id, item, "sha256");
                }
            }
            "evidence.recorded" => r.refs(&kind, &id, &v, "artifacts", true)?,
            "candidate.frozen" => r.refs(&kind, &id, &v, "artifacts", false)?,
            _ => r.refs(&kind, &id, &v, "refs", false)?,
        }
    }
    Ok(())
}

impl Closure {
    /// Whether a root names the object; what is no sha256 is never let go.
    pub(super) fn names(&self, sha256: &str) -> bool {
        digest(sha256).is_none_or(|digest| self.hashes.contains(&digest))
    }
    /// Every owner (kind, id) with its references, the owners by name and each one's references by object.
    pub(super) fn owned(&self) -> impl Iterator<Item = (&str, &str, Vec<Reference>)> {
        self.owners.numbers.iter().flat_map(move |(kind, ids)| {
            let mut ids = ids.iter().collect::<Vec<_>>();
            ids.sort_unstable();
            ids.into_iter().map(move |(id, number)| {
                let first = Reference {
                    owner: *number,
                    digest: Digest::default(),
                    artifact: None,
                };
                let refs = self.refs.range(first..);
                let refs = refs.take_while(|r| r.owner == *number).copied().collect();
                (kind.as_str(), id.as_ref(), refs)
            })
        })
    }
}

/// Owner kind, owner id, sha256 and artifact id of one reference.
#[cfg(all(test, debug_assertions))]
type Fact = (String, String, String, Option<String>);

#[cfg(all(test, debug_assertions))]
impl Closure {
    /// Each reference as its texts (IDLERSS-01).
    pub(super) fn facts(&self, conn: &Connection) -> Result<BTreeSet<Fact>, PersistError> {
        let mut facts = BTreeSet::new();
        for (kind, id, refs) in self.owned() {
            for r in refs {
                let artifact = r
                    .artifact
                    .map(|rowid| super::gc::artifact_id(conn, rowid))
                    .transpose()?;
                facts.insert((kind.into(), id.into(), r.sha256(), artifact));
            }
        }
        assert_eq!(facts.len(), self.refs.len());
        Ok(facts)
    }
    /// Each object a root keeps, as its text.
    pub(super) fn kept(&self) -> BTreeSet<String> {
        self.hashes.iter().map(text).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn gcdiag_01_refresh_appends_only_new_lines_in_encounter_order() -> R {
        let conn = Connection::open_in_memory()?;
        let mut closure = Closure::default();
        let mut resolver = Resolver {
            conn: &conn,
            root: Path::new("."),
            closure: &mut closure,
            visited: HashSet::new(),
            after_mark: false,
            paths: &ArtifactPaths::default(),
            resolved_after_mark: 0,
            remaining_bytes: RESOLVE_AFTER_MARK_BYTES,
        };
        resolver.diagnostic("candidate", "b", "first");
        resolver.diagnostic("candidate", "a", "twice");
        resolver.diagnostic("candidate", "a", "twice");
        resolver.after_mark = true;
        resolver.diagnostic("candidate", "b", "first");
        resolver.diagnostic("candidate", "b", "changed");
        resolver.diagnostic("candidate", "a", "twice");
        resolver.diagnostic("candidate", "a", "last");
        resolver.diagnostic("candidate", "b", "changed");
        assert_eq!(
            closure.diagnostics,
            [
                "object root candidate/b: first",
                "object root candidate/a: twice",
                "object root candidate/a: twice",
                "object root candidate/b: changed",
                "object root candidate/a: last",
            ]
        );
        Ok(())
    }

    fn register(conn: &Connection, rowid: i64, path: &str, sha: &str) -> R {
        conn.execute(
            "INSERT INTO artifacts(rowid,artifact_id,sha256,path,bytes,mime) VALUES(?1,?2,?3,?4,0,'text/plain')",
            params![rowid, format!("artifact-{rowid}"), sha, path],
        )?;
        Ok(())
    }

    /// Each path held, with its registrations as (sha256, rowid).
    fn held(paths: &ArtifactPaths) -> BTreeMap<&str, Vec<(&str, i64)>> {
        paths
            .rows
            .iter()
            .map(|(path, rows)| {
                let rows = rows.iter().map(|(sha, rowid)| (sha.as_str(), rowid.get()));
                (path.as_str(), rows.collect())
            })
            .collect()
    }

    /// IDLERSS-01 (DC-IDLERSS Amendment 2): after a refresh, at the first scan and on the tail, the paths held are
    /// exactly the paths the roots look up, each with its registrations, and no other path the artifacts table
    /// registers. It does not depend on the allocator: on glibc 2.39 the RSS test cannot see a refresh that holds
    /// every path.
    #[test]
    fn idlerss_01_a_refresh_keeps_only_the_registered_paths() -> R {
        let conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        // Two roots look up three paths: two prompt revisions and one baseline log. No row registers the reviewer's.
        conn.execute_batch(
            "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
             INSERT INTO prompt_revisions(revision_id,layer,role,content_sha256,path,created_at)
               VALUES('developer','project','developer',printf('%064d',0),'.hoh/prompts/developer.md','now'),
                     ('reviewer','project','reviewer',printf('%064d',0),'.hoh/prompts/reviewer.md','now');
             INSERT INTO events(project_id,event_id,kind,payload_json,created_at)
               VALUES('p','baseline','run.baseline_process','{\"log\":\".hoh/logs/baseline.log\"}','now');",
        )?;
        let [a, b, c] = ['a', 'b', 'c'].map(|digit| digit.to_string().repeat(64));
        register(&conn, 1, ".hoh/prompts/developer.md", &a)?;
        register(&conn, 2, ".hoh/other/one.log", &a)?;
        register(&conn, 3, ".hoh/logs/baseline.log", &b)?;
        register(&conn, 4, ".hoh/other/two.log", &c)?;
        register(&conn, 5, ".hoh/prompts/developer.md", &c)?;
        let mut paths = ArtifactPaths::default();
        assert_eq!(paths.refresh(&conn, 0)?, 5);
        assert_eq!(paths.rows.len(), 3, "held: {:?}", held(&paths).keys());
        let mut expected = BTreeMap::from([
            (".hoh/logs/baseline.log", vec![(b.as_str(), 3)]),
            (
                ".hoh/prompts/developer.md",
                vec![(a.as_str(), 1), (c.as_str(), 5)],
            ),
            (".hoh/prompts/reviewer.md", vec![]),
        ]);
        assert_eq!(held(&paths), expected);
        // The tail: one more registration of a looked-up path, one of a path no root names.
        register(&conn, 6, ".hoh/other/three.log", &b)?;
        register(&conn, 7, ".hoh/logs/baseline.log", &c)?;
        assert_eq!(paths.refresh(&conn, 1)?, 2);
        assert_eq!(paths.rows.len(), 3, "held: {:?}", held(&paths).keys());
        expected.insert(
            ".hoh/logs/baseline.log",
            vec![(b.as_str(), 3), (c.as_str(), 7)],
        );
        assert_eq!(held(&paths), expected);
        Ok(())
    }
}

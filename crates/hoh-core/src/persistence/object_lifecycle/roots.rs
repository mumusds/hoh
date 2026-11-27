//! Explicit authoritative-root resolvers (CR-028 §5). A failure prevents the entire sweep.
use super::*;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub(super) struct Closure {
    pub refs: BTreeSet<(String, String, String, Option<String>)>,
    pub diagnostics: Vec<String>,
    pub hashes: HashSet<String>,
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
struct Resolver<'a> {
    conn: &'a Connection,
    root: &'a Path,
    closure: Closure,
    visited: HashSet<(String, String, String, Parser)>,
}
impl Resolver<'_> {
    fn diagnostic(&mut self, kind: &str, id: &str, why: impl std::fmt::Display) {
        self.closure
            .diagnostics
            .push(format!("object root {kind}/{id}: {why}"));
    }
    fn hash(&mut self, kind: &str, id: &str, sha: &str, artifact: Option<String>) {
        if crate::objects::object_path(self.root, sha).is_err() {
            self.diagnostic(kind, id, "invalid sha256");
            return;
        }
        self.closure.hashes.insert(sha.into());
        self.closure
            .refs
            .insert((kind.into(), id.into(), sha.into(), artifact));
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
                "SELECT sha256,path FROM artifacts WHERE artifact_id=?1",
                [artifact],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(sqlite_error)?;
        match row {
            Some((sha, path)) => {
                if parser == Some(Parser::Handoff) && !self.root.join(&path).exists() {
                    self.hash(kind, id, &sha, Some(artifact.into()));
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

                self.hash(kind, id, &sha, Some(artifact.into()));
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
        let rows = query(
            self.conn,
            "SELECT sha256,artifact_id FROM artifacts WHERE path=?1",
            [path],
        )?;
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
            self.hash(kind, id, &sha, Some(artifact));
            if let Some(parser) = parser {
                self.object(kind, id, &sha, Some(path), parser);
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
                "SELECT artifact_id FROM artifacts WHERE sha256=?1 AND path=?2",
                params![sha, path],
                |r| r.get(0),
            )
            .optional()
            .map_err(sqlite_error)?;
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
        self.hash(kind, id, sha, None);
        if !self
            .visited
            .insert((kind.into(), id.into(), sha.into(), parser))
        {
            return;
        }
        // Manifests are structured metadata, bounded independently of opaque body objects.
        let parsed = (|| -> Result<Value, String> {
            let canonical = crate::objects::relative_path(sha);
            let path = path.unwrap_or(&canonical);
            let path = if self.root.join(&canonical).is_file() {
                canonical.as_str()
            } else {
                path
            };
            let mut file =
                crate::objects::open_relative(self.root, path).map_err(|e| e.to_string())?;
            if file.metadata().map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024 {
                return Err("manifest exceeds resolver bound".into());
            }
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| e.to_string())?;
            if crate::context::sha256_hex(&bytes) != sha {
                return Err("manifest digest mismatch".into());
            }
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())
        })();
        match parsed {
            Ok(v) => {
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
                    self.refs(kind, id, finding, "evidence", true)?;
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
                self.hashes(kind, id, &v["template"], "sha256");
                for entry in self.array(kind, id, v, "entries", true) {
                    self.hashes(kind, id, entry, "sha256");
                    self.hashes(kind, id, entry, "summary_sha256");
                }
                self.provenance(kind, id, v);
            }
            Parser::Index => {
                for entry in self.array(kind, id, v, "items", true) {
                    self.hashes(kind, id, entry, "sha256");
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

pub(super) fn resolve_after(
    conn: &Connection,
    root: &Path,
    after: i64,
) -> Result<Closure, PersistError> {
    let mut r = Resolver {
        conn,
        root,
        closure: Closure::default(),
        visited: HashSet::new(),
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
    for (kind, sql) in [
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
    ] {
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
    events(&mut r, after)?;
    Ok(r.closure)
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
            "handoff.delivered" => r.reference(&kind, &id, &v["package"], Some(Parser::Handoff))?,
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
            _ => r.refs(&kind, &id, &v, "refs", false)?,
        }
    }
    Ok(())
}

impl Closure {
    pub(super) fn extend(&mut self, other: Closure) {
        self.refs.extend(other.refs);
        self.hashes.extend(other.hashes);
        self.diagnostics.extend(other.diagnostics);
    }
}

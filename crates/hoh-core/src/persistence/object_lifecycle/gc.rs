use super::*;
use crate::objects::{self, pins::Pins};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
struct Entry {
    path: String,
    sha: Option<String>,
    dev: u64,
    ino: u64,
    size: u64,
    modified: SystemTime,
    ctime: (i64, i64),
}
#[derive(Debug, Clone)]
pub struct ObjectScan {
    project: PathBuf,
    grace: Duration,
    candidates: Vec<Entry>,
    diagnostics: Vec<String>,
    pending_list: Vec<String>,
    mark: Mark,
    checked: Option<(u64, i64)>,
}
#[derive(Debug, Default, Clone)]
pub struct GcReport {
    pub collected: Vec<String>,
    pub removed_staged: Vec<String>,
    pub diagnostics: Vec<String>,
}
fn io(e: impl std::fmt::Display) -> PersistError {
    PersistError::Storage(format!("object GC: {e}"))
}
fn same_project(conn: &Connection, root: &Path) -> Result<PathBuf, PersistError> {
    let root = root.canonicalize().map_err(io)?;
    let expected = conn
        .path()
        .and_then(|p| Path::new(p).parent())
        .and_then(Path::parent)
        .ok_or_else(|| io("file-backed database required"))?
        .canonicalize()
        .map_err(io)?;
    if root != expected {
        return Err(io("project does not own this writer"));
    }
    Ok(root)
}
fn old(m: &std::fs::Metadata, now: SystemTime, grace: Duration) -> bool {
    m.modified()
        .ok()
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|age| age >= grace)
}
fn stored(conn: &Connection, sha: &str, path: &str, size: u64) -> Result<bool, PersistError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM artifacts WHERE sha256=?1 AND path=?2 AND bytes=?3)",
        params![sha, path, size as i64],
        |r| r.get(0),
    )
    .map_err(sqlite_error)
}
fn index(conn: &Connection, closure: &roots::Closure) -> Result<(), PersistError> {
    if closure.diagnostics.is_empty() {
        conn.execute("DELETE FROM ui_object_references", [])
            .map_err(sqlite_error)?;
    }
    let mut row = conn
        .prepare("INSERT INTO ui_object_references(owner_kind,owner_id,object_sha256,artifact_id) VALUES(?1,?2,?3,?4) ON CONFLICT(owner_kind,owner_id,object_sha256) DO UPDATE SET artifact_id=coalesce(excluded.artifact_id,ui_object_references.artifact_id)")
        .map_err(sqlite_error)?;
    for (kind, id, refs) in closure.owned() {
        for object in refs.chunk_by(roots::Reference::same_object) {
            // An owner can name one object through several registrations: the row names the last by id.
            let mut artifact = None;
            for rowid in object.iter().filter_map(|r| r.artifact) {
                artifact = artifact.max(Some(artifact_id(conn, rowid)?));
            }
            let sha = object[0].sha256();
            row.execute(params![kind, id, sha, artifact])
                .map_err(sqlite_error)?;
        }
    }
    Ok(())
}
/// The id of a registration the mark holds by its rowid; one that is gone fails the collection.
pub(super) fn artifact_id(
    conn: &Connection,
    rowid: std::num::NonZeroI64,
) -> Result<String, PersistError> {
    conn.prepare_cached("SELECT artifact_id FROM artifacts WHERE rowid=?1")
        .and_then(|mut named| named.query_row([rowid.get()], |r| r.get(0)))
        .map_err(sqlite_error)
}
fn staged(name: &str, inside_staging: bool) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if inside_staging {
        return name
            .strip_prefix('.')
            .and_then(|s| s.split_once('.'))
            .is_some_and(|(p, n)| digits(p) && digits(n));
    }
    if let Some(rest) = name.strip_prefix(".public-") {
        let parts = rest.split('-').collect::<Vec<_>>();
        return parts.len() == 3
            && objects::object_path(Path::new("."), parts[0]).is_ok()
            && digits(parts[1])
            && digits(parts[2]);
    }
    let parts = name
        .strip_prefix('.')
        .unwrap_or("")
        .split('.')
        .collect::<Vec<_>>();
    parts.len() == 3
        && objects::object_path(Path::new("."), parts[0]).is_ok()
        && digits(parts[1])
        && digits(parts[2])
}
fn directories(root: &Path) -> Result<Vec<String>, PersistError> {
    let mut dirs = vec![".hoh/objects/staging".to_owned()];
    let base = root.join(".hoh/objects/sha256");
    match std::fs::symlink_metadata(&base) {
        Ok(m) if m.file_type().is_symlink() => return Err(io("object tree is a symlink")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(dirs),
        Err(e) => return Err(io(e)),
        _ => {}
    }
    for item in std::fs::read_dir(base).map_err(io)? {
        let item = item.map_err(io)?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.len() == 2
            && name
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && item.file_type().map_err(io)?.is_dir()
        {
            dirs.push(format!(".hoh/objects/sha256/{name}"));
        }
    }
    Ok(dirs)
}

#[derive(Debug, Clone, Default)]
struct Discovery {
    candidates: Vec<Entry>,
    diagnostics: Vec<String>,
    /// Retained objects whose diagnostic this process listed in an earlier round (M4T03S4-208).
    listed_before: usize,
    /// Full lines recorded as listed only after this round's report is delivered (LOW9-R-101).
    pending_list: Vec<String>,
}
/// Diagnostics of this process, per project: an unregistered or damaged object stays across the hourly rounds
/// and would repeat its line every hour and at every start. It is listed once in full, then only counted.
static LISTED: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, std::collections::HashSet<String>>>,
> = std::sync::OnceLock::new();
fn retain(result: &mut Discovery, project: &Path, line: String) {
    let listed = LISTED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if listed.get(project).is_some_and(|set| set.contains(&line)) {
        result.listed_before += 1;
    } else {
        // Not recorded yet: a dropped scan or a failed sweep must still list this path next time.
        result.diagnostics.push(line.clone());
        result.pending_list.push(line);
    }
}

/// The report carrying `lines` was delivered. Later rounds of this process only count them.
fn note_delivered(project: &Path, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let mut listed = LISTED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let set = listed.entry(project.to_owned()).or_default();
    for line in lines {
        set.insert(line.clone());
    }
}
fn discover(
    conn: &Connection,
    project: &Path,
    closure: &roots::Closure,
    grace: Duration,
    now: SystemTime,
    hooks: &dyn super::super::FaultHooks,
) -> Result<Discovery, PersistError> {
    let pins = Pins::for_project(project).map_err(io)?;
    let mut result = Discovery {
        candidates: Vec::new(),
        // The closure's own diagnostics are reported by the sweep from the closure itself (M4T03S4-203).
        diagnostics: Vec::new(),
        listed_before: 0,
        pending_list: Vec::new(),
    };
    if closure.diagnostics.is_empty() {
        for dir in directories(project)? {
            // Refuse symlink components before even enumerating; deletion repeats descriptor-relative checks.
            let probe = format!("{dir}/probe");
            if let Err(e) = objects::open_relative(project, &probe)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                result.diagnostics.push(format!("{dir}: {e}"));
                continue;
            }
            let entries = match std::fs::read_dir(project.join(&dir)) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(io(e)),
            };
            for item in entries {
                let item = item.map_err(io)?;
                if !item.file_type().map_err(io)?.is_file() {
                    continue;
                }
                let name = item.file_name().to_string_lossy().into_owned();
                let path = format!("{dir}/{name}");
                let mut file = objects::open_relative(project, &path).map_err(io)?;
                let m = file.metadata().map_err(io)?;
                if !old(&m, now, grace) {
                    continue;
                }
                let sha = if objects::object_path(project, &name).is_ok()
                    && path == objects::relative_path(&name)
                {
                    if closure.names(&name) || pins.count(&name) > 0 {
                        continue;
                    }
                    if !stored(conn, &name, &path, m.len())? {
                        retain(
                            &mut result,
                            project,
                            format!("unregistered content-addressed object retained: {path}"),
                        );
                        continue;
                    }
                    Some(name)
                } else if staged(&name, dir.ends_with("/staging")) {
                    None
                } else {
                    continue;
                };
                if pins.count(&format!("staged:{path}")) > 0 {
                    continue;
                }
                let _read_pin = sha.as_ref().map(|sha| pins.pin(sha));
                if let Some(expected) = &sha {
                    hooks.object_gc_verifying(&path);
                    let (actual, size, _) = objects::inspect::inspect(&mut file).map_err(io)?;
                    let after = file.metadata().map_err(io)?;
                    if actual != *expected
                        || size != m.len()
                        || after.modified().map_err(io)? != m.modified().map_err(io)?
                        || (after.ctime(), after.ctime_nsec()) != (m.ctime(), m.ctime_nsec())
                    {
                        retain(
                            &mut result,
                            project,
                            format!("unsealed or damaged object retained: {path}"),
                        );
                        continue;
                    }
                }
                result.candidates.push(Entry {
                    path,
                    sha,
                    dev: m.dev(),
                    ino: m.ino(),
                    size: m.len(),
                    modified: m.modified().map_err(io)?,
                    ctime: (m.ctime(), m.ctime_nsec()),
                });
            }
        }
    }
    if result.listed_before > 0 {
        result.diagnostics.push(format!(
            "{} unregistered or damaged objects retained were reported earlier in this process",
            result.listed_before
        ));
    }
    Ok(result)
}

#[derive(Debug, Clone)]
pub(in crate::persistence) struct Mark {
    closure: roots::Closure,
    watermark: i64,
    files: Discovery,
    paths: roots::ArtifactPaths,
}
pub(super) fn mark(
    reader: Reader,
    root: &Path,
    grace: Duration,
    now: SystemTime,
    hooks: &dyn super::super::FaultHooks,
) -> Result<Mark, PersistError> {
    let root = same_project(&reader.conn, root)?;
    let tx = reader.conn.unchecked_transaction().map_err(sqlite_error)?;
    let watermark = tx
        .query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    let mut paths = roots::ArtifactPaths::default();
    hooks.object_gc_artifact_scan(paths.refresh(&tx, 0)?);
    let closure = roots::resolve(&tx, &root, &paths)?;
    let files = discover(&tx, &root, &closure, grace, now, hooks)?;
    // This is a read snapshot, not a writer transaction; ending it needs no commit or writer lifecycle hook.
    drop(tx);
    Ok(Mark {
        closure,
        watermark,
        files,
        paths,
    })
}
fn refresh(
    mark: &mut Mark,
    conn: &Connection,
    root: &Path,
    ctx: &writer::Ctx<'_>,
) -> Result<(), PersistError> {
    ctx.object_gc_refreshed();
    ctx.object_gc_artifact_scan(mark.paths.refresh(conn, mark.watermark)?);
    roots::resolve_after(conn, root, mark.watermark, &mut mark.closure, &mark.paths)?;
    mark.watermark = conn
        .query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    Ok(())
}

pub(in crate::persistence) fn scan(
    conn: &mut Connection,
    root: &Path,
    grace: Duration,
    mut mark: Mark,
    ctx: &writer::Ctx<'_>,
) -> Result<ObjectScan, PersistError> {
    let project = same_project(conn, root)?;
    let tx = writer::begin(conn, ctx)?;
    let files = std::mem::take(&mut mark.files);
    let result = ObjectScan {
        project: project.clone(),
        grace,
        candidates: files.candidates,
        diagnostics: files.diagnostics,
        pending_list: files.pending_list,
        mark,
        checked: None,
    };
    // Background maintenance is not the legacy command before_commit fault target. Keep the writer's
    // finish/invariant/error handling; GC has its own named transaction fault points below.
    writer::commit_unhooked(tx, ctx)?;
    Ok(result)
}

pub(in crate::persistence) fn sweep(
    conn: &mut Connection,
    mut scan: ObjectScan,
    ctx: &writer::Ctx<'_>,
) -> Result<(ObjectScan, GcReport), PersistError> {
    let project = same_project(conn, &scan.project)?;
    let pins = Pins::for_project(&project).map_err(io)?;
    let tx = writer::begin(conn, ctx)?;
    // Reuse the refreshed closure only while no other database work has changed its snapshot. A write
    // between batches defers the remaining candidates to a fresh collection, never authorizes a stale delete.
    // total_changes covers this sole writer (including rolled-back work conservatively); data_version also
    // detects commits on another connection. Both checks are constant work and run under BEGIN IMMEDIATE.
    let version = (
        tx.total_changes(),
        tx.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .map_err(sqlite_error)?,
    );
    let mut report = GcReport {
        diagnostics: std::mem::take(&mut scan.diagnostics),
        ..Default::default()
    };
    if scan.checked.is_some_and(|checked| checked != version) {
        scan.candidates.clear();
        report.diagnostics.push("object roots may have changed between GC batches; remaining objects retained for a fresh scan".into());
        writer::commit_unhooked(tx, ctx)?;
        note_delivered(&scan.project, &scan.pending_list);
        scan.pending_list.clear();
        return Ok((scan, report));
    }
    if scan.checked.is_none() {
        refresh(&mut scan.mark, &tx, &project, ctx)?;
        index(&tx, &scan.mark.closure)?;
        report
            .diagnostics
            .extend(scan.mark.closure.diagnostics.clone());
    }
    let closure = &scan.mark.closure;
    // Root queries, document stats and index rebuilding must precede the pin lock. Only bounded candidate
    // rechecks remain under it; put reservations still wait through tombstone commit and the last unlink.
    let counts = pins.lock();
    let mut removing = Vec::new();
    if closure.diagnostics.is_empty() {
        let end = scan.candidates.len().min(32);
        for entry in scan.candidates.drain(..end) {
            let key = entry
                .sha
                .clone()
                .unwrap_or_else(|| format!("staged:{}", entry.path));
            if counts.get(&key).copied().unwrap_or_default() > 0 {
                continue;
            }
            if let Some(sha) = &entry.sha
                && (closure.names(sha) || !stored(&tx, sha, &entry.path, entry.size)?)
            {
                continue;
            }
            let file = match objects::open_relative(&project, &entry.path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    report.diagnostics.push(format!("{}: {e}", entry.path));
                    continue;
                }
            };
            let m = file.metadata().map_err(io)?;
            if m.dev() != entry.dev
                || m.ino() != entry.ino
                || m.len() != entry.size
                || m.modified().map_err(io)? != entry.modified
                || (m.ctime(), m.ctime_nsec()) != entry.ctime
                || !old(&m, ctx.now(), scan.grace)
            {
                continue;
            }
            if let Some(sha) = &entry.sha {
                // Off-writer verification sealed this exact dev/ino/size/mtime/ctime identity. Its final
                // metadata and roots/pins were checked in this transaction; no body I/O holds the writer.
                let inserted = tx.execute("INSERT OR IGNORE INTO ui_object_tombstones(object_sha256,collected_at,reason) VALUES(?1,?2,'unreferenced_after_grace')",params![sha,crate::time::rfc3339_millis_utc(ctx.now())]).map_err(sqlite_error)?;
                if inserted > 0 {
                    ctx.object_gc_tombstone(sha);
                }
            }
            removing.push(entry);
        }
    }
    if !closure.diagnostics.is_empty() {
        scan.candidates.clear();
    }
    ctx.at(super::super::WritePoint::StateWritten);
    writer::commit_unhooked(tx, ctx)?;
    // Record our own writes, but keep the data_version observed inside the transaction: a concurrent
    // connection committing after ours must invalidate the next batch too.
    scan.checked = Some((conn.total_changes(), version.1));
    ctx.at(super::super::WritePoint::Committed);
    for entry in removing {
        match objects::remove_managed(&project, &entry.path, entry.dev, entry.ino) {
            Ok(true) => {
                if let Some(sha) = entry.sha {
                    report.collected.push(sha);
                } else {
                    report.removed_staged.push(entry.path);
                }
            }
            Ok(false) => report
                .diagnostics
                .push(format!("changed during unlink: {}", entry.path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => report
                .diagnostics
                .push(format!("pending tombstone {}: {e}", entry.path)),
        }
    }
    drop(counts);
    if scan.candidates.is_empty() {
        note_delivered(&scan.project, &scan.pending_list);
        scan.pending_list.clear();
    }
    Ok((scan, report))
}

impl ObjectScan {
    pub(super) fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }
}

#[cfg(all(test, debug_assertions))]
mod mark_tests;
/// The resolver before the mark was compacted (IDLERSS-01): what `mark_tests` compares with.
#[cfg(all(test, debug_assertions))]
#[allow(dead_code)]
mod reference;

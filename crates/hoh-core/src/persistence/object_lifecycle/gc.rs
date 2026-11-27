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
}
#[derive(Debug, Clone)]
pub struct ObjectScan {
    project: PathBuf,
    grace: Duration,
    candidates: Vec<Entry>,
    diagnostics: Vec<String>,
    mark: Mark,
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
fn referenced(closure: &roots::Closure, sha: &str) -> bool {
    closure.hashes.contains(sha)
}
fn index(conn: &Connection, closure: &roots::Closure) -> Result<(), PersistError> {
    if closure.diagnostics.is_empty() {
        conn.execute("DELETE FROM ui_object_references", [])
            .map_err(sqlite_error)?;
    }
    for (kind, id, sha, artifact) in &closure.refs {
        conn.execute("INSERT INTO ui_object_references(owner_kind,owner_id,object_sha256,artifact_id) VALUES(?1,?2,?3,?4) ON CONFLICT(owner_kind,owner_id,object_sha256) DO UPDATE SET artifact_id=coalesce(excluded.artifact_id,ui_object_references.artifact_id)",params![kind,id,sha,artifact]).map_err(sqlite_error)?;
    }
    Ok(())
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

#[derive(Debug, Clone)]
pub(in crate::persistence) struct Mark {
    closure: roots::Closure,
    watermark: i64,
}
pub(super) fn mark(reader: Reader, root: &Path) -> Result<Mark, PersistError> {
    let root = same_project(&reader.conn, root)?;
    let tx = reader.conn.unchecked_transaction().map_err(sqlite_error)?;
    let watermark = tx
        .query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    let closure = roots::resolve_after(&tx, &root, 0)?;
    tx.commit().map_err(sqlite_error)?;
    Ok(Mark { closure, watermark })
}
fn refresh(mark: &mut Mark, conn: &Connection, root: &Path) -> Result<(), PersistError> {
    mark.closure
        .extend(roots::resolve_after(conn, root, mark.watermark)?);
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
    refresh(&mut mark, &tx, &project)?;
    let closure = &mark.closure;
    index(&tx, closure)?;
    let pins = Pins::for_project(&project).map_err(io)?;
    let mut result = ObjectScan {
        project: project.clone(),
        grace,
        candidates: vec![],
        diagnostics: closure.diagnostics.clone(),
        mark: mark.clone(),
    };
    if closure.diagnostics.is_empty() {
        for dir in directories(&project)? {
            // Refuse symlink components before even enumerating; deletion repeats descriptor-relative checks.
            let probe = format!("{dir}/probe");
            if let Err(e) = objects::open_relative(&project, &probe)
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
                let file = objects::open_relative(&project, &path).map_err(io)?;
                let m = file.metadata().map_err(io)?;
                if !old(&m, ctx.now(), grace) {
                    continue;
                }
                let sha = if objects::object_path(&project, &name).is_ok()
                    && path == objects::relative_path(&name)
                {
                    if referenced(closure, &name) || pins.count(&name) > 0 {
                        continue;
                    }
                    if !stored(&tx, &name, &path, m.len())? {
                        result.diagnostics.push(format!(
                            "unregistered content-addressed object retained: {path}"
                        ));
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
                result.candidates.push(Entry {
                    path,
                    sha,
                    dev: m.dev(),
                    ino: m.ino(),
                    size: m.len(),
                    modified: m.modified().map_err(io)?,
                });
            }
        }
    }
    writer::commit(tx, ctx)?;
    Ok(result)
}

pub(in crate::persistence) fn sweep(
    conn: &mut Connection,
    mut scan: ObjectScan,
    ctx: &writer::Ctx<'_>,
) -> Result<GcReport, PersistError> {
    let project = same_project(conn, &scan.project)?;
    let pins = Pins::for_project(&project).map_err(io)?;
    let tx = writer::begin(conn, ctx)?;
    // This lock also gates put reservations and read pins. Keep it through commit and unlink.
    let counts = pins.lock();
    refresh(&mut scan.mark, &tx, &project)?;
    let closure = &scan.mark.closure;
    index(&tx, closure)?;
    let mut report = GcReport {
        diagnostics: scan.diagnostics,
        ..Default::default()
    };
    report.diagnostics.extend(closure.diagnostics.clone());
    let mut removing = Vec::new();
    if closure.diagnostics.is_empty() {
        for entry in scan.candidates {
            let key = entry
                .sha
                .clone()
                .unwrap_or_else(|| format!("staged:{}", entry.path));
            if counts.get(&key).copied().unwrap_or_default() > 0 {
                continue;
            }
            if let Some(sha) = &entry.sha
                && (referenced(closure, sha) || !stored(&tx, sha, &entry.path, entry.size)?)
            {
                continue;
            }
            let mut file = match objects::open_relative(&project, &entry.path) {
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
                || !old(&m, ctx.now(), scan.grace)
            {
                continue;
            }
            if let Some(sha) = &entry.sha {
                // A registered final filename is sealed only if its bytes still match its digest.
                use sha2::{Digest, Sha256};
                use std::io::Read;
                let mut digest = Sha256::new();
                let mut size = 0;
                let mut buffer = [0; 65536];
                loop {
                    let n = file.read(&mut buffer).map_err(io)?;
                    if n == 0 {
                        break;
                    }
                    digest.update(&buffer[..n]);
                    size += n as u64;
                }
                let actual = digest
                    .finalize()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                let after = file.metadata().map_err(io)?;
                if after.len() != m.len()
                    || after.mtime_nsec() != m.mtime_nsec()
                    || after.mtime() != m.mtime()
                    || after.ctime_nsec() != m.ctime_nsec()
                    || after.ctime() != m.ctime()
                {
                    report
                        .diagnostics
                        .push(format!("object changed while verifying: {}", entry.path));
                    continue;
                }
                if actual != *sha || size != entry.size {
                    report.diagnostics.push(format!(
                        "unsealed or damaged object retained: {}",
                        entry.path
                    ));
                    continue;
                }
                tx.execute("INSERT OR IGNORE INTO ui_object_tombstones(object_sha256,collected_at,reason) VALUES(?1,?2,'unreferenced_after_grace')",params![sha,crate::time::rfc3339_millis_utc(ctx.now())]).map_err(sqlite_error)?;
            }
            removing.push(entry);
        }
    }
    ctx.at(super::super::WritePoint::StateWritten);
    writer::commit(tx, ctx)?;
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
    for diagnostic in &report.diagnostics {
        eprintln!("hoh host: {diagnostic}");
    }
    Ok(report)
}

//! Bounded streaming literal UTF-8 search (`GET /v1/artifacts/{artifact_id}/search`, OpenAPI `searchArtifact`, CR-028 §2/D7).
//!
//! Shares only the route table in `http.rs` with sibling slice 4 (`GET /v1/artifacts/{artifact_id}`).

use super::http::{Shared, read, store_error};
use super::query::{invalid_query, parse_raw_query};
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use hoh_core::objects::pins::Pins;
use hoh_core::persistence::{ArtifactRecord, Cursor, query_digest};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};
#[cfg(test)]
use unicode_segmentation::UnicodeSegmentation as _;

const ROUTE: &str = "artifact_search";
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 100;
const MAX_QUERY_BYTES: usize = 256;
const MAX_CONTEXT_BYTES: usize = 256;
const MAX_ARTIFACT_ID_LEN: usize = 160;
const WINDOW_BYTES: u64 = 8 * 1024 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;
const CACHE_CAPACITY: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ValidationKey {
    sha256: String,
    dev: u64,
    ino: u64,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CachedKind {
    Text,
    Binary,
}

/// Process-local cache of full-file SHA-256 + UTF-8/no-NUL validation keyed by stat identity (Q11).
pub(super) struct SearchValidationCache {
    entries: Mutex<HashMap<ValidationKey, CachedKind>>,
    /// Debug builds only (M4LOW4-102): one-shot hook run right before the post-pin `artifact_record` re-read.
    #[cfg(debug_assertions)]
    before_reread: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl SearchValidationCache {
    pub(super) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            #[cfg(debug_assertions)]
            before_reread: Mutex::new(None),
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn set_before_reread(&self, hook: impl FnOnce() + Send + 'static) {
        *self.before_reread.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }

    fn get(&self, key: &ValidationKey) -> Option<CachedKind> {
        self.entries.lock().ok()?.get(key).copied()
    }

    fn insert(&self, key: ValidationKey, kind: CachedKind) {
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= CACHE_CAPACITY {
                guard.clear();
            }
            guard.insert(key, kind);
        }
    }
}

#[derive(Debug)]
struct SearchMatch {
    byte_offset: u64,
    length: usize,
    context: String,
}

#[derive(Debug)]
struct SearchPage {
    items: Vec<SearchMatch>,
    next_cursor: Option<String>,
}

enum SearchError {
    InvalidQuery {
        param: &'static str,
        message: String,
    },
    NotFound {
        reason: &'static str,
        message: String,
    },
    InvalidArtifact {
        reason: &'static str,
        message: String,
    },
    NotText,
    Unreadable {
        reason: &'static str,
        retryable: bool,
        message: String,
    },
}

fn artifact_error(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
    retryable: bool,
    details: serde_json::Value,
) -> Response {
    (
        status,
        axum::Json(json!({
            "code": code,
            "message": message.into(),
            "retryable": retryable,
            "current_revision": serde_json::Value::Null,
            "details": details,
        })),
    )
        .into_response()
}

pub(super) async fn search_artifact(
    State(shared): State<Arc<Shared>>,
    UrlPath(artifact_id): UrlPath<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    if artifact_id.is_empty() || artifact_id.len() > MAX_ARTIFACT_ID_LEN {
        return invalid_query(
            true,
            "artifact_id",
            "artifact_id must be between 1 and 160 characters",
        );
    }
    // OpenAPI: QUERY_INVALID names the invalid parameter itself (M4T03S5-206), the first one in URL order
    // (M4LOW4-001/007).
    let params = match parse_raw_query(raw.as_deref(), |k| {
        matches!(k, "query" | "limit" | "cursor")
    }) {
        Ok(p) => p,
        Err(e) => return invalid_query(true, e.param(), e.message()),
    };
    let Some(query) = params.get("query").cloned() else {
        return invalid_query(true, "query", "query parameter is required");
    };
    if query.is_empty() || query.len() > MAX_QUERY_BYTES {
        return invalid_query(true, "query", "query must be 1 to 256 UTF-8 bytes");
    }
    let limit = match params.get("limit") {
        None => DEFAULT_LIMIT,
        Some(raw_limit) => match raw_limit.parse::<usize>() {
            Ok(n) if (1..=MAX_LIMIT).contains(&n) => n,
            _ => return invalid_query(true, "limit", "limit must be an integer between 1 and 100"),
        },
    };
    let cursor = params.get("cursor").cloned();

    let lookup_id = artifact_id.clone();
    let record = match read(&shared, move |r| r.artifact_record(&lookup_id)).await {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            return artifact_error(
                StatusCode::NOT_FOUND,
                "ARTIFACT_NOT_FOUND",
                format!("artifact {artifact_id} is not registered"),
                false,
                json!({"artifact_id": artifact_id, "reason": "unknown_id"}),
            );
        }
        Err(e) => return store_error(&shared, "", e).await,
    };
    #[cfg(debug_assertions)]
    debug_collect(&shared, SearchGcSeam::BeforePin).await;

    if record.tombstoned {
        return artifact_error(
            StatusCode::NOT_FOUND,
            "ARTIFACT_NOT_FOUND",
            format!("artifact {artifact_id} has been collected"),
            false,
            json!({"artifact_id": artifact_id, "reason": "collected"}),
        );
    }

    // Slice 4's read pin, as `GET /v1/artifacts/{id}` takes it (M4T03INT2-R1): acquiring it may wait behind a GC
    // sweep, so the tombstone is read again after it and never trusted from the first lookup; held through the
    // search, it keeps a collection from removing the file between the lookup and the open.
    let pin_root = shared.root.clone();
    let pin_sha = record.sha256.clone();
    let pin = match super::begun::spawn_blocking(move || {
        Pins::for_project(&pin_root).map(|pins| pins.pin(&pin_sha))
    })
    .await
    {
        Ok(Ok(pin)) => pin,
        Ok(Err(e)) => return search_failure(&artifact_id, map_open_err(e)),
        Err(e) => {
            return search_failure(
                &artifact_id,
                SearchError::Unreadable {
                    reason: "io",
                    retryable: true,
                    message: format!("artifact pin task aborted: {e}"),
                },
            );
        }
    };
    #[cfg(debug_assertions)]
    debug_before_reread(&shared);
    let lookup_id = artifact_id.clone();
    let record = match read(&shared, move |r| r.artifact_record(&lookup_id)).await {
        Ok(Some(now)) if now.tombstoned => {
            return artifact_error(
                StatusCode::NOT_FOUND,
                "ARTIFACT_NOT_FOUND",
                format!("artifact {artifact_id} has been collected"),
                false,
                json!({"artifact_id": artifact_id, "reason": "collected"}),
            );
        }
        Ok(Some(now)) => now,
        Ok(None) => {
            return artifact_error(
                StatusCode::NOT_FOUND,
                "ARTIFACT_NOT_FOUND",
                format!("artifact {artifact_id} is not registered"),
                false,
                json!({"artifact_id": artifact_id, "reason": "unknown_id"}),
            );
        }
        Err(e) => return store_error(&shared, "", e).await,
    };
    #[cfg(debug_assertions)]
    debug_collect(&shared, SearchGcSeam::AfterReread).await;

    let shared_clone = shared.clone();
    let art_id_for_err = artifact_id.clone();
    let result = super::begun::spawn_blocking(move || {
        let _pin = pin;
        run_search(&shared_clone, &record, &query, limit, cursor.as_deref())
    })
    .await;

    match result {
        Ok(Ok(page)) => {
            let items: Vec<_> = page
                .items
                .into_iter()
                .map(|m| {
                    json!({
                        "byte_offset": m.byte_offset,
                        "length": m.length,
                        "context": m.context,
                    })
                })
                .collect();
            (
                StatusCode::OK,
                axum::Json(json!({
                    "items": items,
                    "next_cursor": page.next_cursor,
                })),
            )
                .into_response()
        }
        Ok(Err(error)) => search_failure(&art_id_for_err, error),
        Err(join_err) => search_failure(
            &art_id_for_err,
            SearchError::Unreadable {
                reason: "io",
                retryable: true,
                message: format!("artifact search task aborted: {join_err}"),
            },
        ),
    }
}

/// The error envelope of a failed search (OpenAPI `searchArtifact`): the locked shape, the reason in `details`.
fn search_failure(artifact_id: &str, error: SearchError) -> Response {
    match error {
        SearchError::InvalidQuery { param, message } => invalid_query(true, param, message),
        SearchError::NotFound { reason, message } => artifact_error(
            StatusCode::NOT_FOUND,
            "ARTIFACT_NOT_FOUND",
            message,
            false,
            json!({"artifact_id": artifact_id, "reason": reason}),
        ),
        SearchError::InvalidArtifact { reason, message } => artifact_error(
            StatusCode::CONFLICT,
            "ARTIFACT_INVALID",
            message,
            false,
            json!({"artifact_id": artifact_id, "reason": reason}),
        ),
        SearchError::NotText => artifact_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "ARTIFACT_NOT_TEXT",
            format!("artifact {artifact_id} is not valid UTF-8 text"),
            false,
            json!({"artifact_id": artifact_id, "reason": "not_text"}),
        ),
        SearchError::Unreadable {
            reason,
            retryable,
            message,
        } => artifact_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ARTIFACT_UNREADABLE",
            message,
            retryable,
            json!({"artifact_id": artifact_id, "reason": reason}),
        ),
    }
}

/// Where the debug collection of one `searchArtifact` request runs (debug builds only).
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchGcSeam {
    /// Between the tombstone lookup and the read pin, where the GC race of M4T03INT2-R1 lies.
    BeforePin,
    /// After the read pin and the tombstone re-read, before the open: the pin must keep the object (M4LOW4-002).
    AfterReread,
}

/// Debug seam (M4T03INT2-R1, M4LOW4-002): when a test asked for it at `at`, this one request collects unreferenced
/// objects here.
#[cfg(debug_assertions)]
async fn debug_collect(shared: &Arc<Shared>, at: SearchGcSeam) {
    let grace = {
        let mut armed = shared
            .collect_in_artifact_search
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match *armed {
            Some((seam, grace)) if seam == at => {
                *armed = None;
                grace
            }
            _ => return,
        }
    };
    let owner = shared.clone();
    let collected = super::begun::spawn_blocking(move || {
        owner
            .store
            .collect_objects_blocking(&owner.root, grace, &tokio::runtime::Handle::current())
    })
    .await;
    match collected {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => eprintln!("hoh host: artifact search debug collection failed: {e}"),
        Err(e) => eprintln!("hoh host: artifact search debug collection aborted: {e}"),
    }
}

/// Debug seam (M4LOW4-004): when a test asked for it, this one search runs the test's hook on its search thread with
/// the file's path, after every path check and right before the open, so the file can be swapped in that window.
#[cfg(debug_assertions)]
fn debug_before_file_open(shared: &Shared, path: &Path) {
    let hook = shared
        .before_artifact_search_file_open
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(hook) = hook {
        hook(path);
    }
}

/// Debug seam (M4LOW4-102): when a test asked for it, runs once right before the post-pin `artifact_record` re-read.
#[cfg(debug_assertions)]
fn debug_before_reread(shared: &Shared) {
    let hook = shared
        .search_cache
        .before_reread
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(hook) = hook {
        hook();
    }
}

fn normal_components(rel: &str) -> Option<Vec<std::ffi::OsString>> {
    if rel.is_empty() {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let mut out = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => out.push(seg.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Walk intermediate directory components relative to `root` using `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`
/// so no intermediate symlink can escape the project root (M4LOW4-101, matching `artifacts::open` and `objects::open_relative`).
fn open_parent_nofollow(
    root: &Path,
    components: &[std::ffi::OsString],
) -> std::io::Result<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let mut dir = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    for comp in &components[..components.len() - 1] {
        dir = openat(
            &dir,
            comp,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
    }
    Ok(dir)
}

fn openat_nonblocking(dir: &rustix::fd::OwnedFd, name: &std::ffi::OsStr) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let fd = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(File::from(fd))
}

fn map_open_err(err: std::io::Error) -> SearchError {
    if matches!(
        rustix::io::Errno::from_io_error(&err),
        Some(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR)
    ) {
        return SearchError::Unreadable {
            reason: "io",
            retryable: false,
            message: "artifact path contains a disallowed symlink or non-directory component"
                .to_owned(),
        };
    }
    match err.kind() {
        ErrorKind::NotFound => SearchError::NotFound {
            reason: "missing_file",
            message: "artifact file is missing on disk".to_owned(),
        },
        ErrorKind::PermissionDenied => SearchError::Unreadable {
            reason: "permission",
            retryable: false,
            message: "artifact file is not readable due to permissions".to_owned(),
        },
        _ => SearchError::Unreadable {
            reason: "io",
            retryable: true,
            message: "artifact file could not be read".to_owned(),
        },
    }
}

fn run_search(
    shared: &Shared,
    record: &ArtifactRecord,
    query: &str,
    limit: usize,
    raw_cursor: Option<&str>,
) -> Result<SearchPage, SearchError> {
    let Some(components) = normal_components(&record.path) else {
        return Err(SearchError::NotFound {
            reason: "missing_file",
            message: "artifact path is invalid".to_owned(),
        });
    };
    let mut full_path = shared.root.clone();
    for c in &components {
        full_path.push(c);
    }

    // M4LOW4-101: walk intermediate directories with `openat(..., O_DIRECTORY | O_NOFOLLOW)` so an
    // intermediate symlink is refused with ELOOP (retryable=false). A final symlink whose target
    // stays inside the project root is still resolved and then opened component-wise via openat.
    let parent = open_parent_nofollow(&shared.root, &components).map_err(map_open_err)?;
    let Some(last) = components.last() else {
        return Err(SearchError::NotFound {
            reason: "missing_file",
            message: "artifact path is invalid".to_owned(),
        });
    };
    let final_is_symlink = rustix::fs::statat(&parent, last, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
        .map(|st| rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Symlink)
        .unwrap_or(false);
    let (open_dir, open_name, open_path) = if final_is_symlink {
        let root_canon = std::fs::canonicalize(&shared.root).map_err(map_open_err)?;
        let target_canon = std::fs::canonicalize(&full_path).map_err(map_open_err)?;
        let Ok(rel_target) = target_canon.strip_prefix(&root_canon) else {
            return Err(SearchError::NotFound {
                reason: "missing_file",
                message: "artifact symlink escapes project root".to_owned(),
            });
        };
        let target_comps: Vec<std::ffi::OsString> = rel_target
            .components()
            .filter_map(|c| match c {
                Component::Normal(seg) => Some(seg.to_os_string()),
                _ => None,
            })
            .collect();
        if target_comps.is_empty() {
            return Err(SearchError::NotFound {
                reason: "missing_file",
                message: "artifact symlink target is invalid".to_owned(),
            });
        }
        let target_parent =
            open_parent_nofollow(&root_canon, &target_comps).map_err(map_open_err)?;
        let Some(target_last) = target_comps.last().cloned() else {
            return Err(SearchError::NotFound {
                reason: "missing_file",
                message: "artifact symlink target is invalid".to_owned(),
            });
        };
        (target_parent, target_last, target_canon)
    } else {
        (parent, last.clone(), full_path)
    };

    // Opened as `GET /v1/artifacts/{id}` and `objects::open_relative` open (M4T03S5-205, M4LOW4-004,
    // M4LOW4-101): component-wise openat + nonblocking, so a FIFO put at the path after the checks
    // never waits for a writer on this begun-counted thread, and without following a final symlink
    // swapped in before open (ELOOP -> retryable=false); the type is checked on the open descriptor.
    #[cfg(debug_assertions)]
    debug_before_file_open(shared, &open_path);
    #[cfg(not(debug_assertions))]
    let _ = open_path;
    let mut file = openat_nonblocking(&open_dir, &open_name).map_err(map_open_err)?;
    let meta = file.metadata().map_err(map_open_err)?;
    if !meta.is_file() {
        return Err(SearchError::Unreadable {
            reason: "io",
            retryable: false,
            message: "artifact path is not a regular file".to_owned(),
        });
    }
    if meta.len() != record.bytes {
        return Err(SearchError::InvalidArtifact {
            reason: "size_mismatch",
            message: format!(
                "artifact {} size on disk does not match registered size",
                record.artifact_id
            ),
        });
    }

    let key = ValidationKey {
        sha256: record.sha256.clone(),
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.len(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime_sec: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    };
    let kind = match shared.search_cache.get(&key) {
        Some(cached) => cached,
        None => {
            let validated = validate_full_file(&mut file, record)?;
            shared.search_cache.insert(key, validated);
            validated
        }
    };

    if kind == CachedKind::Binary || record.text_kind.as_deref() == Some("binary") {
        return Err(SearchError::NotText);
    }

    let qbytes = query.as_bytes();
    let qlen = qbytes.len();
    let digest = query_digest(&json!({
        "artifact_id": record.artifact_id,
        "sha256": record.sha256,
        "query": query,
        "limit": limit,
    }));

    let (next_start, scanned_offset) = match raw_cursor {
        None => (0u64, 0u64),
        Some(encoded) => {
            let cur = Cursor::decode(encoded).map_err(|e| SearchError::InvalidQuery {
                param: "cursor",
                message: e.to_string(),
            })?;
            if cur.route != ROUTE
                || cur.run.is_some()
                || cur.query_digest != digest
                || cur.h != 0
                || cur.generation != 0
            {
                return Err(SearchError::InvalidQuery {
                    param: "cursor",
                    message: "cursor does not match artifact, hash, query, or limit".to_owned(),
                });
            }
            let (ns, so) =
                parse_position(&cur.position).ok_or_else(|| SearchError::InvalidQuery {
                    param: "cursor",
                    message: "cursor position is malformed".to_owned(),
                })?;
            if ns > so || so > record.bytes || (so - ns) >= qlen as u64 {
                return Err(SearchError::InvalidQuery {
                    param: "cursor",
                    message: "cursor offsets are out of bounds".to_owned(),
                });
            }
            (ns, so)
        }
    };

    let file_size = record.bytes;
    let window_end = scanned_offset.saturating_add(WINDOW_BYTES).min(file_size);

    let mut match_offsets = Vec::new();
    let mut hit_limit = false;

    if next_start.saturating_add(qlen as u64) <= window_end {
        file.seek(SeekFrom::Start(next_start))
            .map_err(map_open_err)?;
        let mut file_pos = next_start;
        let mut buf: Vec<u8> = Vec::with_capacity(CHUNK_BYTES + qlen);
        let mut buf_file_offset = next_start;
        let mut read_chunk = vec![0u8; CHUNK_BYTES];

        while file_pos < window_end && !hit_limit {
            let to_read = CHUNK_BYTES.min((window_end - file_pos) as usize);
            let n = file
                .read(&mut read_chunk[..to_read])
                .map_err(map_open_err)?;
            if n == 0 {
                return Err(SearchError::InvalidArtifact {
                    reason: "size_mismatch",
                    message: format!("artifact {} truncated during read", record.artifact_id),
                });
            }
            file_pos += n as u64;
            buf.extend_from_slice(&read_chunk[..n]);

            let mut scan_idx = 0usize;
            while scan_idx + qlen <= buf.len() {
                if let Some(rel) = find_subslice(&buf[scan_idx..], qbytes) {
                    let m_idx = scan_idx + rel;
                    match_offsets.push(buf_file_offset + m_idx as u64);
                    if match_offsets.len() == limit {
                        hit_limit = true;
                        break;
                    }
                    // Advance by 1 byte so overlapping literal matches are preserved.
                    scan_idx = m_idx + 1;
                } else {
                    break;
                }
            }

            if !hit_limit && buf.len() >= qlen {
                let keep = qlen - 1;
                let drop_len = buf.len() - keep;
                buf.drain(..drop_len);
                buf_file_offset += drop_len as u64;
            }
        }
    }

    let next_cursor = if hit_limit {
        let last_start = *match_offsets.last().unwrap_or(&next_start);
        let new_next_start = last_start.saturating_add(1);
        let new_scanned = new_next_start.max(scanned_offset);
        if new_next_start.saturating_add(qlen as u64) <= file_size {
            Some(
                Cursor {
                    route: ROUTE.to_owned(),
                    run: None,
                    query_digest: digest,
                    h: 0,
                    generation: 0,
                    position: format!("{new_next_start}:{new_scanned}"),
                }
                .encode(),
            )
        } else {
            None
        }
    } else if window_end < file_size {
        let new_next_start = window_end.saturating_sub((qlen - 1) as u64).max(next_start);
        if new_next_start.saturating_add(qlen as u64) <= file_size {
            Some(
                Cursor {
                    route: ROUTE.to_owned(),
                    run: None,
                    query_digest: digest,
                    h: 0,
                    generation: 0,
                    position: format!("{new_next_start}:{window_end}"),
                }
                .encode(),
            )
        } else {
            None
        }
    } else {
        None
    };

    let mut items = Vec::with_capacity(match_offsets.len());
    for offset in match_offsets {
        let context = extract_context(&mut file, file_size, offset, qlen)?;
        items.push(SearchMatch {
            byte_offset: offset,
            length: qlen,
            context,
        });
    }

    Ok(SearchPage { items, next_cursor })
}

fn parse_position(pos: &str) -> Option<(u64, u64)> {
    let (a, b) = pos.split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let last_start = haystack.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        if let Some(pos) = haystack[i..=last_start].iter().position(|&b| b == first) {
            let idx = i + pos;
            if &haystack[idx..idx + needle.len()] == needle {
                return Some(idx);
            }
            i = idx + 1;
        } else {
            break;
        }
    }
    None
}

fn validate_full_file(file: &mut File, record: &ArtifactRecord) -> Result<CachedKind, SearchError> {
    file.seek(SeekFrom::Start(0)).map_err(map_open_err)?;
    let mut hasher = Sha256::new();
    let mut utf8 = StreamingUtf8::new();
    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(map_open_err)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        let chunk = &buf[..n];
        hasher.update(chunk);
        utf8.push(chunk);
    }
    if total != record.bytes {
        return Err(SearchError::InvalidArtifact {
            reason: "size_mismatch",
            message: format!(
                "artifact {} byte count changed during validation",
                record.artifact_id
            ),
        });
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if hex != record.sha256 {
        return Err(SearchError::InvalidArtifact {
            reason: "hash_mismatch",
            message: format!(
                "artifact {} digest does not match registered sha256",
                record.artifact_id
            ),
        });
    }
    Ok(if utf8.finish() {
        CachedKind::Text
    } else {
        CachedKind::Binary
    })
}

/// Streaming full-file UTF-8 validator rejecting NUL bytes (`0x00`), carrying at most 3 bytes across chunks.
struct StreamingUtf8 {
    carry: [u8; 4],
    carry_len: usize,
    valid: bool,
}

impl StreamingUtf8 {
    fn new() -> Self {
        Self {
            carry: [0; 4],
            carry_len: 0,
            valid: true,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if !self.valid || chunk.is_empty() {
            return;
        }
        if chunk.contains(&0) {
            self.valid = false;
            return;
        }
        let mut slice = chunk;
        if self.carry_len > 0 {
            let take = (4 - self.carry_len).min(slice.len());
            let mut tmp = [0u8; 4];
            tmp[..self.carry_len].copy_from_slice(&self.carry[..self.carry_len]);
            tmp[self.carry_len..self.carry_len + take].copy_from_slice(&slice[..take]);
            let combined = &tmp[..self.carry_len + take];
            match std::str::from_utf8(combined) {
                Ok(_) => {
                    self.carry_len = 0;
                    slice = &slice[take..];
                }
                Err(e) => {
                    if e.valid_up_to() > 0 {
                        let consumed = e.valid_up_to().saturating_sub(self.carry_len);
                        self.carry_len = 0;
                        slice = &slice[consumed..];
                    } else if e.error_len().is_some() {
                        self.valid = false;
                        return;
                    } else {
                        self.carry[self.carry_len..self.carry_len + take]
                            .copy_from_slice(&slice[..take]);
                        self.carry_len += take;
                        return;
                    }
                }
            }
        }

        match std::str::from_utf8(slice) {
            Ok(_) => {}
            Err(e) => {
                if e.error_len().is_some() {
                    self.valid = false;
                } else {
                    let rem = &slice[e.valid_up_to()..];
                    self.carry[..rem.len()].copy_from_slice(rem);
                    self.carry_len = rem.len();
                }
            }
        }
    }

    fn finish(self) -> bool {
        self.valid && self.carry_len == 0
    }
}

/// Extra padding bytes beyond `MAX_CONTEXT_BYTES` when reading context windows so any grapheme
/// crossing a clipped window edge is guaranteed > `MAX_CONTEXT_BYTES` and can be safely excluded.
const CONTEXT_READ_PAD: u64 = (MAX_CONTEXT_BYTES + 8) as u64;
/// Maximum backward byte scan allowed to resolve pre-context-dependent UAX #29 grapheme
/// boundaries (e.g. long Regional Indicator runs or ZWJ chains, M4T03S5-303). If a boundary
/// cannot be proven within this budget, context conservatively returns empty rather than guessing.
const MAX_PRECONTEXT_SCAN_BYTES: u64 = 64 * 1024;
/// Chunk size for incremental backward pre-context reads when `GraphemeCursor` requests `PreContext`.
const PRECONTEXT_CHUNK_BYTES: u64 = 4096;

/// Read `file[start..end]` and trim at most 3 leading UTF-8 continuation bytes (when `start > 0`)
/// and any incomplete trailing UTF-8 scalar, returning `(aligned_start, valid_utf8)`.
fn read_utf8_window(
    file: &mut File,
    start: u64,
    end: u64,
    allow_trim_tail: bool,
) -> Result<(u64, String), SearchError> {
    let to_read = usize::try_from(end.saturating_sub(start)).map_err(|_| SearchError::NotText)?;
    let mut raw = vec![0u8; to_read];
    file.seek(SeekFrom::Start(start)).map_err(map_open_err)?;
    file.read_exact(&mut raw).map_err(map_open_err)?;

    let mut lead = 0usize;
    if start > 0 {
        while lead < raw.len() && lead < 3 && (raw[lead] & 0xC0) == 0x80 {
            lead += 1;
        }
    }
    let mut tail = raw.len();
    let valid = loop {
        match std::str::from_utf8(&raw[lead..tail]) {
            Ok(s) => break s.to_owned(),
            Err(e) => {
                if allow_trim_tail && e.error_len().is_none() {
                    tail = lead + e.valid_up_to();
                } else {
                    return Err(SearchError::NotText);
                }
            }
        }
    };
    Ok((start + lead as u64, valid))
}

/// Supply bounded backward pre-context to `cursor` whenever `GraphemeCursor` returns
/// `GraphemeIncomplete::PreContext(offset)`. Returns `Ok(true)` if context was supplied,
/// `Ok(false)` if the 64 KiB pre-context budget was exhausted before proving the boundary.
fn provide_bounded_precontext(
    file: &mut File,
    cursor: &mut unicode_segmentation::GraphemeCursor,
    win_start: u64,
    req_end: usize,
) -> Result<bool, SearchError> {
    let req_end_u64 = req_end as u64;
    let budget_floor = win_start.saturating_sub(MAX_PRECONTEXT_SCAN_BYTES);
    if req_end_u64 == 0 || req_end_u64 <= budget_floor {
        return Ok(false);
    }
    let req_start = req_end_u64
        .saturating_sub(PRECONTEXT_CHUNK_BYTES)
        .max(budget_floor);
    let (actual_start, pre_str) = read_utf8_window(file, req_start, req_end_u64, false)?;
    if pre_str.is_empty() {
        return Ok(false);
    }
    cursor.provide_context(&pre_str, actual_start as usize);
    Ok(true)
}

/// Extract valid UTF-8 context around `[match_offset .. match_offset + match_len)`,
/// clipped at exact original-text Unicode extended grapheme boundaries (preserving long
/// Regional Indicator parity and other pre-context-dependent UAX #29 rules via `GraphemeCursor`)
/// and at most 256 encoded bytes. Conservatively returns empty if boundaries cannot be proven
/// within the bounded pre-context scan budget.
fn extract_context(
    file: &mut File,
    file_size: u64,
    match_offset: u64,
    match_len: usize,
) -> Result<String, SearchError> {
    let Ok(file_len_usize) = usize::try_from(file_size) else {
        return Ok(String::new());
    };
    let raw_start = match_offset.saturating_sub(CONTEXT_READ_PAD);
    let raw_end = match_offset
        .saturating_add(match_len as u64)
        .saturating_add(CONTEXT_READ_PAD)
        .min(file_size);
    let (win_start, window_str) = read_utf8_window(file, raw_start, raw_end, true)?;
    let win_end = win_start + window_str.len() as u64;
    if match_offset < win_start || match_offset.saturating_add(match_len as u64) > win_end {
        return Ok(String::new());
    }

    let win_start_usize = win_start as usize;
    let mut cursor =
        unicode_segmentation::GraphemeCursor::new(win_start_usize, file_len_usize, true);

    // 1. Prove whether `win_start` itself is an original-text grapheme boundary.
    let start_is_boundary = loop {
        match cursor.is_boundary(&window_str, win_start_usize) {
            Ok(b) => break b,
            Err(unicode_segmentation::GraphemeIncomplete::PreContext(n)) => {
                if !provide_bounded_precontext(file, &mut cursor, win_start, n)? {
                    return Ok(String::new());
                }
            }
            Err(_) => return Ok(String::new()),
        }
    };

    // 2. Collect every provably exact original-text grapheme boundary within `[win_start .. win_end]`.
    let mut exact_boundaries: Vec<usize> = Vec::new();
    if start_is_boundary {
        exact_boundaries.push(0);
    }
    loop {
        match cursor.next_boundary(&window_str, win_start_usize) {
            Ok(Some(abs_b)) => {
                let rel_b = abs_b - win_start_usize;
                if abs_b < win_end as usize || win_end == file_size {
                    exact_boundaries.push(rel_b);
                }
                if abs_b >= win_end as usize {
                    break;
                }
            }
            Ok(None) => break,
            Err(unicode_segmentation::GraphemeIncomplete::PreContext(n)) => {
                if !provide_bounded_precontext(file, &mut cursor, win_start, n)? {
                    return Ok(String::new());
                }
            }
            Err(unicode_segmentation::GraphemeIncomplete::NextChunk) => {
                // Reached clipped right edge inside a grapheme that may extend beyond `win_end`.
                break;
            }
            Err(_) => return Ok(String::new()),
        }
    }

    if exact_boundaries.len() < 2 {
        return Ok(String::new());
    }
    let graphemes: Vec<(usize, usize)> =
        exact_boundaries.windows(2).map(|w| (w[0], w[1])).collect();
    let rel_start = (match_offset - win_start) as usize;
    let rel_end = rel_start + match_len;
    Ok(select_grapheme_context(
        &window_str,
        &graphemes,
        rel_start,
        rel_end,
    ))
}

/// Select context from `window` using already-proven exact original-text grapheme spans `graphemes`.
fn select_grapheme_context(
    window: &str,
    graphemes: &[(usize, usize)],
    rel_start: usize,
    rel_end: usize,
) -> String {
    if graphemes.is_empty() {
        return String::new();
    }
    let safe_start_byte = graphemes[0].0;
    let safe_end_byte = graphemes[graphemes.len() - 1].1;
    let cover_left_clipped = rel_start < safe_start_byte;
    let cover_right_clipped = rel_end > safe_end_byte;

    // Find minimal exact-grapheme range intersecting `[rel_start .. rel_end)`.
    let mut lo = graphemes
        .iter()
        .position(|&(_, e)| e > rel_start)
        .unwrap_or(graphemes.len());
    let mut hi = graphemes
        .iter()
        .rposition(|&(s, _)| s < rel_end)
        .map_or(0, |i| i + 1);

    let fits_whole_cover = !cover_left_clipped
        && !cover_right_clipped
        && lo < hi
        && (graphemes[hi - 1].1 - graphemes[lo].0) <= MAX_CONTEXT_BYTES;
    if !fits_whole_cover {
        if lo >= hi {
            return String::new();
        }
        let Some(start) =
            (lo..hi).find(|&idx| (graphemes[idx].1 - graphemes[idx].0) <= MAX_CONTEXT_BYTES)
        else {
            return String::new();
        };
        let mut end = start + 1;
        while end < hi && (graphemes[end].1 - graphemes[start].0) <= MAX_CONTEXT_BYTES {
            end += 1;
        }
        return window[graphemes[start].0..graphemes[end - 1].1].to_owned();
    }

    // Expand symmetrically around the match within `graphemes` and `MAX_CONTEXT_BYTES`.
    loop {
        let mut grew = false;
        if lo > 0 {
            let cand_bytes = graphemes[hi - 1].1 - graphemes[lo - 1].0;
            if cand_bytes <= MAX_CONTEXT_BYTES {
                lo -= 1;
                grew = true;
            }
        }
        if hi < graphemes.len() {
            let cand_bytes = graphemes[hi].1 - graphemes[lo].0;
            if cand_bytes <= MAX_CONTEXT_BYTES {
                hi += 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }

    window[graphemes[lo].0..graphemes[hi - 1].1].to_owned()
}

#[cfg(test)]
fn clip_grapheme_context(
    window: &str,
    rel_start: usize,
    rel_end: usize,
    clipped_left: bool,
    clipped_right: bool,
) -> String {
    let graphemes: Vec<(usize, usize)> = window
        .grapheme_indices(true)
        .map(|(idx, g)| (idx, idx + g.len()))
        .collect();
    if graphemes.is_empty() {
        return String::new();
    }
    let safe_lo = usize::from(clipped_left);
    let safe_hi = graphemes.len().saturating_sub(usize::from(clipped_right));
    if safe_lo >= safe_hi {
        return String::new();
    }
    select_grapheme_context(window, &graphemes[safe_lo..safe_hi], rel_start, rel_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_utf8_handles_split_multibyte_and_nul() {
        let text = "abc中文🙂👍🏽end";
        let bytes = text.as_bytes();
        // Split at every single byte boundary!
        let mut v = StreamingUtf8::new();
        for b in bytes {
            v.push(std::slice::from_ref(b));
        }
        assert!(v.finish());

        // Split into 2-byte chunks.
        let mut v2 = StreamingUtf8::new();
        for chunk in bytes.chunks(2) {
            v2.push(chunk);
        }
        assert!(v2.finish());

        // Reject NUL.
        let mut v_nul = StreamingUtf8::new();
        v_nul.push(b"ok");
        v_nul.push(b"\x00");
        assert!(!v_nul.finish());

        // Reject truncated multi-byte scalar at EOF.
        let mut v_trunc = StreamingUtf8::new();
        v_trunc.push(&"中".as_bytes()[..2]);
        assert!(!v_trunc.finish());

        // Reject invalid continuation across chunk boundary.
        let mut v_bad = StreamingUtf8::new();
        v_bad.push(&[0xE4, 0xB8]);
        v_bad.push(&[0x20]);
        assert!(!v_bad.finish());
    }

    #[test]
    fn grapheme_context_never_splits_clusters_or_exceeds_256_bytes() {
        let prefix = "👍🏽".repeat(30); // 8 bytes each = 240 bytes
        let suffix = "👩‍💻".repeat(20);
        let full = format!("{prefix}NEEDLE{suffix}");
        let start = prefix.len();
        let end = start + "NEEDLE".len();
        let ctx = clip_grapheme_context(&full, start, end, true, true);
        assert!(ctx.len() <= MAX_CONTEXT_BYTES);
        assert!(ctx.contains("NEEDLE"));
        // Verify every grapheme in ctx is complete (no orphaned skin-tone modifier or ZWJ).
        for g in ctx.graphemes(true) {
            assert!(!g.starts_with('\u{1F3FD}'));
            assert!(!g.starts_with('\u{200D}'));
        }
    }

    #[test]
    fn grapheme_context_preserves_original_boundaries_for_oversized_cluster() {
        // 1. Single 257-byte grapheme (`a` + 128 combining acute accents); matching `a` must NOT return truncated "a".
        let huge_cluster = format!("a{}", "\u{0301}".repeat(128));
        assert_eq!(huge_cluster.len(), 257);
        assert_eq!(huge_cluster.graphemes(true).count(), 1);
        let ctx1 = clip_grapheme_context(&huge_cluster, 0, 1, false, false);
        assert_eq!(
            ctx1, "",
            "single grapheme exceeding budget must not be returned as a truncated fragment"
        );

        // 2. Oversized grapheme surrounded by normal ASCII: still never splits the oversized cluster.
        let wrapped = format!("X{huge_cluster}Y");
        let ctx2 = clip_grapheme_context(&wrapped, 1, 2, false, false);
        assert_eq!(ctx2, "");

        // 3. 256-byte match ending on base char `e` followed by combining acute accent `\u{0301}`:
        // original text has 255 `a` graphemes + 1 `e\u{0301}` grapheme (258 bytes total);
        // context must stop at the original grapheme boundary (255 `a`s), never splitting `e\u{0301}` into `e`.
        let combined = format!("{}e\u{0301}", "a".repeat(255));
        assert_eq!(combined.len(), 258);
        let ctx3 = clip_grapheme_context(&combined, 0, 256, false, false);
        assert_eq!(ctx3, "a".repeat(255));
        assert!(ctx3.len() <= MAX_CONTEXT_BYTES);

        // 4. File-backed extract_context on a 401-byte single grapheme that exceeds the read window.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("huge.txt");
        let huge_401 = format!("a{}", "\u{0301}".repeat(200));
        assert_eq!(huge_401.len(), 401);
        std::fs::write(&path, huge_401.as_bytes()).expect("write");
        let mut f = File::open(&path).expect("open");
        let ctx4 = extract_context(&mut f, huge_401.len() as u64, 0, 1)
            .ok()
            .expect("extract");
        assert_eq!(
            ctx4, "",
            "window-clipped oversized grapheme must not be returned as a truncated fragment"
        );
    }

    #[test]
    fn grapheme_context_preserves_original_boundaries_across_400_regional_indicators() {
        // 400 consecutive DISTINCT cycling Regional Indicator characters (U+1F1E6..=U+1F1FF,
        // 4 bytes each = 1600 bytes). Original text graphemes are 200 pairs at byte offsets
        // 0, 8, 16, ..., 1600. Match at byte offset 404 (len 4) is the second scalar of [400..408).
        let ri_run = |n: usize| -> String {
            (0..n)
                .map(|i| char::from_u32(0x1F1E6 + (i as u32 % 26)).expect("RI scalar"))
                .collect()
        };
        let text = ri_run(400);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ri400.txt");
        std::fs::write(&path, text.as_bytes()).expect("write");
        let mut f = File::open(&path).expect("open");
        let ctx = extract_context(&mut f, text.len() as u64, 404, 4)
            .ok()
            .expect("extract");
        assert!(ctx.len() <= MAX_CONTEXT_BYTES);
        assert!(
            !ctx.is_empty(),
            "400-RI sequence (1600 bytes) is within scan budget and must produce valid context"
        );
        // Every grapheme boundary in the full original text:
        let orig_boundaries: std::collections::BTreeSet<usize> = text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(text.len()))
            .collect();
        // Verify ctx aligns to an original-text slice covering [404..408) whose start and end
        // are both exact original-text grapheme boundaries!
        let aligned = orig_boundaries.iter().any(|&start| {
            start.checked_add(ctx.len()).is_some_and(|end| {
                end <= text.len()
                    && orig_boundaries.contains(&end)
                    && start <= 404
                    && end >= 408
                    && text[start..end] == ctx
            })
        });
        assert!(
            aligned,
            "M4T03S5-303: returned context ({} bytes) does not align to original-text grapheme boundaries covering [404..408)",
            ctx.len()
        );

        // Also test odd prefix before 400 RIs so boundaries are at 1, 9, 17, ..., 1601:
        let odd_text = format!("X{}", ri_run(400));
        let odd_path = dir.path().join("ri400_odd.txt");
        std::fs::write(&odd_path, odd_text.as_bytes()).expect("write");
        let mut f_odd = File::open(&odd_path).expect("open");
        let ctx_odd = extract_context(&mut f_odd, odd_text.len() as u64, 405, 4)
            .ok()
            .expect("extract");
        assert!(ctx_odd.len() <= MAX_CONTEXT_BYTES);
        assert!(!ctx_odd.is_empty());
        let odd_boundaries: std::collections::BTreeSet<usize> = odd_text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(odd_text.len()))
            .collect();
        let odd_aligned = odd_boundaries.iter().any(|&start| {
            start.checked_add(ctx_odd.len()).is_some_and(|end| {
                end <= odd_text.len()
                    && odd_boundaries.contains(&end)
                    && start <= 405
                    && end >= 409
                    && odd_text[start..end] == ctx_odd
            })
        });
        assert!(
            odd_aligned,
            "M4T03S5-303: odd-shifted RI context does not align to original-text grapheme boundaries"
        );

        // Adversarial >64 KiB uninterrupted RI run (20,000 RIs = 80,000 bytes): when boundary
        // parity cannot be proven within the bounded pre-context budget, return empty rather than
        // guessing and risking a split grapheme.
        let huge_ri = ri_run(20_000);
        let huge_path = dir.path().join("ri20000.txt");
        std::fs::write(&huge_path, huge_ri.as_bytes()).expect("write");
        let mut f_huge = File::open(&huge_path).expect("open");
        let ctx_huge = extract_context(&mut f_huge, huge_ri.len() as u64, 70_004, 4)
            .ok()
            .expect("extract");
        assert_eq!(
            ctx_huge, "",
            "unprovable RI parity beyond pre-context budget must conservatively return empty context"
        );
    }
}

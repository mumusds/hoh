//! Bounded streaming literal UTF-8 search (`GET /v1/artifacts/{artifact_id}/search`, OpenAPI `searchArtifact`, CR-028 §2/D7).
//!
//! Shares only the route table in `http.rs` with sibling slice 4 (`GET /v1/artifacts/{artifact_id}`).

use super::http::{Shared, read, store_error};
use super::query::{invalid_query, parse_raw_query};
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use hoh_core::persistence::{ArtifactRecord, Cursor, query_digest};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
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
}

impl SearchValidationCache {
    pub(super) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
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
    let params = match parse_raw_query(raw.as_deref()) {
        Ok(p) => p,
        Err(param) => return invalid_query(true, param, "malformed or duplicate query parameter"),
    };
    for key in params.keys() {
        if !matches!(key.as_str(), "query" | "limit" | "cursor") {
            return invalid_query(true, "query", format!("unknown query parameter `{key}`"));
        }
    }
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

    if record.tombstoned {
        return artifact_error(
            StatusCode::NOT_FOUND,
            "ARTIFACT_NOT_FOUND",
            format!("artifact {artifact_id} has been collected"),
            false,
            json!({"artifact_id": artifact_id, "reason": "collected"}),
        );
    }

    let shared_clone = shared.clone();
    let art_id_for_err = artifact_id.clone();
    let result = super::begun::spawn_blocking(move || {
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
        Ok(Err(SearchError::InvalidQuery { param, message })) => {
            invalid_query(true, param, message)
        }
        Ok(Err(SearchError::NotFound { reason, message })) => artifact_error(
            StatusCode::NOT_FOUND,
            "ARTIFACT_NOT_FOUND",
            message,
            false,
            json!({"artifact_id": art_id_for_err, "reason": reason}),
        ),
        Ok(Err(SearchError::InvalidArtifact { reason, message })) => artifact_error(
            StatusCode::CONFLICT,
            "ARTIFACT_INVALID",
            message,
            false,
            json!({"artifact_id": art_id_for_err, "reason": reason}),
        ),
        Ok(Err(SearchError::NotText)) => artifact_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "ARTIFACT_NOT_TEXT",
            format!("artifact {art_id_for_err} is not valid UTF-8 text"),
            false,
            json!({"artifact_id": art_id_for_err, "reason": "not_text"}),
        ),
        Ok(Err(SearchError::Unreadable {
            reason,
            retryable,
            message,
        })) => artifact_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ARTIFACT_UNREADABLE",
            message,
            retryable,
            json!({"artifact_id": art_id_for_err, "reason": reason}),
        ),
        Err(join_err) => artifact_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ARTIFACT_UNREADABLE",
            format!("artifact search task aborted: {join_err}"),
            true,
            json!({"artifact_id": art_id_for_err, "reason": "io"}),
        ),
    }
}

fn resolve_artifact_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(root.join(p))
}

fn map_open_err(err: std::io::Error) -> SearchError {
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
    let Some(full_path) = resolve_artifact_path(&shared.root, &record.path) else {
        return Err(SearchError::NotFound {
            reason: "missing_file",
            message: "artifact path is invalid".to_owned(),
        });
    };

    // Refuse symlinks that escape the project root.
    if let Ok(smeta) = std::fs::symlink_metadata(&full_path)
        && smeta.file_type().is_symlink()
    {
        let root_canon = std::fs::canonicalize(&shared.root).map_err(map_open_err)?;
        let target_canon = std::fs::canonicalize(&full_path).map_err(map_open_err)?;
        if !target_canon.starts_with(&root_canon) {
            return Err(SearchError::NotFound {
                reason: "missing_file",
                message: "artifact symlink escapes project root".to_owned(),
            });
        }
    }

    let mut file = File::open(&full_path).map_err(map_open_err)?;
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

/// Extract valid UTF-8 context around `[match_offset .. match_offset + match_len)`,
/// clipped at Unicode grapheme boundaries and at most 256 encoded bytes.
fn extract_context(
    file: &mut File,
    file_size: u64,
    match_offset: u64,
    match_len: usize,
) -> Result<String, SearchError> {
    let raw_start = match_offset.saturating_sub(CONTEXT_READ_PAD);
    let raw_end = match_offset
        .saturating_add(match_len as u64)
        .saturating_add(CONTEXT_READ_PAD)
        .min(file_size);
    let to_read = (raw_end - raw_start) as usize;
    let mut raw = vec![0u8; to_read];
    file.seek(SeekFrom::Start(raw_start))
        .map_err(map_open_err)?;
    file.read_exact(&mut raw).map_err(map_open_err)?;

    // Advance past any leading UTF-8 continuation bytes (at most 3).
    let mut lead = 0usize;
    while lead < raw.len() && (raw[lead] & 0xC0) == 0x80 {
        lead += 1;
    }
    let mut tail = raw.len();
    let window_str = loop {
        match std::str::from_utf8(&raw[lead..tail]) {
            Ok(s) => break s,
            Err(e) => {
                if e.error_len().is_none() {
                    tail = lead + e.valid_up_to();
                } else {
                    return Err(SearchError::NotText);
                }
            }
        }
    };

    let rel_start = (match_offset - raw_start) as usize - lead;
    let rel_end = rel_start + match_len;
    Ok(clip_grapheme_context(
        window_str,
        rel_start,
        rel_end,
        raw_start + (lead as u64) > 0,
        raw_start + (tail as u64) < file_size,
    ))
}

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

    // Never return a potentially split edge grapheme when the read window was truncated.
    let safe_lo = usize::from(clipped_left);
    let safe_hi = graphemes.len().saturating_sub(usize::from(clipped_right));
    if safe_lo >= safe_hi {
        return String::new();
    }

    // Find minimal original-text grapheme range covering [rel_start .. rel_end).
    let mut lo = graphemes
        .iter()
        .rposition(|&(s, _)| s <= rel_start)
        .unwrap_or(0);
    let mut hi = graphemes
        .iter()
        .position(|&(_, e)| e >= rel_end)
        .map_or(graphemes.len(), |i| i + 1);

    // If the covering grapheme cluster(s) exceed 256 bytes or touch a clipped edge cluster,
    // keep only complete original-text graphemes within [safe_lo .. safe_hi) that fit the budget;
    // never re-segment the match slice or return a truncated fragment of an oversized grapheme.
    let fits_whole_cover = lo >= safe_lo
        && hi <= safe_hi
        && lo < hi
        && (graphemes[hi - 1].1 - graphemes[lo].0) <= MAX_CONTEXT_BYTES;
    if !fits_whole_cover {
        let clamped_lo = lo.max(safe_lo);
        let clamped_hi = hi.min(safe_hi);
        if clamped_lo >= clamped_hi {
            return String::new();
        }
        let Some(start) = (clamped_lo..clamped_hi)
            .find(|&idx| (graphemes[idx].1 - graphemes[idx].0) <= MAX_CONTEXT_BYTES)
        else {
            return String::new();
        };
        let mut end = start + 1;
        while end < clamped_hi
            && (graphemes[end].1 - graphemes[start].0) <= MAX_CONTEXT_BYTES
        {
            end += 1;
        }
        return window[graphemes[start].0..graphemes[end - 1].1].to_owned();
    }

    // Expand symmetrically around the match within [safe_lo .. safe_hi) and MAX_CONTEXT_BYTES.
    loop {
        let mut grew = false;
        if lo > safe_lo {
            let cand_bytes = graphemes[hi - 1].1 - graphemes[lo - 1].0;
            if cand_bytes <= MAX_CONTEXT_BYTES {
                lo -= 1;
                grew = true;
            }
        }
        if hi < safe_hi {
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
}

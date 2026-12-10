//! Client of the artifact Range and search routes (REQ-012, AC-012-02, CR-028 §2).
//!
//! Requests are the operations in `contracts/openapi.json`: `getArtifact`
//! (`GET /v1/artifacts/{artifact_id}`, one byte `Range`) and `searchArtifact`
//! (`GET /v1/artifacts/{artifact_id}/search`). Nothing here calls a host-crate function.
//!
//! A public body above 16 KiB is several segments of at most 1 MiB. [`ArtifactPageReader`]
//! fetches each segment with its own Range GET and checks that segment's ETag and
//! Content-Range. Range GET does not return 422; a binary segment is refused from its
//! registered classification. 422 `ARTIFACT_NOT_TEXT` is only the search route.
//! [`binary_download_view`] is what a terminal may show for a binary object: metadata and a
//! download action, never the object's bytes.

// Host registration inside the tests uses `debug_register_artifacts`, which exists only with debug
// assertions. Those tests are `cfg(debug_assertions)` in the module; the module itself stays
// `cfg(test)` so release clippy still type-checks the rest (static.sh builds `--all-targets --release`).
#[cfg(test)]
mod tests;

use crate::block_cache::{PageReader, PageRequest, ReaderError, ReaderErrorKind, RequestId};
use crate::client::{HostInfo, exchange};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;

/// One sealed segment of a public block body (`public_segments`: `first_offset` into the body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodySegment {
    pub artifact_id: String,
    pub sha256: String,
    /// Byte offset of this segment in the public body.
    pub first_offset: u64,
    pub len: u64,
    /// Registered text classification. `false` means binary: the reader returns
    /// [`ReaderErrorKind::NotText`] and does not hand the bytes to the caller.
    pub text: bool,
}

/// Why an artifact Range or search call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactFailure {
    pub status: Option<u16>,
    pub code: String,
    pub reason: Option<String>,
    pub kind: ReaderErrorKind,
    pub detail: String,
}

impl std::fmt::Display for ArtifactFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{:?} {}", self.kind, self.code)
        } else {
            f.write_str(&self.detail)
        }
    }
}

impl std::error::Error for ArtifactFailure {}

impl ArtifactFailure {
    pub(crate) fn new(kind: ReaderErrorKind, detail: impl Into<String>) -> Self {
        Self {
            status: None,
            code: String::new(),
            reason: None,
            kind,
            detail: detail.into(),
        }
    }

    pub(crate) fn reader(&self) -> ReaderError {
        ReaderError {
            kind: self.kind,
            detail: self.detail.clone(),
        }
    }
}

/// One literal match from `ArtifactSearchPage` (OpenAPI `ArtifactSearchMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactMatch {
    pub byte_offset: u64,
    pub length: u64,
    pub context: String,
}

/// One search page: matches in increasing `byte_offset`, and the cursor of the next page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactSearchPage {
    pub items: Vec<ArtifactMatch>,
    pub next_cursor: Option<String>,
}

/// What a terminal shows for a binary object: identity and a download action, no body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryDownload {
    pub artifact_id: String,
    pub sha256: String,
    pub bytes: u64,
    /// Registered media type (`mime` on the artifact row).
    pub media_type: String,
}

/// ASCII metadata and the download action. Control bytes in the fields are dropped, so a body
/// marker cannot reach the terminal through this view.
///
/// The only C0 byte this string contains is LF (0x0A), one after each field. It does not emit
/// CR, ESC, BEL, NUL, DEL or C1.
pub fn binary_download_view(meta: &BinaryDownload) -> String {
    format!(
        "artifact {}\nsha256 {}\nbytes {}\nmedia {}\naction download\n",
        ascii_visible(&meta.artifact_id),
        ascii_visible(&meta.sha256),
        meta.bytes,
        ascii_visible(&meta.media_type)
    )
}

fn ascii_visible(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Kind of an I/O failure on the artifact connection, before any documented HTTP status.
pub(crate) fn io_failure_kind(err: &std::io::Error) -> ReaderErrorKind {
    match err.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => ReaderErrorKind::Timeout,
        ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::ConnectionRefused
        | ErrorKind::BrokenPipe
        | ErrorKind::UnexpectedEof
        | ErrorKind::NotConnected
        | ErrorKind::NotFound => ReaderErrorKind::Transport,
        _ => match err.raw_os_error() {
            Some(104 | 111 | 103 | 32 | 107 | 2) => ReaderErrorKind::Transport,
            Some(110) => ReaderErrorKind::Timeout,
            _ => ReaderErrorKind::UnexpectedResponse,
        },
    }
}

pub(crate) fn fail_io(err: std::io::Error) -> ArtifactFailure {
    // Not sent: the connection is stale after a 403 (M4-T05 S5a-2, lead ruling Q2). The connection's state, never a
    // permission of this object.
    if crate::connection::is_stale(&err) {
        return ArtifactFailure {
            status: None,
            code: "AUTH_STALE".to_owned(),
            reason: None,
            kind: ReaderErrorKind::Forbidden,
            detail: "AUTH_STALE the connection is stale after a 403; reconnect from the palette"
                .to_owned(),
        };
    }
    let kind = io_failure_kind(&err);
    ArtifactFailure::new(kind, err.to_string())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn error_code_and_reason(body: &[u8]) -> (String, Option<String>) {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return (String::new(), None);
    };
    let code = value
        .get("code")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_default();
    let reason = value
        .get("details")
        .and_then(|d| d.get("reason"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            value
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned);
    (code, reason)
}

pub(crate) fn failure_status(status: u16, body: &[u8], search: bool) -> ArtifactFailure {
    let (code, reason) = error_code_and_reason(body);
    let kind = match (status, code.as_str(), search) {
        (403, _, _) => ReaderErrorKind::Forbidden,
        (404, _, _) => ReaderErrorKind::NotFound,
        (409, _, _) => ReaderErrorKind::Invalid,
        (416, _, _) => ReaderErrorKind::RangeInvalid,
        (422, "ARTIFACT_NOT_TEXT", true) => ReaderErrorKind::NotText,
        (503, "DB_BUSY", _) => ReaderErrorKind::DbBusy,
        (503, "DB_FULL", _) => ReaderErrorKind::DbFull,
        (503, "ARTIFACT_UNREADABLE", _) => ReaderErrorKind::Unreadable,
        _ => ReaderErrorKind::UnexpectedResponse,
    };
    let mut detail = format!("HTTP {status}");
    if !code.is_empty() {
        detail.push(' ');
        detail.push_str(&code);
    }
    if let Some(ref reason) = reason {
        detail.push_str(" (");
        detail.push_str(reason);
        detail.push(')');
    }
    ArtifactFailure {
        status: Some(status),
        code,
        reason,
        kind,
        detail,
    }
}

fn etag_matches(etag: &str, sha256: &str) -> bool {
    let trimmed = etag.trim();
    let bare = trimmed.strip_prefix("W/").unwrap_or(trimmed).trim();
    let quoted = bare
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(bare);
    quoted == sha256
}

fn content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, size) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, size.parse().ok()?))
}

/// `GET /v1/artifacts/{artifact_id}` with one `Range: bytes=start-end` (end inclusive).
///
/// A 206 is returned only when Content-Range is that range, its inclusive end is before
/// the header's total length, and ETag is `expected_sha256`.
/// This route has no 422; a 422 here is [`ReaderErrorKind::UnexpectedResponse`].
pub fn get_range(
    host: &HostInfo,
    artifact_id: &str,
    expected_sha256: &str,
    start: u64,
    end_inclusive: u64,
) -> Result<Vec<u8>, ArtifactFailure> {
    if end_inclusive < start {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::RangeInvalid,
            "range end is before start",
        ));
    }
    let path = format!("/v1/artifacts/{}", crate::client::encode(artifact_id));
    let range = format!("bytes={start}-{end_inclusive}");
    let exchange = exchange(host, "GET", &path, &[("Range", range.as_str())]).map_err(fail_io)?;
    if exchange.status != 206 {
        return Err(failure_status(exchange.status, &exchange.body, false));
    }
    let etag = header(&exchange.headers, "etag").ok_or_else(|| {
        ArtifactFailure::new(ReaderErrorKind::UnexpectedResponse, "206 without ETag")
    })?;
    if !etag_matches(etag, expected_sha256) {
        return Err(ArtifactFailure {
            status: Some(206),
            code: String::new(),
            reason: None,
            kind: ReaderErrorKind::BindingMismatch,
            detail: format!("ETag {etag} is not the bound sha256"),
        });
    }
    let cr = header(&exchange.headers, "content-range").ok_or_else(|| {
        ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            "206 without Content-Range",
        )
    })?;
    let Some((got_start, got_end, size)) = content_range(cr) else {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!("Content-Range {cr} is not a single byte range"),
        ));
    };
    if got_start != start || got_end != end_inclusive {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!("Content-Range {cr} is not bytes {start}-{end_inclusive}"),
        ));
    }
    // `bytes start-end/size` is inclusive, so the last byte index is size-1.
    if got_end >= size {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!(
                "Content-Range {cr} ends at {got_end}, which is not before total length {size}"
            ),
        ));
    }
    let expect = (end_inclusive - start + 1) as usize;
    if exchange.body.len() != expect {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!(
                "206 body is {} bytes, range asked for {expect}",
                exchange.body.len()
            ),
        ));
    }
    Ok(exchange.body)
}

/// The length of `artifact_id`, whose ref names no length (a Focus block's timeline ref, lead ruling Q3 of M4-T05 S5a):
/// one `Range: bytes=0-0` probe, the total from its Content-Range.
pub fn probe_length(
    host: &HostInfo,
    artifact_id: &str,
    expected_sha256: &str,
) -> Result<u64, ArtifactFailure> {
    let path = format!("/v1/artifacts/{}", crate::client::encode(artifact_id));
    let exchange = exchange(host, "GET", &path, &[("Range", "bytes=0-0")]).map_err(fail_io)?;
    let cr = header(&exchange.headers, "content-range");
    // An empty object has no byte 0: the host answers 416 with `bytes */0` (RFC 9110 §14.4).
    if exchange.status == 416 && cr.map(str::trim) == Some("bytes */0") {
        return Ok(0);
    }
    if exchange.status != 206 {
        return Err(failure_status(exchange.status, &exchange.body, false));
    }
    let etag = header(&exchange.headers, "etag").ok_or_else(|| {
        ArtifactFailure::new(ReaderErrorKind::UnexpectedResponse, "206 without ETag")
    })?;
    if !etag_matches(etag, expected_sha256) {
        return Err(ArtifactFailure {
            status: Some(206),
            code: String::new(),
            reason: None,
            kind: ReaderErrorKind::BindingMismatch,
            detail: format!("ETag {etag} is not the bound sha256"),
        });
    }
    let cr = cr.ok_or_else(|| {
        ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            "206 without Content-Range",
        )
    })?;
    match content_range(cr) {
        Some((0, 0, total)) if total > 0 => Ok(total),
        _ => Err(ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!("Content-Range {cr} is not bytes 0-0 of a length"),
        )),
    }
}

/// Concatenate Range pages of `page_len` bytes covering `[0, total_len)` and check the sha256.
pub fn assemble_ranges(
    host: &HostInfo,
    artifact_id: &str,
    expected_sha256: &str,
    total_len: u64,
    page_len: usize,
) -> Result<Vec<u8>, ArtifactFailure> {
    if page_len == 0 {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::RangeInvalid,
            "page length is 0",
        ));
    }
    let mut out = Vec::new();
    let mut offset = 0u64;
    while offset < total_len {
        let len = page_len.min((total_len - offset) as usize);
        let end = offset + len as u64 - 1;
        let page = get_range(host, artifact_id, expected_sha256, offset, end)?;
        out.extend_from_slice(&page);
        offset += len as u64;
    }
    let got = sha256_hex(&out);
    if got != expected_sha256 {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::BindingMismatch,
            format!("assembled sha256 {got} is not the bound {expected_sha256}"),
        ));
    }
    Ok(out)
}

fn search_path(artifact_id: &str, query: &str, limit: u32, cursor: Option<&str>) -> String {
    let mut path = format!(
        "/v1/artifacts/{}/search?query={}&limit={limit}",
        crate::client::encode(artifact_id),
        crate::client::encode(query)
    );
    if let Some(cursor) = cursor {
        path.push_str("&cursor=");
        path.push_str(&crate::client::encode(cursor));
    }
    path
}

fn parse_search_page(body: &[u8]) -> Result<ArtifactSearchPage, ArtifactFailure> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|e| {
        ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!("search page is not JSON: {e}"),
        )
    })?;
    let items = value
        .get("items")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "search page has no items array",
            )
        })?;
    if items.len() > 100 {
        return Err(ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!(
                "search page has {} items, OpenAPI allows at most 100",
                items.len()
            ),
        ));
    }
    let mut matches = Vec::with_capacity(items.len());
    let mut previous: Option<u64> = None;
    for item in items {
        let byte_offset = item.get("byte_offset").and_then(|v| v.as_u64());
        let length = item.get("length").and_then(|v| v.as_u64());
        let context = item.get("context").and_then(|v| v.as_str());
        let (Some(byte_offset), Some(length), Some(context)) = (byte_offset, length, context)
        else {
            return Err(ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "search match is missing byte_offset, length or context",
            ));
        };
        if !(1..=256).contains(&length) || context.len() > 256 {
            return Err(ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                format!("search match at {byte_offset} is outside the OpenAPI bounds"),
            ));
        }
        if previous.is_some_and(|prev| byte_offset <= prev) {
            return Err(ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                format!("search offsets do not increase at {byte_offset}"),
            ));
        }
        previous = Some(byte_offset);
        matches.push(ArtifactMatch {
            byte_offset,
            length,
            context: context.to_owned(),
        });
    }
    let next_cursor = match value.get("next_cursor") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        _ => {
            return Err(ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "search page has no next_cursor",
            ));
        }
    };
    Ok(ArtifactSearchPage {
        items: matches,
        next_cursor,
    })
}

/// One `searchArtifact` page. `limit` is the caller's (1–100 on the route).
pub fn search_page(
    host: &HostInfo,
    artifact_id: &str,
    query: &str,
    limit: u32,
    cursor: Option<&str>,
) -> Result<ArtifactSearchPage, ArtifactFailure> {
    let path = search_path(artifact_id, query, limit, cursor);
    let exchange = exchange(host, "GET", &path, &[]).map_err(fail_io)?;
    if exchange.status != 200 {
        return Err(failure_status(exchange.status, &exchange.body, true));
    }
    parse_search_page(&exchange.body)
}

/// Follow `next_cursor` until it is null, including empty pages that still have a cursor.
///
/// A cursor that repeats the page just fetched, or any cursor already returned, is refused.
/// Match offsets must strictly increase across pages as well as inside one page.
pub fn search_all(
    host: &HostInfo,
    artifact_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<ArtifactMatch>, ArtifactFailure> {
    let mut cursor = None;
    let mut seen_cursors = BTreeSet::new();
    let mut last_offset: Option<u64> = None;
    let mut all = Vec::new();
    for _ in 0..10_000 {
        let page = search_page(host, artifact_id, query, limit, cursor.as_deref())?;
        if let Some(ref next) = page.next_cursor
            && (cursor.as_ref() == Some(next) || seen_cursors.contains(next))
        {
            return Err(ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "search cursor did not advance",
            ));
        }
        for item in &page.items {
            let byte_offset = item.byte_offset;
            if last_offset.is_some_and(|prev| byte_offset <= prev) {
                return Err(ArtifactFailure::new(
                    ReaderErrorKind::UnexpectedResponse,
                    format!("search offsets do not increase at {byte_offset}"),
                ));
            }
            last_offset = Some(byte_offset);
        }
        all.extend(page.items);
        match page.next_cursor {
            Some(next) => {
                if let Some(current) = cursor.clone() {
                    seen_cursors.insert(current);
                }
                seen_cursors.insert(next.clone());
                cursor = Some(next);
            }
            None => return Ok(all),
        }
    }
    Err(ArtifactFailure::new(
        ReaderErrorKind::UnexpectedResponse,
        "search cursor did not end",
    ))
}

/// Range reader over the real artifact route. `start` does not block; `poll` does not block.
///
/// Each page runs on its own thread that exits when the response is sent. Nothing is cancelled
/// or killed: the thread finishes that one request.
pub struct ArtifactPageReader {
    host: HostInfo,
    bodies: BTreeMap<(String, u64), Vec<BodySegment>>,
    pending: BTreeMap<RequestId, Receiver<Result<Vec<u8>, ReaderError>>>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for ArtifactPageReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtifactPageReader")
            .field("host", &self.host)
            .field("bodies", &self.bodies)
            .field("pending", &self.pending.len())
            .field("threads", &self.threads.len())
            .finish()
    }
}

impl ArtifactPageReader {
    pub fn new(host: HostInfo) -> Self {
        Self {
            host,
            bodies: BTreeMap::new(),
            pending: BTreeMap::new(),
            threads: Vec::new(),
        }
    }

    /// Register the segments of `(block_id, seq)`, stored by increasing `first_offset`.
    /// Later calls replace that body.
    pub fn bind(&mut self, block_id: impl Into<String>, seq: u64, mut segments: Vec<BodySegment>) {
        segments.sort_by_key(|segment| segment.first_offset);
        self.bodies.insert((block_id.into(), seq), segments);
    }
}

fn fetch_page(
    host: &HostInfo,
    segments: Option<&[BodySegment]>,
    request: &PageRequest,
) -> Result<Vec<u8>, ReaderError> {
    let Some(segments) = segments else {
        return Err(ReaderError {
            kind: ReaderErrorKind::NotFound,
            detail: format!(
                "no segments registered for {} at seq {}",
                request.block_id, request.seq
            ),
        });
    };
    let start = request.offset as u64;
    let end = start + request.len as u64;
    if segments
        .iter()
        .any(|segment| !segment.text && overlaps(segment, start, end))
    {
        return Err(ReaderError {
            kind: ReaderErrorKind::NotText,
            detail: format!(
                "registered classification of {} at seq {} is not text; Range GET has no 422",
                request.block_id, request.seq
            ),
        });
    }
    let plan = coverage_plan(segments, start, end)?;
    let mut out = Vec::with_capacity(request.len);
    for (index, local_start, local_end) in plan {
        let segment = &segments[index];
        let page = get_range(
            host,
            &segment.artifact_id,
            &segment.sha256,
            local_start,
            local_end,
        )
        .map_err(|failure| failure.reader())?;
        out.extend(page);
    }
    if out.len() != request.len {
        return Err(ReaderError {
            kind: ReaderErrorKind::UnexpectedResponse,
            detail: format!(
                "segments cover {} of the {} bytes requested at offset {}",
                out.len(),
                request.len,
                request.offset
            ),
        });
    }
    Ok(out)
}

/// Slices that abut from `start` to `end` with no gap and no overlap. `segments` are in
/// `first_offset` order (`bind` sorts them). Each item is `(index, local_start, local_end)`
/// with `local_end` inclusive.
fn coverage_plan(
    segments: &[BodySegment],
    start: u64,
    end: u64,
) -> Result<Vec<(usize, u64, u64)>, ReaderError> {
    let mut covered = start;
    let mut plan = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        let seg_end = segment.first_offset.saturating_add(segment.len);
        let lo = start.max(segment.first_offset);
        let hi = end.min(seg_end);
        if lo >= hi {
            continue;
        }
        if lo < covered {
            return Err(ReaderError {
                kind: ReaderErrorKind::UnexpectedResponse,
                detail: format!(
                    "segments overlap at offset {lo} and do not continue the requested range"
                ),
            });
        }
        if lo > covered {
            return Err(ReaderError {
                kind: ReaderErrorKind::UnexpectedResponse,
                detail: format!(
                    "segments have a gap at offset {covered} and do not continue the requested range"
                ),
            });
        }
        let local_start = lo - segment.first_offset;
        let local_end = hi - segment.first_offset - 1;
        plan.push((index, local_start, local_end));
        covered = hi;
    }
    if covered != end {
        return Err(ReaderError {
            kind: ReaderErrorKind::UnexpectedResponse,
            detail: format!(
                "segments have a gap at offset {covered} and do not continue the requested range"
            ),
        });
    }
    Ok(plan)
}

fn overlaps(segment: &BodySegment, start: u64, end: u64) -> bool {
    let seg_end = segment.first_offset.saturating_add(segment.len);
    start < seg_end && segment.first_offset < end
}

impl PageReader for ArtifactPageReader {
    fn start(&mut self, request: &PageRequest) {
        if self.pending.contains_key(&request.id) {
            return;
        }
        let host = self.host.clone();
        let id = request.id;
        let segments = self
            .bodies
            .get(&(request.block_id.clone(), request.seq))
            .cloned();
        let request = request.clone();
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name(format!("artifact-page-{id}"))
            .spawn(move || {
                let answer = fetch_page(&host, segments.as_deref(), &request);
                let _ = tx.send(answer);
            }) {
            Ok(handle) => {
                self.threads.push(handle);
                self.pending.insert(id, rx);
            }
            Err(err) => {
                // The contract is one answer per start. A failed spawn is that answer, ready now.
                let (tx, rx) = mpsc::channel();
                let _ = tx.send(Err(ReaderError {
                    kind: ReaderErrorKind::Transport,
                    detail: format!("the page thread did not start: {err}"),
                }));
                self.pending.insert(id, rx);
            }
        }
    }

    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>> {
        self.reap();
        let rx = self.pending.get(&id)?;
        match rx.try_recv() {
            Ok(answer) => {
                self.pending.remove(&id);
                Some(answer)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending.remove(&id);
                Some(Err(ReaderError {
                    kind: ReaderErrorKind::Transport,
                    detail: format!("page {id} ended without an answer"),
                }))
            }
        }
    }
}

impl ArtifactPageReader {
    fn reap(&mut self) {
        let mut live = Vec::new();
        for handle in self.threads.drain(..) {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                live.push(handle);
            }
        }
        self.threads = live;
    }
}

impl Drop for ArtifactPageReader {
    fn drop(&mut self) {
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

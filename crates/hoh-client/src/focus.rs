//! Focus query, fold, Attempt-boundary grouping and segment resolution (REQ-011, AC-011-02/03).
//!
//! Speaks only read-only HTTP (`GET /v1/runs/{run_id}/timeline`, `GET /v1/artifacts/{artifact_id}`)
//! through [`crate::client::HostInfo`]. Never POSTs, spawns, or writes tasks/attempts.

use crate::artifact::failure_status;
use crate::client::{HostInfo, call, encode, exchange};
use crate::timeline::TimelineFold;
use hoh_core::persistence::{BlockDescriptor, BlockRef, TimelinePage};
use sha2::{Digest, Sha256};

/// Failure of a read-only Focus query or fold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusError {
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
    pub snapshot_watermark: Option<i64>,
}

impl std::fmt::Display for FocusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(status) => write!(f, "HTTP {status} {}: {}", self.code, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

impl std::error::Error for FocusError {}

/// Read-only Focus query over `GET /v1/runs/{run_id}/timeline` (`level=agent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusQuery {
    pub run_id: String,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub attempt_id: Option<String>,
    pub session_id: Option<String>,
    pub watermark: Option<i64>,
    pub limit: usize,
}

impl FocusQuery {
    /// Attempt-scoped Focus (`role`, `role_epoch`, `attempt_id`, optional `session_id`).
    pub fn for_attempt(
        run_id: impl Into<String>,
        role: impl Into<String>,
        role_epoch: i64,
        attempt_id: impl Into<String>,
        session_id: Option<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            role: Some(role.into()),
            role_epoch: Some(role_epoch),
            attempt_id: Some(attempt_id.into()),
            session_id,
            watermark: None,
            limit: 100,
        }
    }

    /// Role/epoch Focus without an Attempt filter (shows H13 handoffs matching that role/epoch).
    pub fn for_role_epoch(
        run_id: impl Into<String>,
        role: impl Into<String>,
        role_epoch: i64,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            role: Some(role.into()),
            role_epoch: Some(role_epoch),
            attempt_id: None,
            session_id: None,
            watermark: None,
            limit: 100,
        }
    }

    /// Session-filtered Focus across Attempts (no `attempt_id`, keeps `attempt_id` on every block).
    pub fn for_session(run_id: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self {
            run_id: run_id.into(),
            role: None,
            role_epoch: None,
            attempt_id: None,
            session_id: Some(session_id.into()),
            watermark: None,
            limit: 100,
        }
    }

    /// Combined `(role, role_epoch, session_id)` tuple query (e.g. H13 cross-tuple negative check).
    pub fn for_role_epoch_session(
        run_id: impl Into<String>,
        role: impl Into<String>,
        role_epoch: i64,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            role: Some(role.into()),
            role_epoch: Some(role_epoch),
            attempt_id: None,
            session_id: Some(session_id.into()),
            watermark: None,
            limit: 100,
        }
    }

    pub fn with_attempt(mut self, attempt_id: impl Into<String>) -> Self {
        self.attempt_id = Some(attempt_id.into());
        self
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub fn with_watermark(mut self, watermark: i64) -> Self {
        self.watermark = Some(watermark);
        self
    }

    /// Build the read-only `GET /v1/runs/{run_id}/timeline` path for this query and optional cursor.
    pub fn path(&self, watermark: Option<i64>, cursor: Option<&str>) -> String {
        let limit = self.limit.clamp(1, 500);
        let mut path = format!(
            "/v1/runs/{}/timeline?level=agent&limit={limit}",
            encode(&self.run_id)
        );
        if let Some(role) = &self.role {
            path.push_str("&role=");
            path.push_str(&encode(role));
        }
        if let Some(epoch) = self.role_epoch {
            path.push_str(&format!("&role_epoch={epoch}"));
        }
        if let Some(attempt_id) = &self.attempt_id {
            path.push_str("&attempt_id=");
            path.push_str(&encode(attempt_id));
        }
        if let Some(session_id) = &self.session_id {
            path.push_str("&session_id=");
            path.push_str(&encode(session_id));
        }
        if let Some(h) = watermark.or(self.watermark) {
            path.push_str(&format!("&watermark={h}"));
        }
        if let Some(cursor) = cursor {
            path.push_str("&cursor=");
            path.push_str(&encode(cursor));
        }
        path
    }
}

/// Contiguous blocks sharing one `attempt_id` boundary in `seq` order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptGroup {
    pub attempt_id: Option<String>,
    pub blocks: Vec<BlockDescriptor>,
}

/// Folded Focus view at one committed watermark `H`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusView {
    pub(crate) edges: Edges,
    pub watermark: i64,
    pub pages_fetched: usize,
    pub blocks: Vec<BlockDescriptor>,
    pub groups: Vec<AttemptGroup>,
    pub handoffs: Vec<BlockDescriptor>,
}

/// Result of reading one referenced artifact segment of a Focus block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentBody {
    Loaded(Vec<u8>),
    Missing {
        status: u16,
        code: String,
        reason: Option<String>,
        note: String,
    },
    Error {
        status: Option<u16>,
        code: String,
        detail: String,
    },
}

/// A Focus block descriptor paired with its resolved artifact segments.
/// The descriptor always keeps its full identity even when a segment is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBlock {
    pub descriptor: BlockDescriptor,
    pub segments: Vec<(String, SegmentBody)>,
}

/// Whether `kind` is one of the H13 handoff event kinds.
pub fn is_handoff_kind(kind: &str) -> bool {
    matches!(
        kind,
        "handoff.prepared"
            | "handoff.delivered"
            | "handoff.undelivered"
            | "handoff.superseded"
            | "session.start"
    )
}

/// Group blocks in `seq` order into contiguous [`AttemptGroup`] slices by `attempt_id`.
/// Each block keeps its own `attempt_id` unchanged (never inferred from `session_id`).
pub fn group_by_attempt(blocks: &[BlockDescriptor]) -> Vec<AttemptGroup> {
    let mut groups: Vec<AttemptGroup> = Vec::new();
    for block in blocks {
        match groups.last_mut() {
            Some(last) if last.attempt_id == block.attempt_id => {
                last.blocks.push(block.clone());
            }
            _ => {
                groups.push(AttemptGroup {
                    attempt_id: block.attempt_id.clone(),
                    blocks: vec![block.clone()],
                });
            }
        }
    }
    groups
}

/// Fold one snapshot of Focus [`TimelinePage`]s through [`TimelineFold::from_snapshot`].
/// When `attempt_filter` is set, only blocks carrying that exact `attempt_id` are kept and
/// handoffs without an `attempt_id` are never inferred from `session_id`.
pub fn fold_focus_pages(
    pages: &[TimelinePage],
    attempt_filter: Option<&str>,
) -> Result<FocusView, FocusError> {
    let fold = TimelineFold::from_snapshot(pages).map_err(|e| FocusError {
        status: None,
        code: "FOLD_CONFLICT".to_owned(),
        message: e.to_string(),
        snapshot_watermark: None,
    })?;
    let blocks: Vec<BlockDescriptor> = fold
        .blocks()
        .filter(|b| match attempt_filter {
            Some(want) => b.attempt_id.as_deref() == Some(want),
            None => true,
        })
        .cloned()
        .collect();
    let handoffs: Vec<BlockDescriptor> = blocks
        .iter()
        .filter(|b| is_handoff_kind(&b.kind))
        .cloned()
        .collect();
    let groups = group_by_attempt(&blocks);
    Ok(FocusView {
        edges: Edges::default(),
        watermark: fold.watermark(),
        pages_fetched: pages.len(),
        blocks,
        groups,
        handoffs,
    })
}

/// Fetch one Focus timeline page (`GET /v1/runs/{run_id}/timeline?level=agent&...`).
pub fn fetch_page(
    host: &HostInfo,
    query: &FocusQuery,
    watermark: Option<i64>,
    cursor: Option<&str>,
) -> Result<TimelinePage, FocusError> {
    fetch_path(host, &query.path(watermark, cursor))
}

/// Shared read-only Timeline transport; Focus and the three-level Timeline use the same parser.
fn fetch_path(host: &HostInfo, path: &str) -> Result<TimelinePage, FocusError> {
    let reply = call(host, "GET", path, None).map_err(|e| FocusError {
        status: None,
        code: "UNREACHABLE".to_owned(),
        message: format!("the host did not answer: {e}"),
        snapshot_watermark: None,
    })?;
    if reply.status == 200 {
        return serde_json::from_slice(&reply.body).map_err(|e| FocusError {
            status: Some(200),
            code: "INVALID_RESPONSE".to_owned(),
            message: format!("invalid timeline page json: {e}"),
            snapshot_watermark: None,
        });
    }
    let body = reply.json();
    Err(FocusError {
        status: Some(reply.status),
        code: body["code"].as_str().unwrap_or("ERROR").to_owned(),
        message: body["message"].as_str().unwrap_or("refused").to_owned(),
        snapshot_watermark: body["snapshot_watermark"].as_i64(),
    })
}

/// A window-end cursor can occur with zero visible descriptors. Retain its
/// original filter and direction for the next gesture, including on empty pages.
/// Reversing direction instead seeks immediately beyond the visible boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seek {
    pub(crate) h: i64,
    pub(crate) older: bool,
    seq: Option<i64>,
    cursor: Option<String>,
}

impl Seek {
    /// The request says an exclusive seq of its own on its side.
    pub(crate) fn bounds(&self) -> bool {
        self.seq.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Edges {
    older: Option<Seek>,
    newer: Option<Seek>,
}

impl Edges {
    pub(crate) fn get(&self, older: bool) -> Option<Seek> {
        if older {
            self.older.clone()
        } else {
            self.newer.clone()
        }
    }

    pub(crate) fn from_page(page: &TimelinePage, request: Option<&Seek>) -> Self {
        let older = request.is_none_or(|s| s.older);
        let h = page.watermark;
        let forward = page.next_cursor.as_ref().map(|cursor| Seek {
            h,
            older,
            seq: request.and_then(|s| s.seq),
            cursor: Some(cursor.clone()),
        });
        // A reverse seek from a sparse first continuation reopens page one.
        // Its only edge is the same forward cursor as on initial open.
        let return_to = request
            .filter(|s| !s.older || s.seq.is_some() || s.cursor.is_some())
            .map(|s| {
                // For an empty continuation, include the last visible row in the reverse seek.
                let seq = page.items.first().map(|b| b.seq).or_else(|| {
                    s.seq.map(|n| {
                        if older {
                            n.saturating_sub(1)
                        } else {
                            n.saturating_add(1)
                        }
                    })
                });
                Seek {
                    h,
                    // No exclusive boundary on the initial cursor chain. A
                    // reverse gesture reopens the newest page at the same H.
                    older: seq.is_none() || !older,
                    seq,
                    cursor: None,
                }
            });
        if older {
            Self {
                older: forward,
                newer: return_to,
            }
        } else {
            Self {
                older: return_to,
                newer: forward,
            }
        }
    }
}

impl FocusView {
    pub(crate) fn seek(&self, older: bool) -> Option<Seek> {
        self.edges.get(older)
    }
}

/// Fetch one logical Focus window. Library callers can request smaller
/// transport pages with with_limit. Limit the total requests to what would
/// fit in one normal 100-item window even if every page is short. Interactive
/// navigation uses focus_page directly, one HTTP request per user gesture.
pub fn load_focus(host: &HostInfo, query: &FocusQuery) -> Result<FocusView, FocusError> {
    let requests = (100 / query.limit.clamp(1, 500)).max(1);
    if requests == 1 {
        return focus_page(host, query, None);
    }
    let mut pages = Vec::new();
    let mut h = query.watermark;
    let mut cursor = None::<String>;
    // A single checkpoint plus the frontier detects a cycle in constant space.
    let mut checkpoint = None;
    let mut span = 2;
    let mut distance = 0;
    for _ in 0..requests {
        let mut path = query.path(h, cursor.as_deref());
        let at = path.find("&cursor=").unwrap_or(path.len());
        path.insert_str(at, "&order=desc");
        let mut page = fetch_path(host, &path)?;
        h.get_or_insert(page.watermark);
        let next = page.next_cursor.take();
        pages.push(page);
        if next.is_none() || next == cursor || next == checkpoint {
            cursor = None;
            break;
        }
        if checkpoint.is_none() || distance == span {
            checkpoint.clone_from(&next);
            span *= 2;
            distance = 0;
        }
        distance += 1;
        cursor = next;
    }
    let mut result = fold_focus_pages(&pages, query.attempt_id.as_deref())?;
    if let Some(page) = pages.last_mut() {
        page.next_cursor = cursor;
        result.edges = Edges::from_page(page, None);
    }
    Ok(result)
}

pub(crate) fn focus_page(
    host: &HostInfo,
    query: &FocusQuery,
    seek: Option<&Seek>,
) -> Result<FocusView, FocusError> {
    let page = read_window(host, query.watermark, seek, |h| query.path(h, None))?;
    let mut view = fold_focus_pages(std::slice::from_ref(&page), query.attempt_id.as_deref())?;
    crate::client::saw(host, crate::client::listed(&page.items));
    view.edges = Edges::from_page(&page, seek);
    Ok(view)
}

/// A key dispatches one read, newest first or immediately beyond the current
/// frontier. Never derive the next Run boundary by subtracting a page size.
pub(crate) fn read_window(
    host: &HostInfo,
    h: Option<i64>,
    seek: Option<&Seek>,
    path: impl FnOnce(Option<i64>) -> String,
) -> Result<TimelinePage, FocusError> {
    let h = seek.map(|q| q.h).or(h);
    let mut path = path(h);
    match seek {
        None => path.push_str("&order=desc"),
        Some(edge) => {
            let (order, side) = if edge.older {
                ("desc", "before_seq")
            } else {
                ("asc", "after_seq")
            };
            path.push_str(&format!("&order={order}"));
            if let Some(seq) = edge.seq {
                path.push_str(&format!("&{side}={seq}"));
            }
            if let Some(cursor) = &edge.cursor {
                path.push_str(&format!("&cursor={}", encode(cursor)));
            }
        }
    }
    let page = fetch_path(host, &path)?;
    if h.is_some_and(|h| page.watermark != h)
        || seek.is_some_and(|q| {
            (q.cursor.is_some() && page.next_cursor == q.cursor)
                || q.seq.is_some_and(|seq| {
                    page.items
                        .iter()
                        .any(|r| if q.older { r.seq >= seq } else { r.seq <= seq })
                })
        })
    {
        return Err(FocusError {
            status: None,
            code: "FOLD_CONFLICT".into(),
            message: "invalid timeline page frontier".into(),
            snapshot_watermark: None,
        });
    }
    Ok(page)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn etag_matches(headers: &[(String, String)], expected_sha256: &str) -> bool {
    let Some((_, raw)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("etag")) else {
        return false;
    };
    let trimmed = raw.trim();
    let bare = trimmed.strip_prefix("W/").unwrap_or(trimmed).trim();
    let quoted = bare
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(bare);
    quoted == expected_sha256
}

/// Resolve one artifact reference via `GET /v1/artifacts/{id}`.
/// A 404 `ARTIFACT_NOT_FOUND` yields [`SegmentBody::Missing`] with the error code, reason and
/// missing note — never an empty [`SegmentBody::Loaded`].
pub fn load_segment(host: &HostInfo, artifact_ref: &BlockRef) -> SegmentBody {
    let path = format!("/v1/artifacts/{}", encode(&artifact_ref.id));
    let reply = match exchange(host, "GET", &path, &[]) {
        Ok(reply) => reply,
        Err(e) => {
            return SegmentBody::Error {
                status: None,
                code: "TRANSPORT_ERROR".to_owned(),
                detail: e.to_string(),
            };
        }
    };
    if reply.status == 200 {
        if let Some(expected) = artifact_ref.sha256.as_deref() {
            if !etag_matches(&reply.headers, expected) {
                return SegmentBody::Error {
                    status: Some(200),
                    code: "BINDING_MISMATCH".to_owned(),
                    detail: format!("ETag mismatch for {}", artifact_ref.id),
                };
            }
            if sha256_hex(&reply.body) != expected {
                return SegmentBody::Error {
                    status: Some(200),
                    code: "BINDING_MISMATCH".to_owned(),
                    detail: format!("body sha256 mismatch for {}", artifact_ref.id),
                };
            }
        }
        return SegmentBody::Loaded(reply.body);
    }
    let failure = failure_status(reply.status, &reply.body, false);
    if reply.status == 404 && failure.code == "ARTIFACT_NOT_FOUND" {
        let reason_text = failure.reason.as_deref().unwrap_or("missing");
        let note = format!(
            "缺失段：ARTIFACT_NOT_FOUND ({reason_text}) {}",
            artifact_ref.id
        );
        return SegmentBody::Missing {
            status: 404,
            code: failure.code,
            reason: failure.reason,
            note,
        };
    }
    SegmentBody::Error {
        status: failure.status,
        code: failure.code,
        detail: failure.detail,
    }
}

/// Resolve every `ref_type == "artifact"` reference of `descriptor`, preserving descriptor identity.
pub fn resolve_block(host: &HostInfo, descriptor: &BlockDescriptor) -> ResolvedBlock {
    let segments = descriptor
        .refs
        .iter()
        .filter(|r| r.ref_type == "artifact")
        .map(|r| (r.id.clone(), load_segment(host, r)))
        .collect();
    ResolvedBlock {
        descriptor: descriptor.clone(),
        segments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(
        seq: i64,
        kind: &str,
        attempt: Option<&str>,
        session: Option<&str>,
    ) -> BlockDescriptor {
        BlockDescriptor {
            block_id: format!("blk-{seq}"),
            seq,
            kind: kind.to_owned(),
            run_id: Some("r1".to_owned()),
            iteration_id: Some("r1/iteration/1".to_owned()),
            role: Some("developer".to_owned()),
            attempt_id: attempt.map(str::to_owned),
            session_id: session.map(str::to_owned),
            spec_id: None,
            candidate_id: None,
            role_epoch: Some(1),
            summary: format!("summary-{seq}"),
            refs: Vec::new(),
        }
    }

    #[test]
    fn t10tx_focus_page_down_returns_from_empty_first_continuation() {
        let first = TimelinePage {
            items: vec![block(42, "public.message", Some("A"), None)],
            watermark: 50,
            next_cursor: Some("c1".into()),
        };
        let up = Edges::from_page(&first, None).get(true).expect("PageUp");
        assert_eq!(up.seq, None, "keep the original cursor filter");
        let empty = TimelinePage {
            items: vec![],
            watermark: 50,
            next_cursor: Some("c2".into()),
        };
        let edges = Edges::from_page(&empty, Some(&up));
        assert_eq!(
            edges.get(true).expect("continue").cursor.as_deref(),
            Some("c2")
        );
        let back = edges.get(false).expect("PageDown from empty page");
        assert_eq!(back.h, 50);
        assert!(
            back.older && back.seq.is_none() && back.cursor.is_none(),
            "reopen the pinned newest page without a continuation filter"
        );
    }

    #[test]
    fn t10tx_focus_reopened_page_one_has_no_return_edge() {
        let first = TimelinePage {
            items: vec![block(42, "public.message", Some("A"), None)],
            watermark: 50,
            next_cursor: Some("c1".into()),
        };
        let initial = Edges::from_page(&first, None);
        let up = initial.get(true).expect("continuation");
        let empty = TimelinePage {
            items: vec![],
            watermark: 50,
            next_cursor: Some("c2".into()),
        };
        let back = Edges::from_page(&empty, Some(&up))
            .get(false)
            .expect("reopen");
        let reopened = Edges::from_page(&first, Some(&back));
        assert_eq!(reopened.get(true), initial.get(true));
        assert_eq!(
            reopened.get(false),
            None,
            "no second PageDown beyond page one"
        );
    }

    #[test]
    fn s6_focus_query_path_encodes_every_identity_filter() {
        let q = FocusQuery::for_attempt("r/1", "developer", 2, "a/1", Some("s/2".to_owned()))
            .with_limit(25)
            .with_watermark(99);
        let p = q.path(None, Some("cur/1"));
        assert_eq!(
            p,
            "/v1/runs/r%2F1/timeline?level=agent&limit=25&role=developer&role_epoch=2&attempt_id=a%2F1&session_id=s%2F2&watermark=99&cursor=cur%2F1"
        );
    }

    #[test]
    fn s6_fold_groups_reused_session_by_attempt_boundary_and_keeps_attempt_id_on_every_block() {
        let p1 = TimelinePage {
            items: vec![
                block(10, "public.tool_started", Some("A2"), Some("S2")),
                block(11, "public.message", Some("A2"), Some("S2")),
            ],
            next_cursor: Some("c1".to_owned()),
            watermark: 20,
        };
        let p2 = TimelinePage {
            items: vec![
                block(12, "public.message", Some("A3"), Some("S2")),
                block(13, "handoff.delivered", None, Some("S2")),
            ],
            next_cursor: None,
            watermark: 20,
        };
        let view = fold_focus_pages(&[p1.clone(), p2.clone()], None).expect("fold");
        assert_eq!(view.watermark, 20);
        assert_eq!(view.pages_fetched, 2);
        assert_eq!(view.groups.len(), 3);
        assert_eq!(view.groups[0].attempt_id.as_deref(), Some("A2"));
        assert_eq!(view.groups[0].blocks.len(), 2);
        assert_eq!(view.groups[1].attempt_id.as_deref(), Some("A3"));
        assert_eq!(view.groups[1].blocks.len(), 1);
        assert_eq!(view.groups[2].attempt_id, None);
        assert_eq!(view.handoffs.len(), 1);
        assert_eq!(view.handoffs[0].seq, 13);

        // Attempt filter never infers Attempt for a handoff without attempt_id.
        let filtered = fold_focus_pages(&[p1, p2], Some("A2")).expect("attempt fold");
        assert_eq!(filtered.blocks.len(), 2);
        assert!(filtered.handoffs.is_empty());
    }

    /// M4T02S6-101. Mock socket host, not a live host: it answers the first page with cursor `c1`, the `c1` page with
    /// `c2` and the `c2` page with `c1` again, for at most eight requests. `load_focus` stops at the first cursor it has
    /// already seen instead of alternating between the two until the host goes away.
    #[test]
    fn s6_load_focus_stops_on_a_cursor_it_has_already_seen() {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::sync::{Arc, Mutex};
        const MAX_REQUESTS: usize = 8;
        let dir = tempfile::Builder::new()
            .prefix("m4t02-s6-cursor-")
            .tempdir()
            .expect("tempdir");
        let socket = dir.path().join("host.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = Arc::clone(&seen_paths);
        let served = std::thread::spawn(move || {
            for _ in 0..MAX_REQUESTS {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("a socket clone"));
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let (seq, next) = if path.contains("&cursor=c1") {
                    (2, "c2")
                } else if path.contains("&cursor=c2") {
                    (3, "c1")
                } else {
                    (1, "c1")
                };
                recorded.lock().expect("paths").push(path);
                let page = TimelinePage {
                    items: vec![block(seq, "public.message", Some("A1"), Some("S1"))],
                    next_cursor: Some(next.to_owned()),
                    watermark: 9,
                };
                let body = serde_json::to_string(&page).expect("page json");
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let host = HostInfo {
            pid: std::process::id(),
            socket,
            token: "s6-cursor-token".to_owned(),
        };
        let query = FocusQuery::for_attempt("r1", "developer", 1, "A1", None).with_limit(1);
        let outcome = load_focus(&host, &query);
        let paths = seen_paths.lock().expect("paths").clone();
        drop(host);
        // Wake the server if it still waits in accept, so the thread ends.
        for _ in paths.len()..MAX_REQUESTS {
            if std::os::unix::net::UnixStream::connect(dir.path().join("host.sock")).is_err() {
                break;
            }
        }
        served.join().expect("server thread");
        let view = outcome.unwrap_or_else(|e| {
            panic!(
                "load_focus must stop at the first repeated cursor, got {e} after {} request(s): {paths:?}",
                paths.len()
            )
        });
        assert_eq!(paths.len(), 3, "one request per distinct cursor: {paths:?}");
        assert!(!paths[0].contains("cursor="), "{paths:?}");
        assert!(paths[1].ends_with("&cursor=c1"), "{paths:?}");
        assert!(paths[2].ends_with("&cursor=c2"), "{paths:?}");
        assert_eq!(view.pages_fetched, 3);
        assert_eq!(
            view.blocks.iter().map(|b| b.seq).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }
}

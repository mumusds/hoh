//! M4-T05 S5a: the Workspace's public content blocks, wired to the T05 libraries (REQ-012; CR-028 sections 1, 2 and
//! 4; lead rulings on `.hoh-dev/self-tests/m4t05/s5a/plan.md`).
//!
//! An event row whose kind [`crate::block_kinds::classify`] names is a block: its rows carry the block's identity
//! ([`super::BodyBlock::Owned`]), so the frame's hit map, the keyboard and the mouse name the same block. [`Blocks`]
//! owns the S2 bounded list ([`BlockList`]) over [`BodyReader`], the facts each block's body is read from, and the
//! read-only jobs the event loop runs for it: an evidence block's candidate-bound resolution (`GET
//! /v1/runs/{run_id}/evidence`, never by file name), a task block's row (`GET /v1/runs/{run_id}/tasks`) and a copy to
//! `.hoh/exports` (`ui.clipboard` read again at copy time; only `file`). Nothing here posts a command, edits the
//! draft, moves the editor's cursor or touches the Workspace's own anchor (`Ctrl+N`).
//!
//! A load that fails is shown in its own block, with its code, its reason and `retry`/`return` (block_ui), whether or
//! not the block is the selected one (LOW7-R-107); only a 404 whose reason is `collected` on the selected block makes
//! it unrecoverable (AC-012-04: a notice, then the nearest predecessor of its Run).

use crate::artifact::{ArtifactSearchPage, BodySegment, get_range};
use crate::block_action::{
    ActionLayer, Anchor, BlockAction, BlockBody, BlockDescriptor, BlockEffect, BlockKind,
    BlockState, MAX_CACHED_BODY_BYTES, MAX_IN_FLIGHT_PAGES, MAX_PAGE_BYTES, MAX_SEARCH_MATCHES,
    MAX_SEARCH_QUERY_BYTES, Notice, byte_offset_for_grapheme,
};
use crate::block_cache::{
    BlockList, BodyLoad, BodyRequest, LoadError, LoadEvent, PageReader, PageRequest, ReaderError,
    ReaderErrorCategory, ReaderErrorKind, Refusal, RequestId,
};
use crate::client::HostInfo;
use crate::tui::block_queue::BlockQueue;
use crate::tui::canvas::{self, Offset};
use crate::tui::icons::{Icon, IconSet};
use crate::tui::style::Status;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

pub(crate) mod earlier_index;
use earlier_index::{Index, Walk};

/// Rows of a body an in-list expansion shows at once at most (lead ruling Q16: at most one pane).
pub(super) const EXPANDED_LINES: usize = 12;

/// What a block says while one copy of it is outstanding and another is asked for (MEM-5).
const COPY_IN_PROGRESS: &str = "复制进行中";

/// The matches one page of the host's search asks for (M4-T05 S5b-2 fix 1): half of those kept, so a page never pushes
/// out the match the search moves to nor the one before it.
const SEARCH_PAGE_MATCHES: u32 = (MAX_SEARCH_MATCHES / 2) as u32;

/// The most bytes a search over a body above the bound keeps beside its page (DC-S5B12-LIFETIME L8): the matches'
/// places (twice as many while their list grows) and the query's length less one carried between its pages.
const SEARCH_KEPT_BYTES: usize =
    2 * MAX_SEARCH_MATCHES * std::mem::size_of::<u64>() + MAX_SEARCH_QUERY_BYTES;

/// What one page of the host's search takes: each match with its context (at most 256 bytes by the route's contract),
/// and the cursor.
const SEARCH_ANSWER_BYTES: usize = SEARCH_PAGE_MATCHES as usize
    * (std::mem::size_of::<crate::artifact::ArtifactMatch>() + 256)
    + 4096;

/// The line a copy ends with when its block changed (a newer version) before its file was written (DC-T05S5A-COPY
/// C2): a new `y` copies the version shown now.
const COPY_CANCELLED: &str = "复制已取消：块已更新，请重新复制";

/// What a search of an empty or too long query says, as the host's search route does (DC-S5B12-LIFETIME L5).
const QUERY_BOUND: &str = "query must be 1 to 256 UTF-8 bytes";

/// A field a historical event does not carry, until the evidence query names it (CR-060 decision 1).
const UNKNOWN: &str = "未知（事件未记录）";

/// The most text the observation lines of one test block take: part of the one 4 MiB body ledger, dropped with the
/// block's other bytes and read again from its event (CR-060 decision 1; S5B12-R-101).
const MAX_OBSERVED_BYTES: usize = 1024 * 1024;

/// Where the bytes of a block's body come from again: the host's Range route and events replay in the product, a fake
/// in the tests.
pub(crate) trait SegmentFetch: Send + Sync + std::fmt::Debug {
    /// Bytes `start..=end` of `segment`'s object, checked against its sha256 (ETag) and Content-Range.
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError>;
    /// Whether [`SegmentFetch::range`] answers at once (a test's fake): the reader then answers in `start`.
    fn immediate(&self) -> bool {
        false
    }
    /// The committed events `seqs` (increasing) of `run_id` (the project's scope for None), each handed to `take` in
    /// seq order (DC-T05S5A-MEM MEM-3: an inline part read again). A source without the events route (the tests'
    /// segment fakes) answers it as a transport failure.
    fn replay(
        &self,
        run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        let _ = (run_id, seqs, take);
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "no events route to read the part again".to_owned(),
        })
    }
    /// The byte length of artifact `artifact_id` (sha256 `sha256`) from one `Range: bytes=0-0` read (a Focus block's
    /// part, lead ruling Q3). A source without the artifacts route answers it as a transport failure.
    fn probe(&self, artifact_id: &str, sha256: &str) -> Result<u64, ReaderError> {
        let _ = (artifact_id, sha256);
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "no artifacts route to probe a length".to_owned(),
        })
    }
    /// One page of the host's search of `segment` for `query` (`GET /v1/artifacts/{artifact_id}/search`, at most
    /// `limit` matches, from `cursor` on): offsets within the segment, increasing. A source without that route answers
    /// it as a transport failure.
    fn search(
        &self,
        segment: &BodySegment,
        query: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ArtifactSearchPage, ReaderError> {
        let _ = (segment, query, limit, cursor);
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "no artifact search route".to_owned(),
        })
    }
    /// Materialize at most one page of a non-resident prefix.
    fn earlier(
        &self,
        _run: Option<&str>,
        _version: u64,
        _id: &str,
        _start: u64,
        _end: u64,
    ) -> Result<Vec<u8>, ReaderError> {
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "no earlier event source".into(),
        })
    }
    /// The current row of `task_id` in `GET /v1/runs/{run_id}/tasks` as its public JSON text (a copy of a task block,
    /// lead ruling Q8). A source without the tasks route answers it as a transport failure.
    fn task_row(&self, run_id: &str, task_id: &str) -> Result<String, ReaderError> {
        let _ = (run_id, task_id);
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "no tasks route to read the row again".to_owned(),
        })
    }
}

/// The product's sources from the host the shell's connection found last (stopped while it is stale, M4-T05 S5a-2):
/// `GET /v1/artifacts/{artifact_id}` with one byte Range ([`get_range`]), exact Event pages read by seq
/// ([`crate::client::exact_events`], within the client's `WAIT`) and the tasks route.
#[derive(Debug)]
pub(crate) struct HostFetch {
    pub(crate) conn: Arc<crate::connection::Connection>,
    index: Mutex<Index>,
}

impl HostFetch {
    /// One fetch for the shell's connection. The index stays with that fetch (DC-T10E A5).
    pub(crate) fn new(conn: Arc<crate::connection::Connection>) -> HostFetch {
        HostFetch {
            conn,
            index: Mutex::new(Index::new()),
        }
    }
}

impl SegmentFetch for HostFetch {
    fn earlier(
        &self,
        run: Option<&str>,
        version: u64,
        id: &str,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, ReaderError> {
        earlier_bytes(&self.conn.host(), &self.index, run, version, id, start, end)
    }
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        AtHost::new(self.conn.host()).range(segment, start, end)
    }

    fn search(
        &self,
        segment: &BodySegment,
        query: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ArtifactSearchPage, ReaderError> {
        AtHost::new(self.conn.host()).search(segment, query, limit, cursor)
    }

    fn replay(
        &self,
        run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        AtHost::new(self.conn.host()).replay(run_id, seqs, take)
    }

    fn task_row(&self, run_id: &str, task_id: &str) -> Result<String, ReaderError> {
        AtHost::new(self.conn.host()).task_row(run_id, task_id)
    }

    fn probe(&self, artifact_id: &str, sha256: &str) -> Result<u64, ReaderError> {
        AtHost::new(self.conn.host()).probe(artifact_id, sha256)
    }
}

/// The sources of one host (a job's: [`run_job`]). One copy keeps its index for every page of that job.
#[derive(Debug)]
struct AtHost {
    host: HostInfo,
    index: Mutex<Index>,
}

impl AtHost {
    fn new(host: HostInfo) -> Self {
        Self {
            host,
            index: Mutex::new(Index::new()),
        }
    }
}

impl SegmentFetch for AtHost {
    fn earlier(
        &self,
        run: Option<&str>,
        version: u64,
        id: &str,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, ReaderError> {
        earlier_bytes(&self.host, &self.index, run, version, id, start, end)
    }
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        get_range(
            &self.host,
            &segment.artifact_id,
            &segment.sha256,
            start,
            end,
        )
        .map_err(|failure| failure.reader())
    }

    fn search(
        &self,
        segment: &BodySegment,
        query: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ArtifactSearchPage, ReaderError> {
        crate::artifact::search_page(&self.host, &segment.artifact_id, query, limit, cursor)
            .map_err(|failure| failure.reader())
    }

    fn probe(&self, artifact_id: &str, sha256: &str) -> Result<u64, ReaderError> {
        crate::artifact::probe_length(&self.host, artifact_id, sha256)
            .map_err(|failure| failure.reader())
    }

    fn replay(
        &self,
        run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        let deadline = std::time::Instant::now() + crate::client::WAIT;
        crate::client::exact_events(&self.host, run_id, seqs, deadline, take)
    }

    fn task_row(&self, run_id: &str, task_id: &str) -> Result<String, ReaderError> {
        resolve_task(&self.host, run_id, task_id).and_then(|(pieces, _)| match pieces.first() {
            Some(Piece::Text { text, .. }) => Ok(text.clone()),
            _ => Err(ReaderError {
                kind: ReaderErrorKind::UnexpectedResponse,
                detail: format!("task {task_id} has no row text"),
            }),
        })
    }
}

/// The window can begin inside a streamed block. Instead of an array of all
/// earlier part references, keep one exclusive byte frontier and the version
/// whose committed events define it. Resolve only the requested page. A
/// discontiguous or missing source is an error, never an empty successful page.
fn earlier_bytes(
    host: &HostInfo,
    index: &Mutex<Index>,
    run: Option<&str>,
    version: u64,
    id: &str,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, ReaderError> {
    use crate::client::{call, encode, saw, versions};
    let route = run.map_or_else(
        || "/v1/project/events".to_owned(),
        |run| format!("/v1/runs/{}/events", encode(run)),
    );
    let walk = Walk {
        index,
        pid: host.pid,
        socket: &host.socket,
    };
    earlier_with(
        &mut |before, limit| {
            let path = format!(
                "{route}?limit={limit}&order=desc&before_seq={before}&watermark={version}&kinds=public.message,public.tool_started,public.tool_completed"
            );
            let reply =
                call(host, "GET", &path, None).map_err(|e| crate::artifact::fail_io(e).reader())?;
            if reply.status != 200 {
                return Err(
                    crate::artifact::failure_status(reply.status, &reply.body, false).reader(),
                );
            }
            let page = reply.json();
            if page["watermark"] == version
                && let Some(items) = page["items"].as_array()
            {
                saw(host, versions(items));
            }
            Ok(page)
        },
        &mut |object, sha, a, b| get_range(host, object, sha, a, b).map_err(|e| e.reader()),
        run,
        version,
        id,
        start..end,
        Some(&walk),
    )
}

/// The `bytes` at body offset `at` read from the segment `artifact_id`, which is declared text: one that holds a NUL is
/// not (CR-060 decision 2), and none of the page is shown.
fn text_bytes(bytes: Vec<u8>, at: u64, artifact_id: &str) -> Result<Vec<u8>, ReaderError> {
    match bytes.iter().position(|b| *b == 0) {
        None => Ok(bytes),
        Some(nul) => Err(ReaderError {
            kind: ReaderErrorKind::NotText,
            detail: format!(
                "NUL byte at body offset {} of segment {artifact_id} registered as text; its bytes are not shown",
                at + nul as u64
            ),
        }),
    }
}

/// [`earlier_bytes`] over its two sources: `page(before, limit)` is one Run Event page (CR-062 E: newest first,
/// events before `before`, pinned at `version`), `range(object, sha256, first, last)` one artifact Range read. Bytes
/// `[start, end)` of block `id` at `version`: each range from the newest part that covers it (a later part at the same
/// offset replaces an earlier one, as the ascending stream does). `walk`, when present, only chooses where the next
/// page starts; the byte and error rules are the ones below.
pub(crate) fn earlier_with(
    page: &mut dyn FnMut(u64, u32) -> Result<Value, ReaderError>,
    range: &mut RangeRead<'_>,
    run: Option<&str>,
    version: u64,
    id: &str,
    span: std::ops::Range<u64>,
    walk: Option<&Walk<'_>>,
) -> Result<Vec<u8>, ReaderError> {
    let (start, end) = (span.start, span.end);
    let bad = |reason: &str| ReaderError {
        kind: ReaderErrorKind::UnexpectedResponse,
        detail: format!("{id}: {reason}"),
    };
    let mut before = version.saturating_add(1);
    let mut bytes = vec![0; usize::try_from(end - start).map_err(|_| bad("part length"))?];
    let mut needed = end;
    while needed > start {
        let limit = match walk {
            Some(walk) => {
                let (request, limit) = walk.prepare(run, version, id, before, needed, start);
                before = request;
                limit
            }
            None => 100,
        };
        let asked = before;
        let page = page(before, limit)?;
        if page["watermark"] != version {
            return Err(bad("wrong page watermark"));
        }
        let items = page["items"]
            .as_array()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| bad("missing earlier part"))?;
        let mut parts = Vec::new();
        for event in items {
            let seq = event["seq"].as_u64().filter(|s| *s < before);
            let Some(seq) = seq else {
                if needed > start {
                    return Err(bad("non-progressing event page"));
                }
                break;
            };
            before = seq;
            let payload = &event["payload"];
            if payload["block_id"] != id || event["run_id"].as_str() != run {
                continue;
            }
            let offset = payload["first_offset"].as_u64().unwrap_or(0);
            parts.push((seq, offset));
            if needed == start || offset >= needed {
                continue;
            }
            let lo = offset.max(start);
            let target = &mut bytes[(lo - start) as usize..(needed - start) as usize];
            cover(payload, id, offset, lo, needed, target, range)?;
            needed = lo;
        }
        if let Some(walk) = walk {
            walk.remember(run, version, id, asked, before, &parts);
        }
    }
    Ok(bytes)
}

/// Copy the part at `offset` into `target`, the still-needed slice `[lo, needed)`.
fn cover(
    payload: &Value,
    id: &str,
    offset: u64,
    lo: u64,
    needed: u64,
    target: &mut [u8],
    range: &mut RangeRead<'_>,
) -> Result<(), ReaderError> {
    let bad = |reason: &str| ReaderError {
        kind: ReaderErrorKind::UnexpectedResponse,
        detail: format!("{id}: {reason}"),
    };
    if let Some(text) = payload["text"].as_str() {
        let span = (lo - offset) as usize..(needed - offset) as usize;
        let slice = text.as_bytes().get(span).ok_or_else(|| bad("inline gap"))?;
        target.copy_from_slice(slice);
    } else {
        let mut at = offset;
        for row in payload["refs"]
            .as_array()
            .ok_or_else(|| bad("no segment references"))?
        {
            let len = row["bytes"]
                .as_u64()
                .ok_or_else(|| bad("no segment length"))?;
            let last = at
                .checked_add(len)
                .ok_or_else(|| bad("segment length overflow"))?;
            let (a, b) = (at.max(lo), last.min(needed));
            if a < b {
                if !registered_text(row) {
                    return Err(ReaderError {
                        kind: ReaderErrorKind::NotText,
                        detail: id.to_owned(),
                    });
                }
                let object = row["artifact_id"]
                    .as_str()
                    .ok_or_else(|| bad("no object"))?;
                let sha = row["sha256"].as_str().ok_or_else(|| bad("no sha"))?;
                let data = text_bytes(range(object, sha, a - at, b - at - 1)?, a, object)?;
                if data.len() as u64 != b - a {
                    return Err(bad("short segment"));
                }
                target[(a - lo) as usize..(b - lo) as usize].copy_from_slice(&data);
            }
            at = last;
        }
        if at < needed {
            return Err(bad("segment gap"));
        }
    }
    Ok(())
}

/// The line under a block whose read met a 403 or was stopped by the stale connection (M4-T05 S5a-2, lead ruling Q2):
/// the ASCII error view names `403 AUTH_REQUIRED`; this says it is the connection's state and what to do.
fn stale_line(error: &LoadError, icons: IconSet) -> Option<String> {
    matches!(error, LoadError::Reader(e) if e.kind == ReaderErrorKind::Forbidden).then(|| {
        format!(
            "  {} {} 在命令面板中选「重新连接」，之后 Enter 重试",
            Status::Stale.text("连接认证失效（stale）"),
            Icon::Dot.glyph(icons)
        )
    })
}

/// No host yet: every segment read fails as a transport failure, never as an empty body.
#[derive(Debug)]
struct NoHost;

impl SegmentFetch for NoHost {
    fn range(&self, _: &BodySegment, _: u64, _: u64) -> Result<Vec<u8>, ReaderError> {
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "no host connection".to_owned(),
        })
    }

    fn immediate(&self) -> bool {
        true
    }
}

/// Where an inline piece's text is read again from (DC-T05S5A-MEM MEM-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Source {
    /// The `text` of the public event at `seq` of its own Run `run_id` (None: a run-less event, read in the project's
    /// scope; S5AMEM-R-101).
    Part { run_id: Option<String>, seq: u64 },
    /// The pretty-printed payload of the event at `seq` (a handoff, a decision).
    Payload { run_id: Option<String>, seq: u64 },
    /// The row of `task_id` in the tasks route of `run_id`: resolved again when its text is dropped (lead ruling Q8).
    Task { run_id: String, task_id: String },
}

/// An inline piece by reference (MEM-1): its place in the body, the sha256 of its text computed when it arrived, and
/// where it is read again from. The text itself is held only by the page reader's cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineRef {
    pub(crate) offset: u64,
    pub(crate) len: u64,
    pub(crate) sha256: String,
    pub(crate) source: Source,
}

/// One stretch of a block's public body. A block's facts, the reader's bindings and the copy jobs hold references
/// only: inline text the events carried (at most 16 KiB each, [`Piece::Inline`]) or a sealed segment read by Range.
/// [`Piece::Text`] is a resolution's answer (a task row), taken into the reader's cache when it is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Earlier {
        run: Option<String>,
        version: u64,
        end: u64,
    },
    Text {
        offset: u64,
        text: String,
    },
    Inline(InlineRef),
    Segment(BodySegment),
}

impl Piece {
    fn offset(&self) -> u64 {
        match self {
            Piece::Earlier { .. } => 0,
            Piece::Text { offset, .. } => *offset,
            Piece::Inline(inline) => inline.offset,
            Piece::Segment(segment) => segment.first_offset,
        }
    }

    fn len(&self) -> u64 {
        match self {
            Piece::Earlier { end, .. } => *end,
            Piece::Text { text, .. } => text.len() as u64,
            Piece::Inline(inline) => inline.len,
            Piece::Segment(segment) => segment.len,
        }
    }
}

/// The lowercase hex sha256 of `text`.
fn sha256_hex(text: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One block's cached inline text: the block version it belongs to and its pieces' text by offset.
type Cached = (u64, BTreeMap<u64, String>);

/// Between what a line of a block names and what it says as its outcome, from where the line is built until it is drawn
/// ([`drawn_line`]). No part holds it (`fold::visible` leaves no control character), so no blank, word or mark of an id is
/// ever taken for it.
const OUTCOME: char = '\u{1f}';

/// The text of `line`: its parts with `joint` between them, or without its outcome.
fn drawn_line(line: &str, joint: &str, outcomes: bool) -> String {
    match line.split_once(OUTCOME) {
        Some((named, outcome)) if outcomes => format!("  {named}{joint}{outcome}"),
        Some((named, _)) => format!("  {named}"),
        None => format!("  {line}"),
    }
}

/// A resolution's answer: the block's pieces and its identity lines.
pub(crate) type Resolution = Result<(Vec<Piece>, Vec<String>), ReaderError>;

/// One artifact Range read: `(object, sha256, first, last)` to its bytes.
pub(crate) type RangeRead<'a> =
    dyn FnMut(&str, &str, u64, u64) -> Result<Vec<u8>, ReaderError> + 'a;

/// The page reader of the Workspace's blocks (the [`PageReader`] contract of S2) and the one holder of their cached
/// inline text (DC-T05S5A-MEM MEM-1). A page whose bytes are all cached is answered at once; any other page (a
/// segment, an inline part whose text was dropped) is registered and waits for a slot in the blocks' one wait list
/// (S5AMEM-R-105): when it leaves it, [`BodyReader::submit`] hands it to the blocks' one queue as a job that carries
/// its page's cached slices only and reads the rest, then answers once. The reader belongs to one block-state
/// generation: a reset replaces it, and the answers of its jobs still running go to dropped receivers.
#[derive(Debug)]
pub(crate) struct BodyReader {
    fetch: Arc<dyn SegmentFetch>,
    queue: BlockQueue,
    generation: u64,
    /// The references of each body being read, its block's latest version only, bound while its pages are read.
    bodies: BTreeMap<String, (u64, Vec<Piece>)>,
    /// The cached inline text of each block, of its latest version.
    cached: BTreeMap<String, Cached>,
    ready: BTreeMap<RequestId, Result<Vec<u8>, ReaderError>>,
    pending: BTreeMap<RequestId, Receiver<Result<Vec<u8>, ReaderError>>>,
    /// Pages registered and not yet handed to the queue: each waits in the blocks' wait list.
    deferred: BTreeMap<RequestId, PageRequest>,
    /// Pages registered since the blocks last took them, oldest first.
    fresh: Vec<RequestId>,
    /// The next pages of bodies being read that wait for their turn: registered with no slot (DC-S5B12-LIFETIME L7).
    turns: BTreeSet<RequestId>,
}

/// The answer of a read that runs on a worker: one that panics answers as a transport failure (S5AMEM-R-104).
fn guarded<T>(read: impl FnOnce() -> Result<T, ReaderError>) -> Result<T, ReaderError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_else(|_| {
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "the block job panicked".to_owned(),
        })
    })
}

/// What one page job reads: its page of a body, the references it spans and its cached slices.
#[derive(Debug)]
struct PageJob {
    block_id: String,
    pieces: Vec<Piece>,
    /// The cached bytes of the page's inline pieces, by the piece's offset, cut to the page.
    slices: BTreeMap<u64, Vec<u8>>,
    start: u64,
    end: u64,
}

impl BodyReader {
    fn new(fetch: Arc<dyn SegmentFetch>, queue: BlockQueue, generation: u64) -> Self {
        Self {
            fetch,
            queue,
            generation,
            bodies: BTreeMap::new(),
            cached: BTreeMap::new(),
            ready: BTreeMap::new(),
            pending: BTreeMap::new(),
            deferred: BTreeMap::new(),
            fresh: Vec::new(),
            turns: BTreeSet::new(),
        }
    }

    /// The references of `block_id` at version `seq`, by increasing offset, for the read that starts now. They
    /// replace any earlier version's.
    fn bind(&mut self, block_id: &str, seq: u64, mut pieces: Vec<Piece>) {
        pieces.sort_by_key(Piece::offset);
        self.bodies.insert(block_id.to_owned(), (seq, pieces));
    }

    /// The read of `block_id` at version `seq` ended: its references are not kept here.
    fn unbind(&mut self, block_id: &str, seq: u64) {
        if self
            .bodies
            .get(block_id)
            .is_some_and(|(bound, _)| *bound == seq)
        {
            self.bodies.remove(block_id);
        }
    }

    /// The cached text of `block_id`'s piece at `offset` for version `seq`.
    fn cache(&mut self, block_id: &str, seq: u64, offset: u64, text: String) {
        let entry = self
            .cached
            .entry(block_id.to_owned())
            .or_insert_with(|| (seq, BTreeMap::new()));
        entry.0 = seq;
        entry.1.insert(offset, text);
    }

    /// The bytes of `block_id`'s cached text.
    fn cached_bytes(&self, block_id: &str) -> usize {
        self.cached
            .get(block_id)
            .map_or(0, |(_, texts)| texts.values().map(String::len).sum())
    }

    /// The pages registered since the last call, oldest first: the blocks put them at the tail of their wait list.
    fn take_fresh(&mut self) -> Vec<RequestId> {
        std::mem::take(&mut self.fresh)
    }

    /// The pages registered since the last [`BodyReader::take_fresh`] are the next pages of bodies being read: each
    /// gave its slot back with the page before it and waits for its turn (S5AMEM-R-105).
    fn give_turns(&mut self) {
        self.turns.extend(self.fresh.iter().copied());
    }

    /// Whether `id` is a registered page not handed to the queue yet.
    fn defers(&self, id: RequestId) -> bool {
        self.deferred.contains_key(&id)
    }

    /// The job of a page: its references and its cached slices, or why it cannot be read.
    fn page_job(&self, request: &PageRequest) -> Result<PageJob, ReaderError> {
        let Some(pieces) = self
            .bodies
            .get(&request.block_id)
            .filter(|(seq, _)| *seq == request.seq)
            .map(|(_, pieces)| pieces)
        else {
            return Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: format!(
                    "no body registered for {} at seq {}",
                    request.block_id, request.seq
                ),
            });
        };
        let (start, end) = (request.offset as u64, (request.offset + request.len) as u64);
        let pieces: Vec<Piece> = pieces
            .iter()
            .filter(|p| p.offset() < end && p.offset().saturating_add(p.len()) > start)
            .cloned()
            .collect();
        let texts = self
            .cached
            .get(&request.block_id)
            .filter(|(seq, _)| *seq == request.seq)
            .map(|(_, texts)| texts);
        let mut slices = BTreeMap::new();
        for piece in &pieces {
            if let (Piece::Inline(inline), Some(text)) =
                (piece, texts.and_then(|t| t.get(&piece.offset())))
            {
                let (lo, hi) = (
                    start.max(inline.offset),
                    end.min(inline.offset + inline.len),
                );
                let bytes = text.as_bytes();
                if let Some(slice) =
                    bytes.get((lo - inline.offset) as usize..(hi - inline.offset) as usize)
                {
                    slices.insert(inline.offset, slice.to_vec());
                }
            }
        }
        Ok(PageJob {
            block_id: request.block_id.clone(),
            pieces,
            slices,
            start,
            end,
        })
    }

    /// Hands the registered page `id` to the queue as one job; false when it is no longer registered. A page whose
    /// body is gone (its version replaced, its block dropped) is answered at once, without a slot.
    fn submit(&mut self, id: RequestId) -> bool {
        let Some(request) = self.deferred.remove(&id) else {
            return false;
        };
        let job = match self.page_job(&request) {
            Ok(job) => job,
            Err(error) => {
                self.ready.insert(id, Err(error));
                self.turns.remove(&id);
                return true;
            }
        };
        let fetch = self.fetch.clone();
        let (tx, rx) = mpsc::channel();
        // A job the queue drops (closed, or of an older generation) drops its sender: the page fails as unanswered.
        // A job that panics answers as a transport failure (S5AMEM-R-104).
        self.queue.submit(
            self.generation,
            Box::new(move || {
                let _ = tx.send(guarded(|| read_page(fetch.as_ref(), &job)));
            }),
        );
        self.pending.insert(id, rx);
        self.turns.remove(&id);
        true
    }

    /// Answers the registered page `id` at once with `error` (its body is gone); false when it is not registered.
    fn refuse(&mut self, id: RequestId) -> bool {
        let Some(request) = self.deferred.remove(&id) else {
            return false;
        };
        self.ready.insert(
            id,
            Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: format!("the body of {} is no longer read", request.block_id),
            }),
        );
        true
    }

    /// Whether the registered page `id` still has its body bound.
    fn bound(&self, id: RequestId) -> bool {
        self.deferred.get(&id).is_some_and(|request| {
            self.bodies
                .get(&request.block_id)
                .is_some_and(|(seq, _)| *seq == request.seq)
        })
    }
}

/// The text of `inline` from a replayed `event`, checked against what its block recorded when it arrived: the event's
/// block identity, its `first_offset`, its text's length and sha256 (MEM-3). Anything else is `BindingMismatch`.
fn replayed_text(block_id: &str, inline: &InlineRef, event: &Value) -> Result<String, ReaderError> {
    let seq = event["seq"].as_i64().unwrap_or(-1);
    let mismatch = |what: String| ReaderError {
        kind: ReaderErrorKind::BindingMismatch,
        detail: format!("event {seq} read again for {block_id}: {what}"),
    };
    let (kind, payload) = (
        event["kind"].as_str().unwrap_or_default(),
        &event["payload"],
    );
    let identity = crate::block_kinds::classify(kind, payload).map(|kind| {
        crate::block_kinds::block_identity(
            event["project_id"].as_str().unwrap_or_default(),
            seq,
            kind,
            payload,
        )
    });
    if identity.as_deref() != Some(block_id) {
        return Err(mismatch(format!("it names block {identity:?}")));
    }
    let (offset, text) = match &inline.source {
        Source::Part { .. } => (
            payload["first_offset"].as_u64().unwrap_or(0),
            payload["text"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| mismatch("it carries no inline text".to_owned()))?,
        ),
        Source::Payload { .. } => (0, serde_json::to_string_pretty(payload).unwrap_or_default()),
        Source::Task { .. } => return Err(mismatch("a task row is not an event".to_owned())),
    };
    if offset != inline.offset {
        return Err(mismatch(format!(
            "its offset is {offset}, not {}",
            inline.offset
        )));
    }
    if text.len() as u64 != inline.len || sha256_hex(&text) != inline.sha256 {
        return Err(mismatch(format!(
            "its text ({} bytes) is not the {} bytes of sha256 {} recorded",
            text.len(),
            inline.len,
            inline.sha256
        )));
    }
    Ok(text)
}

/// The text of the inline pieces `inlines` (one block's) read again: exact Event pages for the Run they name, each read
/// forward from its first seq, every part checked (MEM-3). A task row is read from the tasks route: as it is now for a
/// copy (lead ruling Q8), the row the block resolved for a page (`strict`).
fn read_inlines(
    fetch: &dyn SegmentFetch,
    block_id: &str,
    inlines: &[&InlineRef],
    strict: bool,
) -> Result<BTreeMap<u64, String>, ReaderError> {
    let mut texts = BTreeMap::new();
    let mut runs: BTreeMap<Option<String>, Vec<&InlineRef>> = BTreeMap::new();
    for inline in inlines {
        match &inline.source {
            Source::Part { run_id, .. } | Source::Payload { run_id, .. } => {
                runs.entry(run_id.clone()).or_default().push(inline);
            }
            Source::Task { run_id, task_id } => {
                let row = fetch.task_row(run_id, task_id)?;
                if strict && (row.len() as u64 != inline.len || sha256_hex(&row) != inline.sha256) {
                    return Err(ReaderError {
                        kind: ReaderErrorKind::BindingMismatch,
                        detail: format!("task {task_id}'s row changed since it was resolved"),
                    });
                }
                texts.insert(inline.offset, row);
            }
        }
    }
    for (run_id, mut refs) in runs {
        refs.sort_by_key(|r| match r.source {
            Source::Part { seq, .. } | Source::Payload { seq, .. } => seq,
            Source::Task { .. } => 0,
        });
        let seqs: Vec<u64> = refs
            .iter()
            .filter_map(|r| match r.source {
                Source::Part { seq, .. } | Source::Payload { seq, .. } => Some(seq),
                Source::Task { .. } => None,
            })
            .collect();
        let mut next = 0;
        fetch.replay(run_id.as_deref(), &seqs, &mut |event| {
            let inline = refs.get(next).ok_or_else(|| ReaderError {
                kind: ReaderErrorKind::UnexpectedResponse,
                detail: format!("event {} was not asked for", event["seq"]),
            })?;
            texts.insert(inline.offset, replayed_text(block_id, inline, event)?);
            next += 1;
            Ok(())
        })?;
        if next != refs.len() {
            return Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: format!("{} of {} parts were read again", next, refs.len()),
            });
        }
    }
    Ok(texts)
}

/// Bytes `[start, end)` of a page job's body: its cached slices as they are, its other inline pieces read again, its
/// segments by Range; no gap, no overlap, a binary segment refused.
fn read_page(fetch: &dyn SegmentFetch, job: &PageJob) -> Result<Vec<u8>, ReaderError> {
    let missing: Vec<&InlineRef> = job
        .pieces
        .iter()
        .filter_map(|p| match p {
            Piece::Inline(inline) if !job.slices.contains_key(&inline.offset) => Some(inline),
            _ => None,
        })
        .collect();
    let reread = if missing.is_empty() {
        BTreeMap::new()
    } else {
        read_inlines(fetch, &job.block_id, &missing, true)?
    };
    let (start, end) = (job.start, job.end);
    let mut out = Vec::with_capacity(usize::try_from(end - start).unwrap_or(0));
    let mut covered = start;
    for piece in &job.pieces {
        let (first, last) = (piece.offset(), piece.offset().saturating_add(piece.len()));
        let (lo, hi) = (start.max(first), end.min(last));
        if lo >= hi {
            continue;
        }
        if lo != covered {
            return Err(ReaderError {
                kind: ReaderErrorKind::UnexpectedResponse,
                detail: format!("the body's pieces do not continue at offset {covered}"),
            });
        }
        let cut = |bytes: &[u8]| -> Result<Vec<u8>, ReaderError> {
            bytes
                .get((lo - first) as usize..(hi - first) as usize)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| ReaderError {
                    kind: ReaderErrorKind::UnexpectedResponse,
                    detail: format!("the piece at offset {first} is shorter than its length"),
                })
        };
        match piece {
            Piece::Earlier { run, version, .. } => {
                out.extend(fetch.earlier(run.as_deref(), *version, &job.block_id, lo, hi)?)
            }
            Piece::Text { text, .. } => out.extend(cut(text.as_bytes())?),
            Piece::Inline(inline) => match job.slices.get(&inline.offset) {
                Some(slice) => out.extend_from_slice(slice),
                None => {
                    let text = reread.get(&inline.offset).ok_or_else(|| ReaderError {
                        kind: ReaderErrorKind::NotFound,
                        detail: format!("the part at offset {first} was not read again"),
                    })?;
                    out.extend(cut(text.as_bytes())?);
                }
            },
            Piece::Segment(segment) if !segment.text => {
                return Err(ReaderError {
                    kind: ReaderErrorKind::NotText,
                    detail: format!(
                        "segment {} is registered as binary; its bytes are not shown",
                        segment.artifact_id
                    ),
                });
            }
            Piece::Segment(segment) => {
                let bytes = fetch.range(segment, lo - first, hi - first - 1)?;
                out.extend(text_bytes(bytes, lo, &segment.artifact_id)?);
            }
        }
        covered = hi;
    }
    if covered != end {
        return Err(ReaderError {
            kind: ReaderErrorKind::UnexpectedResponse,
            detail: format!("the body's pieces end at offset {covered}, before {end}"),
        });
    }
    Ok(out)
}

impl PageReader for BodyReader {
    fn start(&mut self, request: &PageRequest) {
        if self.ready.contains_key(&request.id)
            || self.pending.contains_key(&request.id)
            || self.deferred.contains_key(&request.id)
        {
            return;
        }
        let job = match self.page_job(request) {
            Ok(job) => job,
            Err(error) => {
                self.ready.insert(request.id, Err(error));
                return;
            }
        };
        let cached = job
            .pieces
            .iter()
            .all(|p| matches!(p, Piece::Inline(inline) if job.slices.contains_key(&inline.offset)));
        if cached || self.fetch.immediate() {
            let answer = read_page(self.fetch.as_ref(), &job);
            self.ready.insert(request.id, answer);
            return;
        }
        // Not answerable from the cache: it waits for a slot at the tail of the blocks' wait list (S5AMEM-R-105).
        self.deferred.insert(request.id, request.clone());
        self.fresh.push(request.id);
    }

    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>> {
        if let Some(answer) = self.ready.remove(&id) {
            self.turns.remove(&id);
            return Some(answer);
        }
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

/// What a block's body still needs from another read-only route before its length is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Need {
    /// The evidence record of `evidence_id` in `run_id`, bound to its own candidate and to one of the artifacts the
    /// event named (by sha256): never a same-named file of another candidate (AC-012-03 C1/C2).
    Evidence {
        run_id: String,
        evidence_id: String,
        sha256s: Vec<String>,
    },
    /// The row of `task_id` in `GET /v1/runs/{run_id}/tasks`.
    Task { run_id: String, task_id: String },
    /// The lengths of a Focus block's artifact refs `(artifact_id, sha256)`, in body order: its timeline descriptor
    /// names no length, so each is probed with one Range request, the total from Content-Range (lead ruling Q3).
    Probe { refs: Vec<(String, String)> },
    /// The candidate of a historical check's test block, whose event names none (CR-060 decision 1): read by evidence
    /// id from the evidence query (`GET /v1/runs/{run_id}/evidence`), never guessed.
    Binding { run_id: String, evidence_id: String },
    /// The observation lines of a test block whose text left the ledger: from its own event, read again by seq.
    Observed,
}

/// Whose a job and its answer are (DC-T05S5A-FIX1 rule 2): the block state's generation (a new Run attached or the
/// connection renewed starts the next one), the Run read, the block and its version. An answer of an older generation
/// is dropped before it touches anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tag {
    pub(crate) generation: u64,
    pub(crate) run_id: Option<String>,
    pub(crate) block_id: String,
    pub(crate) seq: u64,
}

/// A read-only job the event loop runs off the draw thread, in the blocks' one queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Job {
    Resolve { tag: Tag, need: Need },
    Copy { tag: Tag, source: CopySource },
}

impl Job {
    pub(crate) fn tag(&self) -> &Tag {
        match self {
            Job::Resolve { tag, .. } | Job::Copy { tag, .. } => tag,
        }
    }
}

/// What a copy exports: the block's public plain text, whole, never from the display cache (DC-T05S5A-FIX1 rule 7).
/// It names the block and its pieces in offset order by reference only (DC-T05S5A-MEM MEM-4): the job reads every
/// piece when it runs. `len` is the body's length as the block's descriptor says when the copy captured its source
/// (DC-T05S5A-COPY C3): the pieces must cover it exactly and the export must hold exactly that many bytes (C4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopySource {
    pub(crate) block_id: String,
    pub(crate) pieces: Vec<Piece>,
    pub(crate) len: u64,
}

#[cfg(test)]
impl CopySource {
    /// A copy source of `block_id`'s `pieces` whose body is `len` bytes (tests).
    pub(crate) fn new(block_id: &str, pieces: Vec<Piece>, len: u64) -> Self {
        Self {
            block_id: block_id.to_owned(),
            pieces,
            len,
        }
    }
}

/// A block's one outstanding copy (DC-T05S5A-COPY C1): the version it was asked on and where it is.
#[derive(Debug, Clone)]
struct CopyRecord {
    seq: u64,
    state: CopyState,
}

#[derive(Debug, Clone)]
enum CopyState {
    /// The block needs its resolution of `seq` first: it is queued or out.
    Resolving,
    /// The source is captured (C3) and the copy waits in the wait list for a slot.
    Waiting(CopySource),
    /// Its job is out; an update can end this record while the job keeps its slot until its receipt.
    Running,
}

/// What a job brought back, with its job's tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JobDone {
    Resolved {
        tag: Tag,
        result: Result<(Vec<Piece>, Vec<String>), ReaderError>,
    },
    Copied {
        tag: Tag,
        lines: Vec<String>,
    },
}

impl Job {
    /// The answer a job gives when it panics (S5AMEM-R-104): a resolution fails as a transport failure, a copy says
    /// its export failed. Either frees its slot.
    pub(crate) fn panicked(&self) -> JobDone {
        let detail = "the block job panicked";
        match self {
            Job::Resolve { tag, .. } => JobDone::Resolved {
                tag: tag.clone(),
                result: Err(ReaderError {
                    kind: ReaderErrorKind::Transport,
                    detail: detail.to_owned(),
                }),
            },
            Job::Copy { tag, .. } => JobDone::Copied {
                tag: tag.clone(),
                lines: vec![
                    "status error".to_owned(),
                    format!("export failed: {detail}"),
                ],
            },
        }
    }
}

#[cfg(test)]
impl Job {
    /// The bytes of body text a job carries (tests).
    pub(crate) fn body_bytes(&self) -> usize {
        match self {
            Job::Resolve { .. } => 0,
            Job::Copy { source, .. } => source
                .pieces
                .iter()
                .map(|p| match p {
                    Piece::Text { text, .. } => text.len(),
                    Piece::Earlier { .. } | Piece::Inline(_) | Piece::Segment(_) => 0,
                })
                .sum(),
        }
    }

    /// The block a job is for (tests).
    pub(crate) fn block_id(&self) -> &str {
        &self.tag().block_id
    }

    /// The block version a resolution is for; a copy names none (tests).
    pub(crate) fn seq(&self) -> Option<u64> {
        match self {
            Job::Resolve { tag, .. } => Some(tag.seq),
            Job::Copy { .. } => None,
        }
    }

    /// The answer `run_job` gives a resolution job, with `result` (tests).
    pub(crate) fn resolved(
        &self,
        result: Result<(Vec<Piece>, Vec<String>), ReaderError>,
    ) -> JobDone {
        match self {
            Job::Resolve { tag, .. } => JobDone::Resolved {
                tag: tag.clone(),
                result,
            },
            Job::Copy { .. } => panic!("a copy is not resolved: {self:?}"),
        }
    }

    /// The answer `run_job` gives a copy job, with `lines` (tests).
    pub(crate) fn copied(&self, lines: Vec<String>) -> JobDone {
        match self {
            Job::Copy { tag, .. } => JobDone::Copied {
                tag: tag.clone(),
                lines,
            },
            Job::Resolve { .. } => panic!("a resolution is not a copy: {self:?}"),
        }
    }
}

/// What the blocks hold besides the list's own descriptors (tests, DC-T05S5A-FIX1 rule 3).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    /// Blocks with a fact.
    pub(crate) facts: usize,
    /// Descriptors in the bounded list.
    pub(crate) descriptors: usize,
    /// Bodies bound in the page reader, one per block version.
    pub(crate) versions: usize,
    /// Bytes held: inline text wherever it is (the facts, the reader's bindings and its cache), every loaded body,
    /// the reservations of the loads in progress and the body bytes of the queued copies.
    pub(crate) bytes: usize,
    /// The list's ledger (`BlockList::body_bytes`).
    pub(crate) ledger: usize,
}

#[derive(Debug, Clone)]
struct Fact {
    kind: BlockKind,
    run_id: Option<String>,
    seq: u64,
    /// The body's pieces by offset, references only (MEM-1); a streamed block's later part at the same offset
    /// replaces the earlier.
    pieces: BTreeMap<u64, Piece>,
    need: Option<Need>,
    /// The candidate identity of a resolved evidence block (`evidence_identity_view`); a line's outcome after [`OUTCOME`].
    identity: Vec<String>,
    /// Known only from a Focus timeline descriptor: the block's own event, once it comes, replaces it.
    provisional: bool,
    /// Every version of it so far came from a Focus descriptor, its body resolved or not: a newer descriptor is its
    /// newer version (DC-S5B12-LIFETIME L10).
    described: bool,
    /// The line shown instead of a body that was never recorded (a diff block's `diff_reason`, a historical
    /// `candidate.frozen` without the field: CR-060 decision 3). Such a block reads nothing and copies nothing.
    absent: Option<String>,
    /// How many observations a test block's event carries and how many bytes their lines take (at most
    /// [`MAX_OBSERVED_BYTES`]). The lines are in the reader's cache, counted in the ledger.
    observed: (usize, usize),
}

impl Fact {
    fn new(kind: BlockKind, run_id: Option<String>, seq: u64) -> Self {
        Self {
            kind,
            run_id,
            seq,
            pieces: BTreeMap::new(),
            need: None,
            identity: Vec::new(),
            provisional: false,
            described: false,
            absent: None,
            observed: (0, 0),
        }
    }

    fn body_len(&self) -> u64 {
        self.pieces
            .values()
            .map(|p| p.offset().saturating_add(p.len()))
            .max()
            .unwrap_or(0)
    }

    /// A body made only of objects the host registered as binary: never read; its metadata and the download
    /// action are shown instead (AC-012-02), with the identity lines.
    fn binary(&self) -> bool {
        !self.pieces.is_empty()
            && self
                .pieces
                .values()
                .all(|p| matches!(p, Piece::Segment(s) if !s.text))
    }
}

/// The Workspace's blocks: the bounded list and what each block's body is read from.
#[derive(Debug)]
pub(crate) struct Blocks {
    pub(super) layout_revision: u64,
    list: BlockList<BodyReader>,
    facts: BTreeMap<String, Fact>,
    /// A resolution that failed (evidence or task route), shown as the block's error view until a retry.
    unresolved: BTreeMap<String, LoadError>,
    /// The resolution jobs out, by block and the version each is for (a stale one may still be out beside the
    /// current one), each with its ticket.
    resolving: BTreeMap<(String, u64), Ticket>,
    /// A task row trimmed immediately after resolution waits at this byte count (S5AF3-R-100). Selection or
    /// an explicit retry clears it; released budget permits another attempt. A copy may still resolve its source.
    resolution_budget: BTreeMap<String, usize>,
    /// Result lines of the last copy of a block (receipt or refusal).
    results: BTreeMap<String, (u64, Vec<String>)>,
    /// How many of them there were: each has its number.
    pub(super) receipts: u64,
    /// Each block's one outstanding copy (DC-T05S5A-COPY C1); the wait list holds only its place.
    copies: BTreeMap<String, CopyRecord>,
    /// Jobs already out own their slots by their full identity, even after an update ends their copy record (C2).
    copy_jobs: Vec<Tag>,
    /// Reads (a resolution, a length probe or a body's pages) and copies that wait for one of the two slots, oldest
    /// first (DC-T05S5A-FIX1 rule 1).
    waiting: Vec<Wait>,
    jobs: Vec<Job>,
    notes: Vec<String>,
    /// The block state's generation: a reset starts the next one (rule 2).
    generation: u64,
    /// The one queue page reads run in; the event loop's in the product (rule 1).
    queue: BlockQueue,
    /// Reads, resolutions and copies finished so far, for `HOH_DEBUG_TUI_DRAFT` (rule 8).
    settled: u64,
    /// The selected block's page as it was laid out last (rule 4), and as the last frame painted it, once one did.
    laid: std::cell::Cell<Option<Shown>>,
    pub(super) painted: std::cell::Cell<Option<Option<Shown>>>,
    /// The rows seen of the last page that filled its room or the pane, for this fact, pane and geometry.
    stride: std::cell::Cell<Option<(PageOf, usize)>>,
    /// Only display paging may resume inside an ASCII expansion.
    continuation: Option<(u64, Offset)>,
    /// The window of the selected block follows the search's current match until a page step moves it.
    follow_match: bool,
    /// The latest notice and the block it names (FIX1-Q-NOTICE: the clamped block, or the block selected after an
    /// unrecoverable one): drawn under that block's first row until another block is selected.
    notice: Option<(String, String)>,
    /// A block a notice named since the last [`Blocks::take_reveal`]: the view scrolls to it.
    reveal: Option<String>,
    /// A notice that names no block (an unrecoverable block with no fallback, S5AF2-R-200) since the last
    /// [`Blocks::take_unplaced`]: the App pins it by the editor.
    unplaced: Option<String>,
    /// The byte each body above the 4 MiB bound asks its window from, with the version it is for (M4-T05 S5b-2, lead
    /// ruling Q1). Kept when the window's bytes are evicted, so the same window comes back; the anchor is never moved
    /// by an eviction (DC-T10-TRANSCRIPT R8).
    bases: BTreeMap<String, (u64, u64)>,
    /// Where the anchor goes once the window asked for is read.
    seeks: BTreeMap<String, Seek>,
    /// The search the user asked last, whatever it became ([`Phase`]); one over a body that is loaded whole runs in the
    /// block state instead ([`BlockAction::Search`]). The requests of one over a body above the bound go out in the two
    /// slots, one at a time.
    scan: Option<Scan>,
    /// The search request that is out. A search replaced meanwhile leaves it here: it holds its slot until it answers.
    asked: Option<Asked>,
    /// The searches asked so far: each one's number.
    searches: u64,
    /// The ticket of each block's body read (DC-S5B12-LIFETIME L1).
    reads: BTreeMap<String, Ticket>,
    /// The view each block is in: the number of the last time one was left ([`Blocks::leave`]).
    views: BTreeMap<String, u64>,
    /// The views left so far.
    left: u64,
    /// The block shown in fullscreen, its version and the window it was entered from: what Esc returns to.
    entered: Option<(String, u64, u64)>,
    /// The cells of a row and the rows of the selected block's body window as the last frame laid them out, its body
    /// read or not (L6).
    room: std::cell::Cell<Option<(usize, usize)>>,
    /// The ids of the blocks that stay known without their event ([`Blocks::hold`]).
    held: Vec<String>,
    /// The selected block at the last [`Blocks::hold`]: kept until another is selected.
    kept_anchor: Option<String>,
    /// The loads in the wait list that wait for room, not for a slot: the bytes each needs and those it could have.
    lacks: BTreeMap<String, (usize, usize)>,
    /// The version of each block whose body was asked for last: what [`Blocks::resume`] reads again.
    asked_version: BTreeMap<String, u64>,
    /// The block, at its version, whose observation lines were read and found no room.
    unplaced_lines: Option<(String, u64)>,
    /// The sha256 of each body [`Blocks::body_witness`] was asked for, by block and version: hashed once.
    #[cfg(debug_assertions)]
    hashed: std::cell::RefCell<BTreeMap<(String, u64), String>>,
}

/// Whose one read of a block is (DC-S5B12-LIFETIME L1): the block, the version and the view it was asked in, and what
/// for. The read's answer gives its slot back first; unless its ticket is current then ([`Blocks::current`]), nothing
/// else of it is used: no anchor move, no search step, no error (L2, L3).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ticket {
    block_id: String,
    seq: u64,
    view: u64,
    purpose: Purpose,
}

/// What a read of a block is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// The body shown: from this byte for a body above the bound, the whole body (0) otherwise.
    Window(u64),
    /// The search of this number: its requests, and the window around its match.
    Search(u64),
    /// The block's own resolution.
    Resolve,
}

/// An anchor move into a window of a body above the bound: to the body byte `at`, then as `back` says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seek {
    at: u64,
    back: Back,
    /// Who asked for it. One that is no longer current is undone ([`Blocks::retire`]).
    ticket: Ticket,
    /// The window and the grapheme shown before it.
    from: (u64, usize),
}

/// Where the view ends up around a seek's byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    /// The view starts at the byte's row.
    None,
    /// The rows above the byte's row (over a window's start): so many, None for a screen of them.
    Above(Option<usize>),
    /// The last screen, the byte's row the last (End).
    Ending,
    /// This many graphemes after the byte: the place kept over a renewed attachment ([`Blocks::restore`]).
    Place(usize),
}

/// What became of a search (DC-S5B12-LIFETIME L4). One that waits or runs has a read that will answer it, out or in the
/// wait list ([`Blocks::search_check`]).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// Its block's body is not known yet: a resolution, or the read of a body that is loaded whole.
    AwaitingBody,
    Running(Goal),
    /// Its match is [`Scan::current`], or there is none.
    Done,
    /// What the block says of it.
    Failed(String),
    /// The block has no text to search, and why.
    Unsearchable(String),
}

/// How a search stops. A result stays available for display and n/N until dismissed.
enum ScanEnd {
    Dismiss,
    Done(Option<u64>),
    Failed(String),
    Unsearchable(String),
}

/// What a search over a body above the bound is looking for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goal {
    First,
    After(u64),
    Before(u64),
    Last,
}

/// The search over a body above the bound (M4-T05 S5b-2, plan section 2.3): the body's stretches in offset order, a
/// sealed segment searched by the host's route ([`SegmentFetch::search`]), a run of inline pieces read page by page
/// with the query's length less one byte carried between its pages, and between two stretches that many bytes of the
/// tail and the head read once. Each match is found in exactly one of them, in increasing order. At most
/// [`MAX_SEARCH_MATCHES`] matches are kept (the lowest leave first); `n`/`N` move to the next/previous match, searching
/// on, or from the start again, as needed, and wrap at the ends.
#[derive(Debug)]
struct Scan {
    /// Its block, version and view, with its number ([`Purpose::Search`]).
    ticket: Ticket,
    query: String,
    phase: Phase,
    /// The number of block actions below this scan when it started. A window eviction must
    /// not remove Search, and continuing a scan must not raise it above a later Fullscreen.
    layer: Option<usize>,
    /// The matches known, in increasing order.
    known: Vec<u64>,
    /// Every match that starts in `from..to` is in `known`.
    from: u64,
    to: u64,
    /// The bytes from `to` on that the last page of an inline run already gave (less than the query's length).
    carry: Vec<u8>,
    /// The host's cursor in the segment that starts at this byte, while its search goes on.
    cursor: Option<(u64, String)>,
    current: Option<u64>,
    /// A request is wanted: it waits for a slot or is out.
    asked: bool,
}

/// What a search over a body above the bound asks next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Nothing: every match is known from `from` on.
    End,
    /// The body's bytes `offset..offset + len`, searched here behind the carried ones: every match that starts before
    /// `upto` is known then, and the bytes from there on are carried into the next page with `carry`.
    Page {
        offset: u64,
        len: u64,
        upto: u64,
        carry: bool,
    },
    /// The next page of the host's search of `segment`, whose own matches all start before `edge`.
    Host { segment: BodySegment, edge: u64 },
}

/// The search request that is out: whose it is, what it asks, and the host's answer to come (a page's comes from the
/// list, [`BlockList::take_scanned`]).
#[derive(Debug)]
struct Asked {
    ticket: Ticket,
    step: Step,
    host: Option<Receiver<Result<ArtifactSearchPage, ReaderError>>>,
    /// Its bytes were given up for a committed event ([`Blocks::yield_bodies`]): its answer is dropped and the search
    /// asks again.
    given_up: bool,
}

impl Scan {
    fn new(ticket: Ticket, query: &str) -> Self {
        Self {
            ticket,
            query: query.to_owned(),
            phase: Phase::AwaitingBody,
            layer: None,
            known: Vec::new(),
            from: 0,
            to: 0,
            carry: Vec::new(),
            cursor: None,
            current: None,
            asked: false,
        }
    }

    /// Searches the body from its start again toward `goal` (the matches before the kept ones were dropped).
    fn restart(&mut self, goal: Goal) {
        self.forget();
        self.phase = Phase::Running(goal);
    }

    /// Keeps nothing it read: it goes on from the body's start, toward the same goal and from the same match.
    fn forget(&mut self) {
        self.known = Vec::new();
        self.from = 0;
        self.to = 0;
        self.carry = Vec::new();
        self.cursor = None;
    }

    /// The bytes it keeps of what it read (DC-S5B12-LIFETIME L8): the matches, the carried bytes and the cursor.
    fn held(&self) -> usize {
        self.known.capacity() * std::mem::size_of::<u64>()
            + self.carry.capacity()
            + self.cursor.as_ref().map_or(0, |(_, c)| c.capacity())
    }

    /// The first match kept after the byte `at`.
    fn after(&self, at: u64) -> Option<u64> {
        let next = self.known.partition_point(|known| *known <= at);
        self.known.get(next).copied()
    }

    /// The last match kept before the byte `at`.
    fn before(&self, at: u64) -> Option<u64> {
        let next = self.known.partition_point(|known| *known < at);
        next.checked_sub(1).map(|i| self.known[i])
    }

    /// What is asked next of the body `pieces` (its references by offset) of `len` bytes.
    fn step(&self, pieces: &BTreeMap<u64, Piece>, len: u64) -> Result<Step, String> {
        if self.to >= len {
            return Ok(Step::End);
        }
        let gap = || format!("the body's pieces do not continue at offset {}", self.to);
        let end_of = |piece: &Piece| piece.offset().saturating_add(piece.len());
        let (_, first) = pieces
            .range(..=self.to)
            .next_back()
            .filter(|(_, piece)| end_of(piece) > self.to)
            .ok_or_else(gap)?;
        let overlap = (self.query.len() as u64).saturating_sub(1);
        // The stretch `to` is in: one segment, or the inline pieces that follow each other from there.
        let (start, mut end) = (first.offset(), end_of(first));
        if !matches!(first, Piece::Segment(_)) {
            for (offset, piece) in pieces.range(start + 1..) {
                if *offset != end || matches!(piece, Piece::Segment(_)) {
                    break;
                }
                end = end_of(piece);
            }
        }
        // A match that starts from here on goes over the stretch's end.
        let edge = end.saturating_sub(overlap).max(start);
        if self.to >= edge {
            if end >= len {
                return Ok(Step::End);
            }
            return Ok(Step::Page {
                offset: self.to,
                len: end.saturating_add(overlap).min(len) - self.to,
                upto: end,
                carry: false,
            });
        }
        if let Piece::Segment(segment) = first {
            return Ok(Step::Host {
                segment: segment.clone(),
                edge,
            });
        }
        let offset = self.to + self.carry.len() as u64;
        let read = end.min(offset + MAX_PAGE_BYTES as u64);
        Ok(Step::Page {
            offset,
            len: read - offset,
            upto: read - overlap.min(read - self.to),
            carry: read < end,
        })
    }

    /// Keeps one more match, higher than every one kept; the lowest leaves above the bound.
    fn keep(&mut self, at: u64) {
        self.known.push(at);
        if self.known.len() > MAX_SEARCH_MATCHES {
            self.from = self.known.remove(0) + 1;
        }
    }

    /// Whether one more match would push out what the search needs next: the goal is met, as many matches as are kept
    /// are known, and no more than half of them come before the one it is met by.
    fn full(&self) -> bool {
        if self.known.len() < MAX_SEARCH_MATCHES {
            return false;
        }
        let met = match self.phase {
            Phase::Running(Goal::First) => self.known.first().copied().filter(|_| self.from == 0),
            Phase::Running(Goal::After(at)) => self.after(at),
            Phase::Running(Goal::Before(at)) => {
                self.known.binary_search(&at).ok().map(|i| self.known[i])
            }
            _ => None,
        };
        met.is_some_and(|met| {
            self.known.partition_point(|known| *known < met) <= MAX_SEARCH_MATCHES / 2
        })
    }

    /// A page answered: its matches, with the carried bytes before it, are kept. One it has no room for yet
    /// ([`Scan::full`]) is where the search goes on from later. The page is searched where it is: the bytes carried and
    /// as many of its first ones as a match begun in them reaches are all that is put together (L8: no second page).
    fn take_page(&mut self, bytes: &[u8], upto: u64, carry: bool) {
        let carried = std::mem::take(&mut self.carry);
        let query = self.query.clone();
        let reach = bytes.len().min(query.len().saturating_sub(1));
        let edge = [carried.as_slice(), &bytes[..reach]].concat();
        let origin = self.to;
        let inner = origin + carried.len() as u64;
        let finder = memchr::memmem::Finder::new(query.as_bytes());
        // Those begun in the carried bytes, then the page's own; each may overlap the one before it.
        for (hay, base, end) in [
            (edge.as_slice(), origin, carried.len()),
            (bytes, inner, bytes.len()),
        ] {
            let mut i = 0;
            while let Some(p) = hay.get(i..).and_then(|rest| finder.find(rest)) {
                if i + p >= end {
                    break;
                }
                let at = base + (i + p) as u64;
                if self.full() {
                    self.to = at;
                    return;
                }
                self.keep(at);
                i += p + 1;
            }
        }
        self.to = upto;
        if carry {
            let from = (upto - origin) as usize;
            self.carry = match from.checked_sub(carried.len()) {
                Some(from) => bytes[from..].to_vec(),
                None => [&carried[from..], bytes].concat(),
            };
        }
    }

    /// The host answered one page of its search of the segment at `start`: its matches are kept at their place in the
    /// body, and the search goes on with its cursor, or past the segment's last possible match (`edge`).
    fn take_host(
        &mut self,
        start: u64,
        edge: u64,
        page: ArtifactSearchPage,
    ) -> Result<(), ReaderError> {
        for found in &page.items {
            let at = start.saturating_add(found.byte_offset);
            if found.length != self.query.len() as u64 || at < self.to || at >= edge {
                return Err(unexpected(format!(
                    "search match at {at} is not one of its segment"
                )));
            }
            self.keep(at);
            self.to = at + 1;
        }
        let next = page
            .next_cursor
            .filter(|_| self.to < edge)
            .map(|cursor| (start, cursor));
        if next.is_some() && next == self.cursor {
            return Err(unexpected("search cursor did not advance".to_owned()));
        }
        if next.is_none() {
            self.to = edge;
        }
        self.cursor = next;
        Ok(())
    }
}

/// An answer that is not what was asked.
fn unexpected(detail: String) -> ReaderError {
    ReaderError {
        kind: ReaderErrorKind::UnexpectedResponse,
        detail,
    }
}

/// What waits in the one wait list (S5AMEM-R-105): a body's load (its resolution, else its first page), a copy, or a
/// page the cache cannot answer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Wait {
    Load(String),
    Copy(String),
    Page(RequestId),
    /// The next request of the search over a body above the bound.
    Scan,
}

/// The objects a Focus descriptor names: each artifact with its sha256.
fn described_refs(descriptor: &hoh_core::persistence::BlockDescriptor) -> Vec<(String, String)> {
    descriptor
        .refs
        .iter()
        .filter(|r| r.ref_type == "artifact")
        .filter_map(|r| Some((r.id.clone(), r.sha256.clone()?)))
        .collect()
}

/// The most bytes a search keeps of what it read, and one answer of the host's search with `host` (L8).
fn kept_bytes(host: bool) -> usize {
    SEARCH_KEPT_BYTES + if host { SEARCH_ANSWER_BYTES } else { 0 }
}

/// The bytes a body or its lines lack while the 4 MiB have no room for them.
fn no_room(needed: usize, free: usize) -> String {
    format!("需要 {needed} 字节，可用 {free} 字节；有空间后自动读取")
}

/// What became of an attempt to load a body from its cached inline text.
enum Whole {
    /// Its pieces are not all cached inline text.
    NotCached,
    Loaded,
    /// The bound has no room for it now (S5AMEM-R-106): the bytes it needs and those it could have.
    NoRoom(usize, usize),
}

impl Default for Blocks {
    fn default() -> Self {
        Self::new(Arc::new(NoHost))
    }
}

/// A block anchor counts original graphemes. Within one expansion keep
/// the extra ASCII position privately, never in a copy/search offset.
/// Row starts and painted text are derived by the very same scan.
fn scan_rows(
    body: &str,
    width: usize,
    start: Offset,
    mut write: impl FnMut(usize, Offset, &str) -> bool,
) -> Offset {
    use unicode_segmentation::UnicodeSegmentation as _;
    let width = width.max(1);
    let (mut row, mut x) = (0, 0);
    let mut next = start;
    for g in body.graphemes(true) {
        let at = next.at;
        if g == "\n" || g == "\r\n" {
            next = Offset {
                at: at + 1,
                inside: 0,
            };
            row += 1;
            x = 0;
            if !write(row, next, "") {
                break;
            }
            continue;
        }
        let mut push = |text: &str, n: usize, inside: usize| {
            if x + n > width {
                row += 1;
                x = 0;
            }
            next = Offset { at, inside };
            if !write(row, next, text) {
                return false;
            }
            x += n;
            true
        };
        let skip = if at == start.at { start.inside } else { 0 };
        let complete = if g.chars().any(|c| c.is_ascii_control()) {
            let escaped = crate::tui::fold::visible(g);
            let columns = super::text_width(&escaped);
            if columns <= width {
                push(&escaped, columns, 0)
            } else {
                // fold::visible escapes C0 and DEL into printable ASCII.
                (skip..escaped.len()).all(|i| {
                    let part = &escaped[i..i + 1];
                    push(part, super::cells(part), i)
                })
            }
        } else {
            canvas::pieces(g, width, skip, &mut push)
        };
        if !complete {
            break;
        }
        next = Offset {
            at: at + 1,
            inside: 0,
        };
    }
    next
}

fn page_rows(body: &str, start: Offset, width: usize, rows: usize) -> (Vec<String>, Offset) {
    let mut out = Vec::new();
    if rows > 0 {
        out.push(String::new());
    }
    let next = scan_rows(body, width, start, |row, _, text| {
        if row >= rows {
            return false;
        }
        if row == out.len() {
            out.push(String::new());
        }
        out[row].push_str(text);
        true
    });
    (out, next)
}

#[cfg(test)]
thread_local! {
    /// The most row starts one page step held at once (DC-T05S5A-MEM MEM-7).
    static ROW_STARTS_KEPT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn note_row_starts(n: usize) {
    #[cfg(test)]
    ROW_STARTS_KEPT.with(|cell| cell.set(cell.get().max(n)));
    #[cfg(not(test))]
    let _ = n;
}

/// The most row starts a page step held at once since [`reset_row_starts_kept`] (tests).
#[cfg(test)]
pub(crate) fn row_starts_kept() -> usize {
    ROW_STARTS_KEPT.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_row_starts_kept() {
    ROW_STARTS_KEPT.with(|cell| cell.set(0));
}

/// Retain at most one page of row starts, also for very large blocks (MEM-7).
fn row_window(body: &str, width: usize, upto: Offset, keep: usize) -> (VecDeque<Offset>, Offset) {
    let mut window = VecDeque::from([Offset::default()]);
    let mut last = Offset::default();
    let mut previous = 0;
    scan_rows(body, width, Offset::default(), |row, start, _| {
        if row != previous {
            previous = row;
            last = start;
            if start <= upto {
                if window.len() == keep.max(1) {
                    window.pop_front();
                }
                window.push_back(start);
            }
        }
        true
    });
    note_row_starts(window.len() + 1);
    (window, last)
}

/// What a page's rows were seen of: the fact's seq, whether fullscreen, and the geometry.
type PageOf = (u64, bool, (usize, usize));

/// The page of the selected open block's body as a pane laid it out, cut to the rows that a frame painted (V9).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Shown {
    seq: u64,
    version: (u64, u64),
    /// Rows of the page above the window, in it and below it, and of the block after the page.
    above: usize,
    rows: usize,
    below: usize,
    after: usize,
    ends: bool,
}

impl Shown {
    pub(super) fn ended(&self) -> bool {
        self.ends && self.rows > 0 && self.below == 0
    }
}

/// The geometry a block's body rows are laid out in: the cells of a row and the rows its window may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Room {
    pub(crate) width: usize,
    pub(crate) rows: usize,
}

fn notice_line(notice: &Notice) -> String {
    match notice {
        Notice::AnchorClamped {
            block_id,
            requested,
            clamped,
        } => format!(
            "提示：块 {} 的位置 {requested} 超出正文，已钳到最后字素 {clamped}",
            crate::tui::fold::visible(block_id)
        ),
        Notice::AnchorUnrecoverable {
            lost_block_id,
            fallback_block_id,
            ..
        } => format!(
            "提示：块 {} 已不可恢复（对象已回收），已选 {}",
            crate::tui::fold::visible(lost_block_id),
            fallback_block_id
                .as_deref()
                .map_or_else(|| "无".to_owned(), crate::tui::fold::visible)
        ),
    }
}

impl Blocks {
    pub(crate) fn new(fetch: Arc<dyn SegmentFetch>) -> Self {
        Self::fresh(fetch, BlockQueue::new(), 0, 0)
    }

    fn fresh(
        fetch: Arc<dyn SegmentFetch>,
        queue: BlockQueue,
        generation: u64,
        settled: u64,
    ) -> Self {
        Self {
            list: BlockList::new(BodyReader::new(fetch, queue.clone(), generation)),
            facts: BTreeMap::new(),
            unresolved: BTreeMap::new(),
            resolving: BTreeMap::new(),
            resolution_budget: BTreeMap::new(),
            results: BTreeMap::new(),
            receipts: 0,
            copies: BTreeMap::new(),
            copy_jobs: Vec::new(),
            waiting: Vec::new(),
            jobs: Vec::new(),
            notes: Vec::new(),
            generation,
            layout_revision: 0,
            queue,
            settled,
            laid: std::cell::Cell::new(None),
            painted: std::cell::Cell::new(None),
            stride: std::cell::Cell::new(None),
            continuation: None,
            follow_match: false,
            notice: None,
            reveal: None,
            unplaced: None,
            bases: BTreeMap::new(),
            seeks: BTreeMap::new(),
            scan: None,
            asked: None,
            searches: 0,
            reads: BTreeMap::new(),
            views: BTreeMap::new(),
            left: 0,
            entered: None,
            room: std::cell::Cell::new(None),
            held: Vec::new(),
            kept_anchor: None,
            lacks: BTreeMap::new(),
            asked_version: BTreeMap::new(),
            unplaced_lines: None,
            #[cfg(debug_assertions)]
            hashed: std::cell::RefCell::default(),
        }
    }

    /// The blocks among `ids` and the selected one stay known until the next call: neither the events that leave the
    /// window nor its bound take them, nor a renewed connection those of `ids` ([`App::hold_texts`]). One kept no
    /// longer is returned: it leaves unless something shows it.
    pub(super) fn hold(&mut self, ids: Vec<String>) -> Vec<String> {
        let anchor = self.anchored();
        let before = std::mem::replace(&mut self.held, ids).into_iter();
        let mut before: Vec<_> = before
            .chain(std::mem::replace(&mut self.kept_anchor, anchor))
            .collect();
        before.retain(|id| !self.keeps(id));
        before
    }

    /// `id` is held until the next [`Self::hold`], which decides again.
    pub(super) fn keep(&mut self, id: String) {
        if !self.held.contains(&id) {
            self.held.push(id);
        }
    }

    fn keeps(&self, id: &str) -> bool {
        self.held.iter().any(|held| held == id) || self.anchor().is_some_and(|a| a.block_id == id)
    }

    /// The versions of the held blocks that are known, each with its id.
    fn held_versions(&self) -> impl Iterator<Item = (&str, i64)> {
        let known = self.held.iter().map(String::as_str);
        known.filter_map(|id| Some((id, self.version(id)? as i64)))
    }

    /// The held blocks known from an event of `run` after `seq`.
    pub(super) fn held_after(&self, run: Option<&str>, seq: i64) -> Vec<String> {
        let after = self.held_versions().filter(|(id, version)| {
            *version > seq
                && self
                    .facts
                    .get(*id)
                    .is_some_and(|f| f.run_id.as_deref() == run)
        });
        after.map(|(id, _)| id.to_owned()).collect()
    }

    /// The versions of the blocks that are kept, the held ones and the selected one, each with its id.
    fn kept_versions(&self) -> impl Iterator<Item = (&str, i64)> {
        let anchor = self.anchor().map(|a| a.block_id.as_str());
        let anchor = anchor.filter(|id| !self.held.iter().any(|held| held == id));
        let anchor = anchor.and_then(|id| Some((id, self.version(id)? as i64)));
        self.held_versions().chain(anchor)
    }

    /// How many kept blocks are known without an event or a row that counts for them.
    pub(super) fn kept_without(&self, counted: impl Fn(&str, i64) -> bool) -> usize {
        self.kept_versions()
            .filter(|(id, seq)| !counted(id, *seq))
            .count()
    }

    /// How many kept blocks are known from the event at `seq` and count for themselves once it left.
    pub(super) fn kept_at(&self, seq: i64, counted: impl Fn(&str) -> bool) -> usize {
        self.kept_versions()
            .filter(|(id, version)| *version == seq && !counted(id))
            .count()
    }

    /// What the selected open block's own read lacks of the 4 MiB, once nothing in the list can give way for it any
    /// more (T07S5B-R-400): the block and the bytes. None while a slot or another body's read is what it waits for.
    pub(super) fn asks(&self) -> Option<(String, usize)> {
        let id = self.anchored().filter(|id| self.shown(id))?;
        let loading =
            |id: &String| matches!(self.list.body_load(id), Some(BodyLoad::Loading { .. }));
        if self
            .reads
            .keys()
            .any(|other| *other != id && loading(other))
        {
            return None;
        }
        if self.waits(&id) {
            let (needed, free) = self.lacks.get(&id)?;
            return Some((id, needed - free));
        }
        let (needed, free) = self.lines_lack(&id).filter(|_| !self.reading(&id))?;
        Some((id, needed.saturating_sub(free)))
    }

    /// The bytes of the observation lines of the selected `block_id` that found no room when they were read, and those
    /// free.
    fn lines_lack(&self, block_id: &str) -> Option<(usize, usize)> {
        let fact = self.facts.get(block_id)?;
        let (id, seq) = self.unplaced_lines.as_ref()?;
        let waits = id == block_id && *seq == fact.seq && self.unobserved(block_id);
        (waits && self.anchored().as_deref() == Some(block_id))
            .then(|| (fact.observed.1, self.free()))
    }

    fn free(&self) -> usize {
        self.list.allowance().saturating_sub(self.list.body_bytes())
    }

    /// The transcript made the room `block_id` asked for ([`Self::asks`]): it is read now.
    pub(super) fn read_now(&mut self, block_id: &str) {
        if self.lines_lack(block_id).is_some() && !self.waits(block_id) {
            self.unplaced_lines = None;
            self.observe_again(block_id);
        }
        self.load(block_id);
        self.serve();
        self.checked();
    }

    /// The selected block is open and the bytes of the version it showed were taken: it is read again, no key is
    /// needed.
    fn resume(&mut self) -> bool {
        let Some(id) = self.anchored().filter(|id| self.shown(id)) else {
            return false;
        };
        let searched = self
            .scan
            .as_ref()
            .is_some_and(|s| s.ticket.block_id == id && matches!(s.phase, Phase::Running(_)));
        let taken = self.list.body_load(&id) == Some(BodyLoad::Idle)
            && self.facts.get(&id).is_some_and(|f| {
                matches!(f.need, None | Some(Need::Task { .. }))
                    && self.asked_version.get(&id) == Some(&f.seq)
            });
        if !taken
            || searched
            || self.waits(&id)
            || self.error(&id).is_some()
            || !self.wants_load(&id)
        {
            return false;
        }
        self.waiting.push(Wait::Load(id));
        true
    }

    /// Whether the list has room for `incoming` more blocks. The transcript is the owner of its bound: it makes the
    /// room, so that the list never drops a block of its own.
    pub(super) fn has_room(&self, incoming: usize) -> bool {
        self.list.descriptor_count() + incoming <= crate::block_action::MAX_CACHED_DESCRIPTORS
    }

    /// Forget what is neither among `shown` nor kept.
    pub(super) fn forget_unless(&mut self, shown: &std::collections::BTreeSet<String>) {
        let blocks = self.list.state().descriptors().iter();
        let gone = blocks.filter(|d| !shown.contains(d.block_id.as_str()));
        let gone: Vec<_> = gone.map(|d| d.block_id.clone()).collect();
        self.forget(&gone);
    }

    /// `block_id` as the list keeps it, when it is known.
    pub(super) fn known(&self, block_id: &str) -> Option<&str> {
        let (id, _) = self.facts.get_key_value(block_id)?;
        self.knows(id).then_some(id)
    }

    /// Segments are read through `fetch` from now on (the event loop gives the connected host's).
    pub(crate) fn set_fetch(&mut self, fetch: Arc<dyn SegmentFetch>) {
        self.list.reader_mut().fetch = fetch;
    }

    /// Page reads run in `queue` from now on: the event loop's one queue (rule 1).
    pub(crate) fn set_queue(&mut self, queue: BlockQueue) {
        self.list.reader_mut().queue = queue.clone();
        self.queue = queue;
    }

    /// Another Run attached, or the connection renewed (DC-T05S5A-FIX1 rule 2): the block state starts again (list,
    /// facts, cached text, selection, expansion, fullscreen, search, waiting and queued jobs, outstanding copies), the
    /// queue drops the queued jobs of the older generation, and an answer of that generation is dropped when it comes.
    /// The fetch and the queue stay.
    pub(crate) fn reset(&mut self) {
        let generation = self.generation + 1;
        self.queue.drop_older(generation);
        let fetch = self.list.reader().fetch.clone();
        let held = std::mem::take(&mut self.held);
        let facts = held.iter().filter_map(|id| self.facts.remove_entry(id));
        let facts: Vec<_> = facts.collect();
        let receipts = self.receipts;
        *self = Self::fresh(fetch, self.queue.clone(), generation, self.settled);
        (self.held, self.receipts) = (held, receipts);
        // References only, of an event that never changes; the event itself replaces them when the window has it.
        for (block_id, mut fact) in facts {
            fact.provisional = true;
            self.list.upsert(
                BlockDescriptor {
                    block_id: block_id.clone(),
                    kind: fact.kind,
                    run_id: fact.run_id.clone(),
                    seq: fact.seq,
                },
                usize::try_from(fact.body_len()).unwrap_or(usize::MAX),
            );
            self.facts.insert(block_id, fact);
        }
    }

    /// Reads, resolutions and copies finished so far (`HOH_DEBUG_TUI_DRAFT`, rule 8).
    #[cfg(debug_assertions)]
    pub(crate) fn settled(&self) -> u64 {
        self.settled
    }

    /// The selected block's read as one word for `HOH_DEBUG_TUI_DRAFT` (rule 8): `failed`, `waiting`, `resolving`,
    /// `loading`, `loaded` (a binary body is loaded once resolved: nothing of it is read), `idle`, or empty when no
    /// block is selected.
    #[cfg(debug_assertions)]
    pub(crate) fn load_word(&self) -> &'static str {
        let Some(id) = self.anchored() else {
            return "";
        };
        let fact = self.facts.get(&id);
        if self.error(&id).is_some() {
            "failed"
        } else if self.waits(&id) {
            "waiting"
        } else if self.resolves(&id) || fact.is_some_and(|f| f.need.is_some()) {
            "resolving"
        } else if fact.is_some_and(Fact::binary) {
            "loaded"
        } else {
            match self.list.body_load(&id) {
                Some(BodyLoad::Loaded) => "loaded",
                Some(BodyLoad::Loading { .. }) => "loading",
                _ => "idle",
            }
        }
    }

    /// The selected block's body as it is held whole: its version, its length and its sha256; None while none is held.
    /// What was loaded is what the client has, not the length its event declares (T10S4A-R-109). Only
    /// `HOH_DEBUG_TUI_DRAFT` asks for it.
    #[cfg(debug_assertions)]
    fn body_witness(&self) -> Option<(u64, usize, String)> {
        let id = self.anchored()?;
        let body = self.list.state().loaded_body(&id)?;
        let seq = self.version(&id)?;
        let mut hashed = self.hashed.borrow_mut();
        let sha256 = hashed.entry((id, seq)).or_insert_with(|| sha256_hex(body));
        Some((seq, body.len(), sha256.clone()))
    }

    fn waits(&self, block_id: &str) -> bool {
        self.waiting
            .iter()
            .any(|w| matches!(w, Wait::Load(id) if id == block_id))
    }

    /// Whether the resolution of `block_id`'s current version is out.
    fn resolves(&self, block_id: &str) -> bool {
        self.facts
            .get(block_id)
            .is_some_and(|f| self.resolving.contains_key(&(block_id.to_owned(), f.seq)))
    }

    /// The view `block_id` is in.
    fn view(&self, block_id: &str) -> u64 {
        self.views.get(block_id).copied().unwrap_or(0)
    }

    /// The ticket of a read of `block_id` asked now (L1).
    fn ticket(&self, block_id: &str, purpose: Purpose) -> Ticket {
        Ticket {
            block_id: block_id.to_owned(),
            seq: self.facts.get(block_id).map_or(0, |f| f.seq),
            view: self.view(block_id),
            purpose,
        }
    }

    /// The one rule of DC-S5B12-LIFETIME (L2): whether what `ticket` was taken for is still wanted. Its block is at
    /// the ticket's version and in the ticket's view, and the window, the search or the resolution it names is the
    /// block's present one.
    fn current(&self, ticket: &Ticket) -> bool {
        let id = ticket.block_id.as_str();
        self.facts.get(id).is_some_and(|fact| {
            fact.seq == ticket.seq
                && self.view(id) == ticket.view
                && match ticket.purpose {
                    Purpose::Window(base) => self.base(id) == base,
                    Purpose::Search(_) => self
                        .scan
                        .as_ref()
                        .is_some_and(|s| s.ticket.purpose == ticket.purpose),
                    Purpose::Resolve => fact.need.is_some(),
                }
        })
    }

    /// The view of `block_id` is left (Esc, a fold, a newer version, a filter: L1): what was asked in it is retired.
    fn leave(&mut self, block_id: &str, returning: Option<ActionLayer>) {
        self.left += 1;
        self.views.insert(block_id.to_owned(), self.left);
        self.retire(block_id);
        if let Some(layer) = returning {
            self.return_from(block_id, layer);
        }
        let view = self.view(block_id);
        let version = self.version(block_id);
        if let Some(scan) = self.scan.as_mut().filter(|s| s.ticket.block_id == block_id) {
            if version != Some(scan.ticket.seq) {
                // A newer version owns the block. Never reload the old one.
                self.scan = None;
                self.charge();
            } else if scan.phase == Phase::Done {
                scan.ticket.view = view;
            } else {
                let ran = scan.layer.is_some();
                self.end_scan(ScanEnd::Dismiss);
                if ran {
                    return;
                }
            }
        }
        // A return without a departing scan still restores the parent window.
        if returning.is_some() && self.shown(block_id) && self.big(block_id) {
            self.load(block_id);
        }
    }

    /// Undo an obsolete seek before loading at its original base. The read itself
    /// keeps its slot until it answers ([`Blocks::poll`]).
    fn retire(&mut self, block_id: &str) {
        let version = self.facts.get(block_id).map(|f| f.seq);
        if let Some(seek) = self.seeks.get(block_id)
            && !self.current(&seek.ticket)
            && let Some(seek) = self.seeks.remove(block_id)
            && version == Some(seek.ticket.seq)
        {
            let (base, grapheme) = seek.from;
            self.bases
                .insert(block_id.to_owned(), (seek.ticket.seq, base));
            if self.anchor().is_some_and(|a| a.block_id == block_id) {
                self.act(BlockAction::SetGraphemeOffset(grapheme));
            }
        }
    }

    /// Whether the search asked last waits for the body of `block_id`.
    fn awaits(&self, block_id: &str) -> bool {
        self.scan
            .as_ref()
            .is_some_and(|s| s.ticket.block_id == block_id && s.phase == Phase::AwaitingBody)
    }

    /// Whether what `block_id` needs is out or in the wait list: its resolution or its body.
    pub(super) fn reading(&self, block_id: &str) -> bool {
        self.waits(block_id)
            || self.resolves(block_id)
            || matches!(
                self.list.body_load(block_id),
                Some(BodyLoad::Loading { .. })
            )
    }

    /// Whether `block_id` is open: expanded or in fullscreen.
    fn shown(&self, block_id: &str) -> bool {
        self.is_expanded(block_id) || self.fullscreen() == Some(block_id)
    }

    /// Whether the observation lines of the test block `block_id` left the ledger.
    fn unobserved(&self, block_id: &str) -> bool {
        self.facts.get(block_id).is_some_and(|fact| {
            fact.observed.0 > 0
                && !self
                    .list
                    .reader()
                    .cached
                    .get(block_id)
                    .is_some_and(|(seq, _)| *seq == fact.seq)
        })
    }

    fn tag(&self, block_id: &str, fact: &Fact) -> Tag {
        Tag {
            generation: self.generation,
            run_id: fact.run_id.clone(),
            block_id: block_id.to_owned(),
            seq: fact.seq,
        }
    }

    /// The block's cached inline text counts in the list's ledger beside its body (MEM-1).
    fn retain(&mut self, block_id: &str) {
        let Some(seq) = self.facts.get(block_id).map(|f| f.seq) else {
            return;
        };
        let bytes = self.list.reader().cached_bytes(block_id);
        self.list.set_retained(block_id, seq, bytes);
    }

    /// Whatever the blocks keep for a descriptor the list dropped at the descriptor bound leaves with it. A job out for
    /// it still counts in flight until its answer comes (and is dropped); a page of it still waiting is answered at
    /// once when the wait list reaches it.
    fn forget_dropped(&mut self) {
        for id in self.list.take_dropped() {
            self.facts.remove(&id);
            self.unresolved.remove(&id);
            self.resolution_budget.remove(&id);
            self.lacks.remove(&id);
            self.asked_version.remove(&id);
            self.results.remove(&id);
            // Its copy ends with it, silently (no block is left to say it in); a job out keeps its slot until its
            // receipt (C5).
            self.copies.remove(&id);
            self.waiting
                .retain(|w| !matches!(w, Wait::Load(x) | Wait::Copy(x) if *x == id));
            self.bases.remove(&id);
            self.seeks.remove(&id);
            self.reads.remove(&id);
            self.views.remove(&id);
            if self
                .entered
                .as_ref()
                .is_some_and(|(shown, ..)| *shown == id)
            {
                self.entered = None;
            }
            if self.scan.as_ref().is_some_and(|s| s.ticket.block_id == id) {
                self.scan = None;
            }
            if self.notice.as_ref().is_some_and(|(named, _)| *named == id) {
                self.notice = None;
            }
            let reader = self.list.reader_mut();
            reader.bodies.remove(&id);
            reader.cached.remove(&id);
        }
        self.charge();
    }

    /// The blocks whose bytes the list dropped (MEM-2): their cached text goes too, and a task row neither cached nor
    /// loaded is resolved again on its next open (lead ruling Q8). Their descriptors, facts and references stay.
    fn release(&mut self) {
        for id in self.list.take_released() {
            self.list.reader_mut().cached.remove(&id);
            self.restore_task(&id);
        }
    }

    /// A task block whose row text is neither cached nor loaded needs its row again (lead ruling Q8).
    fn restore_task(&mut self, block_id: &str) {
        let loaded = matches!(self.list.body_load(block_id), Some(BodyLoad::Loaded));
        let reader = self.list.reader();
        let Some(fact) = self.facts.get_mut(block_id) else {
            return;
        };
        let task = fact.pieces.values().find_map(|p| match p {
            Piece::Inline(InlineRef {
                offset,
                source: Source::Task { run_id, task_id },
                ..
            }) => Some((*offset, run_id.clone(), task_id.clone())),
            _ => None,
        });
        let Some((offset, run_id, task_id)) = task else {
            return;
        };
        let cached = reader
            .cached
            .get(block_id)
            .is_some_and(|(seq, texts)| *seq == fact.seq && texts.contains_key(&offset));
        if !loaded && !cached {
            fact.pieces.clear();
            fact.need = Some(Need::Task { run_id, task_id });
        }
    }

    /// After a call into the list: what it released or dropped, and the pages it registered, which go to the tail of
    /// the wait list (S5AMEM-R-105).
    fn after_list(&mut self) {
        self.release();
        self.forget_dropped();
        let fresh = self.list.reader_mut().take_fresh();
        self.waiting.extend(fresh.into_iter().map(Wait::Page));
    }

    /// MEM-2: the ledger back within 4 MiB after the blocks kept more. Other blocks lose their bytes first, in S2's
    /// eviction order (the list's trim); then the anchor's cached pieces go, the highest offset first. A load in
    /// progress keeps its pieces (they are pinned) and the anchor's loaded body stays (it is within the bound).
    fn trim(&mut self) {
        self.list.trim();
        self.after_list();
        if self.list.body_bytes() <= self.list.allowance() {
            return;
        }
        let Some(id) = self.anchor().map(|a| a.block_id.clone()) else {
            return;
        };
        if matches!(self.list.body_load(&id), Some(BodyLoad::Loading { .. })) {
            return;
        }
        // The anchor's window of a body above the bound leaves last: its bytes only, never the anchor (R8).
        if self.list.release_window(&id) {
            self.after_list();
            if self.list.body_bytes() <= self.list.allowance() {
                return;
            }
        }
        while self.list.body_bytes() > self.list.allowance() {
            let reader = self.list.reader_mut();
            let Some((_, texts)) = reader.cached.get_mut(&id) else {
                break;
            };
            let left = texts.pop_last().is_some();
            if texts.is_empty() {
                // What left whole is not there any more: a check's lines are told and read again ([`Self::unobserved`]).
                reader.cached.remove(&id);
            }
            if !left {
                break;
            }
            self.retain(&id);
        }
        self.restore_task(&id);
        self.forget_search(self.list.body_bytes().saturating_sub(self.list.allowance()));
    }

    /// The bytes the search keeps, and those its answer may bring while a request of it is out: its part of the ledger
    /// beside its pages (DC-S5B12-LIFETIME L8).
    fn search_bytes(&self) -> usize {
        match &self.asked {
            Some(asked) if !asked.given_up => kept_bytes(asked.host.is_some()),
            _ => self.scan.as_ref().map_or(0, Scan::held),
        }
    }

    fn charge(&mut self) {
        let kept = self.search_bytes();
        self.list.set_search(kept);
    }

    /// What the search keeps leaves for `needed` bytes of a body when that is enough: it goes on from the body's start.
    /// False when it is not, or while a request of it is out.
    fn forget_search(&mut self, needed: usize) -> bool {
        let Some(scan) = self.scan.as_mut().filter(|_| self.asked.is_none()) else {
            return false;
        };
        if needed == 0 || scan.held() < needed {
            return false;
        }
        scan.forget();
        self.charge();
        true
    }

    pub(super) fn set_external(&mut self, bytes: usize) {
        self.list.set_external(bytes);
        if self.list.body_bytes() > self.list.allowance() {
            self.trim();
        }
    }
    /// Even after the cold cache has yielded, a loaded anchor or a
    /// reservation may still prevent admission of a single committed event.
    pub(super) fn yield_bodies(&mut self) {
        self.list.yield_bodies();
        self.after_list();
        // Then what the search reserved and kept: it asks again once there is room (L8).
        if self.list.body_bytes() > self.list.allowance() {
            self.list.yield_scans();
            if let Some(asked) = self.asked.as_mut() {
                asked.given_up = true;
            }
            self.charge();
        }
        if self.list.body_bytes() > self.list.allowance() {
            if let Some(scan) = self.scan.as_mut() {
                scan.forget();
            }
            self.charge();
        }
        // A search that waits for a body whose read was given up waits for its next one (L4).
        if let Some(id) = self.scan.as_ref().map(|s| s.ticket.block_id.clone())
            && self.awaits(&id)
            && !self.reading(&id)
        {
            self.waiting.push(Wait::Load(id));
        }
        self.layout_revision += 1;
    }

    /// Invalidate the geometry on changes of block identity, expansion,
    /// search position, notice or read result. Empty polls do not redraw.
    pub(super) fn layout_version(&self) -> (u64, u64) {
        (self.generation, self.layout_revision)
    }

    pub(super) fn resident_bytes(&self) -> usize {
        self.list.body_bytes()
    }
    #[cfg(debug_assertions)]
    pub(super) fn owner_counts(&self) -> [usize; 21] {
        let reader = self.list.reader();
        [
            self.list.descriptor_count(),
            self.facts.len(),
            reader.bodies.len(),
            reader.cached.len(),
            self.list.body_bytes(),
            self.list.reserved_bytes(),
            self.list.in_flight().len(),
            self.waiting.len(),
            self.jobs.len(),
            self.copies.len(),
            self.unresolved.len(),
            reader.ready.len(),
            reader.pending.len(),
            reader.deferred.len(),
            reader.fresh.len(),
            self.resolving.len(),
            // What is kept of a block's reads: a resolution's budget, a window's base, a pending seek, a read's ticket
            // and the search.
            self.resolution_budget.len()
                + self.bases.len()
                + self.seeks.len()
                + self.reads.len()
                + usize::from(self.scan.is_some()),
            self.results.len(),
            self.copy_jobs.len(),
            self.notes.len(),
            reader.bodies.values().map(|(_, p)| p.len()).sum(),
        ]
    }
    pub(super) fn part_count(&self) -> usize {
        self.facts.values().map(|f| f.pieces.len()).sum()
    }
    // A stream can occupy the entire reference budget before the next
    // descriptor arrives. Replace a different stream's references with
    // its exact E frontier. A loaded page is independent of these refs.
    fn part_allowance(&mut self) -> usize {
        let space = crate::block_action::MAX_CACHED_DESCRIPTORS.saturating_sub(self.part_count());
        if space != 0 {
            return space;
        }
        let victim = self
            .facts
            .iter()
            .filter(|(_, f)| {
                matches!(f.kind, BlockKind::Message | BlockKind::Tool) && f.pieces.len() > 1
            })
            .max_by_key(|(_, f)| f.pieces.len())
            .map(|(id, _)| id.clone());
        if let Some(id) = victim
            && let Some(fact) = self.facts.get_mut(&id)
        {
            let free = fact.pieces.len() - 1;
            let end = fact.body_len();
            let run = match fact.pieces.first_key_value().map(|(_, p)| p) {
                Some(Piece::Earlier { run, .. }) => run.clone(),
                Some(Piece::Inline(InlineRef {
                    source: Source::Part { run_id, .. },
                    ..
                })) => run_id.clone(),
                _ => fact.run_id.clone(),
            };
            let (seq, frontier) = (
                fact.seq,
                Piece::Earlier {
                    run,
                    version: fact.seq,
                    end,
                },
            );
            fact.pieces.clear();
            fact.pieces.insert(0, frontier.clone());
            let reader = self.list.reader_mut();
            reader.cached.remove(&id);
            // A read of it that is out or waits for its turn goes on through the frontier (L7).
            match reader.bodies.get_mut(&id) {
                Some((bound, pieces)) if *bound == seq => *pieces = vec![frontier],
                _ => {
                    reader.bodies.remove(&id);
                }
            }
            self.retain(&id);
            return free;
        }
        // One reference per descriptor. Upsert retires a descriptor.
        1
    }

    pub(super) fn version(&self, id: &str) -> Option<u64> {
        self.facts.get(id).map(|f| f.seq)
    }
    /// The selected block and the place in it: its anchor, whose offset counts from this byte of the body (0 but for a
    /// body above the bound). While a move is pending, what was shown before it.
    pub(super) fn place(&self) -> Option<(Anchor, u64)> {
        let mut anchor = self.anchor()?.clone();
        let mut base = 0;
        if let Some(seek) = self.seeks.get(&anchor.block_id) {
            (base, anchor.grapheme_offset) = seek.from;
        } else if self.big(&anchor.block_id) {
            base = self.base(&anchor.block_id);
        }
        Some((anchor, base))
    }
    pub(super) fn has_body(&self, id: &str) -> bool {
        matches!(self.list.body_load(id), Some(BodyLoad::Loaded))
    }
    /// The block of `anchor` is selected again at the place that [`Self::place`] gave.
    pub(super) fn restore(&mut self, anchor: &Anchor, base: u64, expanded: bool) {
        self.layout_revision += 1;
        let (id, offset) = (&anchor.block_id, anchor.grapheme_offset);
        self.select(id);
        if base > 0
            && let Some(seq) = self.version(id)
        {
            self.bases.insert(id.clone(), (seq, base));
            let seek = Seek {
                at: base,
                back: Back::Place(offset),
                ticket: self.ticket(id, Purpose::Window(base)),
                from: (base, offset),
            };
            self.seeks.insert(id.clone(), seek);
        }
        if expanded {
            self.open();
        }
        if base == 0 || !expanded {
            self.act(BlockAction::SetGraphemeOffset(offset));
        }
    }
    /// The block `lost`, last known at `seq` in `run`, is not in the list and cannot be brought back. What takes its
    /// place among the blocks of the `window`, and what is said, is the one rule of a block lost in the list
    /// ([`BlockAction::MarkUnrecoverable`], [`Blocks::lost`]).
    pub(super) fn replace(&mut self, lost: &str, run: &str, seq: u64, window: &BTreeSet<String>) {
        let known = self.list.state().descriptors().iter();
        let known = known.filter(|d| window.contains(&d.block_id));
        let gone = BlockDescriptor {
            block_id: lost.to_owned(),
            kind: BlockKind::Message,
            run_id: Some(run.to_owned()),
            seq,
        };
        let mut state = BlockState::new();
        for descriptor in known.cloned().chain([gone]) {
            let body = BlockBody::NotLoaded;
            state.apply(BlockAction::UpsertBlock { descriptor, body });
        }
        state.apply(BlockAction::Select(lost.to_owned()));
        let outcome = state.apply(BlockAction::MarkUnrecoverable(lost.to_owned()));
        if let Some(next) = state.anchor() {
            self.select(&next.block_id);
        }
        self.notices(&outcome.notices);
    }
    /// The blocks `ids` leave the list, but no kept one.
    pub(super) fn forget(&mut self, ids: &[String]) {
        for id in ids {
            if !self.keeps(id) {
                self.layout_revision += 1;
                self.list.drop_descriptor(id);
            }
        }
        self.forget_dropped();
    }

    pub(crate) fn knows(&self, block_id: &str) -> bool {
        self.facts.contains_key(block_id) && self.list.state().descriptor(block_id).is_some()
    }

    #[cfg(test)]
    pub(crate) fn kind(&self, block_id: &str) -> Option<BlockKind> {
        self.facts.get(block_id).map(|f| f.kind)
    }

    pub(crate) fn anchor(&self) -> Option<&Anchor> {
        self.list.state().anchor()
    }

    pub(crate) fn anchored(&self) -> Option<String> {
        self.anchor()
            .map(|a| a.block_id.clone())
            .filter(|id| self.knows(id))
    }

    pub(crate) fn layers(&self) -> Vec<ActionLayer> {
        let mut layers = self.list.state().action_layers().to_vec();
        if let Some(scan) = &self.scan
            && let Some(at) = scan.layer
            && self
                .anchor()
                .is_some_and(|a| a.block_id == scan.ticket.block_id)
        {
            layers.insert(at.min(layers.len()), ActionLayer::Search);
        }
        layers
    }

    pub(crate) fn is_expanded(&self, block_id: &str) -> bool {
        self.list.state().is_expanded(block_id)
    }

    pub(crate) fn fullscreen(&self) -> Option<&str> {
        self.list.state().fullscreen_block()
    }

    #[cfg(test)]
    pub(crate) fn body_load(&self, block_id: &str) -> Option<BodyLoad> {
        self.list.body_load(block_id)
    }

    #[cfg(test)]
    pub(crate) fn loaded_body(&self, block_id: &str) -> Option<&str> {
        self.list.state().loaded_body(block_id)
    }

    pub(crate) fn search(&self) -> Option<&crate::block_action::SearchState> {
        self.list.state().search()
    }

    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> usize {
        self.list.in_flight().len()
    }

    /// The window of `block_id`'s body above the 4 MiB bound that is held now: its first byte and its text (tests).
    #[cfg(test)]
    pub(crate) fn window(&self, block_id: &str) -> Option<(u64, String)> {
        let (start, _) = self.list.window(block_id)?;
        let text = self.list.state().loaded_body(block_id)?;
        Some((start as u64, text.to_owned()))
    }

    /// Slots taken now (tests), counted apart from the admission's own number ([`Blocks::in_flight_now`]): every page
    /// asked of the list, but the next page of a body loaded whole while it waits to be out again (it gave its slot
    /// back, S5AMEM-R-105), resolutions, copies and the host's search.
    #[cfg(test)]
    pub(crate) fn slots(&self) -> usize {
        let deferred = &self.list.reader().deferred;
        let pages = self.list.in_flight().iter();
        let taken = pages
            .filter(|r| r.offset == 0 || self.big(&r.block_id) || !deferred.contains_key(&r.id))
            .count();
        let searching = self.asked.as_ref().is_some_and(|a| a.host.is_some());
        taken + self.resolving.len() + self.copy_jobs.len() + usize::from(searching)
    }

    /// The byte offset of the current search match in its whole body.
    #[cfg(test)]
    pub(crate) fn match_offset(&self) -> Option<u64> {
        if let Some(scan) = &self.scan {
            return scan.current;
        }
        self.search()
            .and_then(|s| s.current_match())
            .map(|m| m.byte_offset as u64)
    }

    /// The matches kept of the search over a body above the bound (tests).
    #[cfg(test)]
    pub(crate) fn matches_kept(&self) -> usize {
        self.scan.as_ref().map_or(0, |scan| scan.known.len())
    }

    /// Whether `block_id`'s body is above the 4 MiB bound and read as windows (M4-T05 S5b-2): a text body of known
    /// length, nothing to resolve first.
    fn big(&self, block_id: &str) -> bool {
        self.facts.get(block_id).is_some_and(|f| {
            f.need.is_none()
                && f.absent.is_none()
                && !f.binary()
                && f.body_len().saturating_add(f.observed.1 as u64) > MAX_CACHED_BODY_BYTES as u64
        })
    }

    /// The window geometry of the last frame (a default block's before any): the one a page step, Home/End or a match
    /// is placed in when its answer is applied, not the one it was asked in (L6).
    fn geometry(&self) -> (usize, usize) {
        self.room.get().unwrap_or((118, EXPANDED_LINES))
    }

    /// Home/End in the selected open block: its first or its last page. A body above the bound reads the window
    /// there (lead ruling Q1: any offset is reachable after any eviction); a loaded body moves its anchor. False when
    /// the selected block is neither expanded nor fullscreen.
    pub(crate) fn jump(&mut self, last: bool) -> bool {
        self.layout_revision += 1;
        let Some(id) = self.anchored() else {
            return false;
        };
        let full = self.fullscreen() == Some(id.as_str());
        if !(full || self.is_expanded(&id)) {
            return false;
        }
        self.follow_match = false;
        self.stride(self.facts.get(&id).map_or(0, |f| f.seq), full);
        if self.big(&id) {
            let len = self.facts.get(&id).map_or(0, Fact::body_len);
            let (base, at) = if last {
                (len.saturating_sub(MAX_PAGE_BYTES as u64), len)
            } else {
                (0, 0)
            };
            let back = if last { Back::Ending } else { Back::None };
            self.seek_window(&id, base, at, back, None);
            return true;
        }
        let Some(body) = self.list.state().loaded_body(&id) else {
            return true;
        };
        let target = if last {
            let (width, rows) = (self.geometry().0, self.last_page());
            let end = crate::block_action::grapheme_count(body);
            row_window(body, width, Offset::from(end), rows)
                .0
                .front()
                .copied()
                .unwrap_or_default()
        } else {
            Offset::default()
        };
        self.show_offset(&id, target);
        true
    }

    /// The End key in the open block: its last page. False when that was painted, and the key is the list's.
    pub(crate) fn end(&mut self) -> bool {
        !self.ended() && self.jump(true)
    }

    /// The last painted frame showed the last row of the open block's body, and nothing moved or changed since (V9).
    pub(crate) fn ended(&self) -> bool {
        self.page_seen()
            .is_some_and(|p| p.ended() && p.version == self.layout_version())
    }

    fn page_seen(&self) -> Option<Shown> {
        let seq = self.facts.get(&self.anchor()?.block_id)?.seq;
        let page = self.painted.get().unwrap_or_else(|| self.laid.get());
        page.filter(|page| page.seq == seq)
    }

    /// The rows PageUp goes back: a short last page is no measure of a page (T04GA-F1-001), nor is the room a page is laid
    /// out in where the pane cuts it (R-651). None until a page was seen that filled either.
    fn stride(&self, seq: u64, full: bool) -> Option<usize> {
        let here = (seq, full, self.geometry());
        let fills = |s: &Shown| s.rows > 0 && (s.above + s.below > 0 || s.rows >= here.2.1);
        if let Some(seen) = self.page_seen().filter(fills) {
            self.stride.set(Some((here, seen.rows)));
        }
        self.stride
            .get()
            .filter(|(of, _)| *of == here)
            .map(|(_, rows)| rows)
    }

    /// The rows of a body's last page: where the pane cut the end of the page off, the ones up to there.
    fn last_page(&self) -> usize {
        let rows = self.geometry().1;
        let cut = self.page_seen().filter(|p| p.rows > 0 && p.below > 0);
        cut.map_or(rows, |p| rows.min(p.above + p.rows))
    }

    /// The page in the rows `window` of the document of a pane of `width`, and the row after it. The block's rows are
    /// `own`; without them the whole page is in the window.
    pub(super) fn cut(
        &self,
        width: usize,
        own: Option<(usize, usize)>,
        window: std::ops::Range<usize>,
    ) -> Option<(Shown, usize)> {
        let now = (self.layout_version(), width.saturating_sub(2).max(1));
        let page = self.laid.get();
        let mut page = page.filter(|p| (p.version, self.geometry().0) == now)?;
        let end = own.map_or(0, |(_, last)| (last + 1).saturating_sub(page.after));
        if own.is_some() {
            let start = end.saturating_sub(page.rows);
            page.above = window.start.saturating_sub(start).min(page.rows);
            page.below = end.saturating_sub(window.end).min(page.rows - page.above);
            page.rows -= page.above + page.below;
        }
        Some((page, end))
    }

    /// Shows `block_id`'s body above the bound from the window at byte `base`, its anchor at the body byte `at` (as
    /// `back` says) once read: at once when that window is held, else the window is asked for (its place at the tail of
    /// the wait list). `search` is the ticket of the search that asks, None for a key.
    fn seek_window(
        &mut self,
        block_id: &str,
        base: u64,
        at: u64,
        back: Back,
        search: Option<Ticket>,
    ) {
        let Some(seq) = self.facts.get(block_id).map(|f| f.seq) else {
            return;
        };
        // What is shown now; while a move is pending, what was shown before it.
        let from = self.seeks.remove(block_id).map_or_else(
            || {
                let grapheme = self
                    .anchor()
                    .filter(|a| a.block_id == block_id)
                    .map_or(0, |a| a.grapheme_offset);
                (self.base(block_id), grapheme)
            },
            |pending| pending.from,
        );
        let seek = Seek {
            at,
            back,
            ticket: search.unwrap_or_else(|| self.ticket(block_id, Purpose::Window(base))),
            from,
        };
        if let Some(start) = self.window_shows(block_id, &seek) {
            // The window held shows it (L9): nothing is read, and a window asked for before is no longer wanted.
            if !self.window_matches(block_id) {
                self.bases.insert(block_id.to_owned(), (seq, start));
            }
            self.waiting
                .retain(|w| !matches!(w, Wait::Load(id) if id == block_id));
            self.apply_seek(block_id, &seek);
            return;
        }
        // Until the window asked for starts to be read, the one held stays shown and the anchor with it.
        self.bases.insert(block_id.to_owned(), (seq, base));
        self.seeks.insert(block_id.to_owned(), seek);
        self.load(block_id);
    }

    /// The first byte of the window of `block_id` held now when it shows what `seek` asks for: its byte (a search's
    /// whole match), or for End the body's end with a screen above it. The screen above a window's start is in another.
    fn window_shows(&self, block_id: &str, seek: &Seek) -> Option<u64> {
        let (start, len) = self.list.window(block_id)?;
        let (start, end) = (start as u64, (start + len) as u64);
        let shown = match seek.back {
            Back::None => {
                let reach = match (seek.ticket.purpose, &self.scan) {
                    (Purpose::Search(_), Some(scan)) => scan.query.len() as u64,
                    _ => 1,
                };
                start <= seek.at && seek.at.saturating_add(reach) <= end
            }
            Back::Above(_) | Back::Place(_) => false,
            Back::Ending => {
                let text = self.list.state().loaded_body(block_id)?;
                let (width, rows) = (self.geometry().0, self.last_page());
                end == seek.at
                    && (start == 0
                        || row_window(text, width, Offset::from(usize::MAX), rows)
                            .0
                            .len()
                            >= rows)
            }
        };
        shown.then_some(start)
    }

    /// The anchor of `block_id` at the body byte `seek.at` of its window held now (one screen back with `seek.back`), or
    /// of its whole body.
    fn apply_seek(&mut self, block_id: &str, seek: &Seek) {
        let start = self.list.window(block_id).map_or(0, |(start, _)| start);
        let Some(text) = self.list.state().loaded_body(block_id) else {
            return;
        };
        let mut at = usize::try_from(seek.at.saturating_sub(start as u64))
            .unwrap_or(usize::MAX)
            .min(text.len());
        while !text.is_char_boundary(at) {
            at += 1;
        }
        let mut g = Offset::from(crate::block_action::grapheme_count(&text[..at]));
        let keep = match seek.back {
            Back::None | Back::Place(_) => 0,
            Back::Above(Some(rows)) => rows + 1,
            Back::Above(None) => self.geometry().1 + 1,
            Back::Ending => self.last_page(),
        };
        if keep > 0 {
            g = row_window(text, self.geometry().0, g, keep)
                .0
                .front()
                .copied()
                .unwrap_or_default();
        }
        if self.anchor().is_some_and(|a| a.block_id == block_id) {
            if let Back::Place(offset) = seek.back {
                // Beyond the body it goes to the last grapheme, and that is said.
                self.act(BlockAction::SetGraphemeOffset(g.at + offset));
            } else {
                self.show_offset(block_id, g);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn held(&self) -> Held {
        let inline = |pieces: &mut dyn Iterator<Item = &Piece>| -> usize {
            pieces
                .map(|p| match p {
                    Piece::Text { text, .. } => text.len(),
                    Piece::Earlier { .. } | Piece::Inline(_) | Piece::Segment(_) => 0,
                })
                .sum()
        };
        let cached: usize = self
            .list
            .reader()
            .cached
            .keys()
            .map(|id| self.list.reader().cached_bytes(id))
            .sum();
        let facts: usize = self
            .facts
            .values()
            .map(|f| inline(&mut f.pieces.values()))
            .sum();
        let bound: usize = self
            .list
            .reader()
            .bodies
            .values()
            .map(|(_, pieces)| inline(&mut pieces.iter()))
            .sum();
        let loaded: usize = self
            .facts
            .keys()
            .filter_map(|id| self.list.state().loaded_body(id))
            .map(str::len)
            .sum();
        let copies: usize = self.jobs.iter().map(Job::body_bytes).sum();
        Held {
            facts: self.facts.len(),
            descriptors: self.list.descriptor_count(),
            versions: self.list.reader().bodies.len(),
            bytes: cached + facts + bound + loaded + self.list.reserved_bytes() + copies,
            ledger: self.list.body_bytes(),
        }
    }

    /// What the blocks hold or wait for, counted apart from the ledger (tests, DC-S5B12-LIFETIME L8): the texts loaded
    /// and cached, the loads' reservations, the search pages that are out and what the search keeps.
    #[cfg(test)]
    pub(crate) fn real_bytes(&self) -> usize {
        let search = self.scan.as_ref().map_or(0, |scan| {
            scan.carry.capacity()
                + scan.known.capacity() * std::mem::size_of::<u64>()
                + scan.cursor.as_ref().map_or(0, |(_, cursor)| cursor.len())
        });
        self.held().bytes + self.list.scan_page_bytes() + search
    }

    /// The number of outstanding copies (tests).
    #[cfg(test)]
    pub(crate) fn copy_records(&self) -> usize {
        self.copies.len()
    }

    #[cfg(test)]
    pub(super) fn prefix_for_test(&self, id: &str) -> Option<(Option<String>, u64, u64)> {
        match self.facts.get(id)?.pieces.get(&0)? {
            Piece::Earlier { run, version, end } => Some((run.clone(), *version, *end)),
            _ => None,
        }
    }

    /// The offsets of `block_id`'s pieces (tests).
    #[cfg(test)]
    pub(crate) fn piece_offsets(&self, block_id: &str) -> Vec<u64> {
        self.facts
            .get(block_id)
            .map(|f| f.pieces.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The offsets of `block_id`'s inline pieces whose text is held (tests).
    #[cfg(test)]
    pub(crate) fn cached_offsets(&self, block_id: &str) -> Vec<u64> {
        let fact_text = self.facts.get(block_id).into_iter().flat_map(|f| {
            f.pieces
                .iter()
                .filter(|(_, p)| matches!(p, Piece::Text { .. }))
                .map(|(o, _)| *o)
        });
        let cached = self
            .list
            .reader()
            .cached
            .get(block_id)
            .into_iter()
            .flat_map(|(_, texts)| texts.keys().copied());
        let mut offsets: Vec<u64> = fact_text.chain(cached).collect();
        offsets.sort_unstable();
        offsets.dedup();
        offsets
    }

    /// The notices owed to the transcript (clamps, an unrecoverable block), taken once.
    pub(crate) fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// The read-only jobs owed to the event loop, taken once.
    pub(crate) fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    /// The notices go to the transcript, and the latest is drawn under the first row of the block it names, which the
    /// view scrolls to (FIX1-Q-NOTICE): the clamped block, or the block selected after an unrecoverable one.
    fn notices(&mut self, notices: &[Notice]) {
        for notice in notices {
            let line = notice_line(notice);
            let named = match notice {
                Notice::AnchorClamped { block_id, .. } => Some(block_id.clone()),
                Notice::AnchorUnrecoverable {
                    fallback_block_id, ..
                } => fallback_block_id.clone(),
            };
            match named {
                Some(block_id) => {
                    self.reveal = Some(block_id.clone());
                    self.notice = Some((block_id, line.clone()));
                }
                None => self.unplaced = Some(line.clone()),
            }
            self.notes.push(line);
        }
    }

    /// The block the notice names, if any: the frame that draws it under that block's first row records it, so a
    /// reveal knows whether that row is laid out yet (S5AF2-R-200).
    pub(crate) fn notice_named(&self) -> Option<&str> {
        self.notice.as_ref().map(|(named, _)| named.as_str())
    }

    /// A notice that names no block since the last call, taken once (S5AF2-R-200).
    pub(crate) fn take_unplaced(&mut self) -> Option<String> {
        self.unplaced.take()
    }

    /// The notice drawn under `block_id`'s first row, if one names it (FIX1-Q-NOTICE).
    pub(crate) fn notice_for(&self, block_id: &str) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|(named, _)| named == block_id)
            .map(|(_, line)| line.as_str())
    }

    /// The block a notice named since the last call, taken once: the view scrolls to it.
    pub(crate) fn take_reveal(&mut self) -> Option<String> {
        self.reveal.take()
    }

    /// Sets a block-state filter (tests: the TUI sets none, so a copy the block state refuses needs one).
    #[cfg(test)]
    pub(crate) fn set_filter(&mut self, filter: crate::block_action::BlockFilter) {
        let _ = self.act(BlockAction::SetFilter(filter));
        // Another list: what was asked in the old one is retired (L1).
        let asked: BTreeSet<String> = self
            .reads
            .keys()
            .chain(self.seeks.keys())
            .chain(self.scan.as_ref().map(|s| &s.ticket.block_id))
            .cloned()
            .collect();
        for id in asked {
            self.leave(&id, None);
        }
    }

    fn show_offset(&mut self, id: &str, offset: Offset) {
        self.act(BlockAction::SetGraphemeOffset(offset.at));
        self.continuation = self.facts.get(id).map(|f| (f.seq, offset));
    }

    fn act(&mut self, action: BlockAction) -> Option<BlockEffect> {
        self.continuation = None;
        self.layout_revision += 1;
        match self.list.apply(action) {
            Ok(outcome) => {
                self.notices(&outcome.notices);
                Some(outcome.effect)
            }
            Err(_) => None,
        }
    }

    /// One committed event. Returns the identity of the block it belongs to, when it is one. A newer event of a
    /// block is its newer version: its pieces join the block's (a streamed part at its own offset), and the list
    /// reads the body again when it is opened; an older or repeated one changes nothing (AC-012-04).
    /// `run_id` is the event's own Run (an evidence or task payload does not repeat it); its reads go there.
    pub(crate) fn observe(
        &mut self,
        project_id: &str,
        run_id: Option<&str>,
        seq: i64,
        kind: &str,
        payload: &Value,
    ) -> Option<String> {
        self.observe_event(project_id, run_id, run_id, seq, kind, payload)
    }

    /// [`Blocks::observe`] with the Run the block's reads route to (`route_run`: the event's own Run, else the
    /// attached one) apart from the event's own Run (`own_run`, None for a run-less event): an inline part is read
    /// again from the events of its own Run, the project's scope for a run-less one (S5AMEM-R-101).
    pub(crate) fn observe_event(
        &mut self,
        project_id: &str,
        route_run: Option<&str>,
        own_run: Option<&str>,
        seq: i64,
        kind: &str,
        payload: &Value,
    ) -> Option<String> {
        self.layout_revision += 1;
        let block_kind = crate::block_kinds::classify(kind, payload)?;
        let block_id = crate::block_kinds::block_identity(project_id, seq, block_kind, payload);
        let primary = self.observe_one(route_run, own_run, seq, block_kind, block_id, payload);
        // One check execution's evidence also gives its test block (CR-060 decision 1, DC-T05-KINDS r4).
        if let Some(test) = crate::block_kinds::test_block(kind, payload) {
            self.observe_one(route_run, own_run, seq, BlockKind::Test, test, payload);
        }
        primary
    }

    /// One block `block_id` of kind `block_kind` an event at `seq` with `payload` gives.
    fn observe_one(
        &mut self,
        route_run: Option<&str>,
        own_run: Option<&str>,
        seq: i64,
        block_kind: BlockKind,
        block_id: String,
        payload: &Value,
    ) -> Option<String> {
        self.layout_revision += 1;
        let seq_u = u64::try_from(seq).ok()?;
        let run_id = route_run
            .filter(|r| !r.is_empty())
            .or_else(|| payload["run_id"].as_str())
            .map(str::to_owned);
        let own_run = own_run
            .filter(|r| !r.is_empty())
            .or_else(|| payload["run_id"].as_str())
            .map(str::to_owned);
        if let Some(fact) = self
            .facts
            .get_mut(&block_id)
            .filter(|f| f.seq > seq_u || (f.seq == seq_u && !f.provisional))
        {
            // The version it has is this one or a newer one; its own event of it is here now: events go on from it.
            fact.described &= fact.seq > seq_u;
            return Some(block_id);
        }
        // MEM-1 give-back: the loaded body of the version this one replaces gives its inline ranges back to the cache
        // before the newer version drops it, so the block opens again without a host read.
        self.give_back(&block_id);
        let replaced = self.facts.get(&block_id).map(|f| f.seq);
        // A fact from a Focus descriptor is replaced whole: the event carries the lengths the descriptor did not.
        let mut fact = match self.facts.remove(&block_id) {
            Some(fact) if !fact.provisional => fact,
            replaced => {
                if replaced.is_some() {
                    self.waiting
                        .retain(|w| !matches!(w, Wait::Load(id) if *id == block_id));
                }
                Fact::new(block_kind, run_id.clone(), seq_u)
            }
        };
        fact.seq = seq_u;
        fact.described = false;
        if fact.run_id.is_none() {
            fact.run_id = run_id;
        }
        let free = self.part_allowance();
        let reader = self.list.reader_mut();
        match block_kind {
            BlockKind::Message | BlockKind::Tool => {
                let first = payload["first_offset"].as_u64().unwrap_or(0);
                // If the first resident event begins inside the block its earlier
                // bytes are still on the host, reachable by version and block id.
                if first > 0 && fact.pieces.is_empty() {
                    fact.pieces.insert(
                        0,
                        Piece::Earlier {
                            run: own_run.clone(),
                            version: seq_u,
                            end: first,
                        },
                    );
                }
                if let Some(text) = payload["text"].as_str() {
                    fact.pieces.insert(
                        first,
                        Piece::Inline(InlineRef {
                            offset: first,
                            len: text.len() as u64,
                            sha256: sha256_hex(text),
                            source: Source::Part {
                                run_id: own_run.clone(),
                                seq: seq_u,
                            },
                        }),
                    );
                    // A project-only inline shown inside a Run keeps a
                    // project locator, never a duplicate in that Run's cache.
                    if own_run.is_some() || route_run.is_none() {
                        reader.cache(&block_id, seq_u, first, text.to_owned());
                    }
                } else if let Some(refs) = payload["refs"].as_array() {
                    let mut offset = first;
                    for r in refs {
                        let (Some(id), Some(sha), Some(bytes)) = (
                            r["artifact_id"].as_str(),
                            r["sha256"].as_str(),
                            r["bytes"].as_u64(),
                        ) else {
                            continue;
                        };
                        let text = registered_text(r);
                        if !text {
                            for line in download_lines(r, id, sha, bytes) {
                                if !fact.identity.contains(&line) {
                                    fact.identity.push(line);
                                }
                            }
                        }
                        fact.pieces.insert(
                            offset,
                            Piece::Segment(BodySegment {
                                artifact_id: id.to_owned(),
                                sha256: sha.to_owned(),
                                first_offset: offset,
                                len: bytes,
                                text,
                            }),
                        );
                        if let Some((_, texts)) = reader.cached.get_mut(&block_id) {
                            texts.remove(&offset);
                        }
                        offset = offset.saturating_add(bytes);
                    }
                }
                if fact.pieces.len() > free {
                    // Replace the oldest references with one byte frontier. No
                    // cached pieces may outlive the corresponding reference.
                    let end = fact
                        .pieces
                        .keys()
                        .rev()
                        .nth(free.saturating_sub(2))
                        .copied()
                        .filter(|_| free > 1)
                        .unwrap_or_else(|| fact.body_len());
                    fact.pieces.retain(|offset, _| *offset >= end);
                    if let Some((_, cached)) = reader.cached.get_mut(&block_id) {
                        cached.retain(|offset, _| *offset >= end);
                    }
                    fact.pieces.insert(
                        0,
                        Piece::Earlier {
                            run: own_run,
                            version: seq_u,
                            end,
                        },
                    );
                }
            }
            BlockKind::Evidence => {
                fact.pieces.clear();
                fact.identity.clear();
                reader.cached.remove(&block_id);
                // A historical event without its candidate or kind says so until the evidence query names them
                // (CR-060 decision 1), and after a query that failed.
                for key in ["candidate_id", "kind"] {
                    if payload[key].as_str().is_none_or(str::is_empty) {
                        let name = key.strip_suffix("_id").unwrap_or(key);
                        fact.identity.push(format!("{name} {UNKNOWN}"));
                    }
                }
                fact.need = Some(Need::Evidence {
                    run_id: fact.run_id.clone().unwrap_or_default(),
                    evidence_id: payload["evidence_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    sha256s: payload["artifacts"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|r| r["sha256"].as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                });
            }
            BlockKind::Diff | BlockKind::Test => {
                fact.pieces.clear();
                fact.identity.clear();
                reader.cached.remove(&block_id);
                let (piece, identity, absent) = if block_kind == BlockKind::Diff {
                    diff_body(payload)
                } else {
                    let (piece, identity) = test_body(payload);
                    let (count, lines) = observation_lines(payload);
                    fact.observed = (count, lines.len());
                    if count > 0 {
                        reader.cache(&block_id, seq_u, 0, lines);
                    }
                    fact.need = payload["candidate_id"]
                        .as_str()
                        .is_none_or(str::is_empty)
                        .then(|| Need::Binding {
                            run_id: fact.run_id.clone().unwrap_or_default(),
                            evidence_id: payload["evidence_id"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                        });
                    (piece, identity, None)
                };
                fact.pieces.extend(piece.map(|p| (0, p)));
                fact.identity = identity;
                fact.absent = absent;
            }
            BlockKind::Task if block_id.starts_with("entity:task:") => {
                fact.pieces.clear();
                fact.identity.clear();
                reader.cached.remove(&block_id);
                fact.need = Some(Need::Task {
                    run_id: fact.run_id.clone().unwrap_or_default(),
                    task_id: block_id["entity:task:".len()..].to_owned(),
                });
            }
            // Handoff, decision and a whole plan: the event's own public payload is the body.
            _ => {
                fact.pieces.clear();
                reader.cached.remove(&block_id);
                let text = serde_json::to_string_pretty(payload).unwrap_or_default();
                fact.pieces.insert(
                    0,
                    Piece::Inline(InlineRef {
                        offset: 0,
                        len: text.len() as u64,
                        sha256: sha256_hex(&text),
                        source: Source::Payload {
                            run_id: own_run,
                            seq: seq_u,
                        },
                    }),
                );
                reader.cache(&block_id, seq_u, 0, text);
            }
        }
        // The cached text is of the block's latest version; a body longer than the bound keeps none of it: S5a never
        // draws it and a copy reads every part again (S5AMEM-R-107).
        let body_len = fact.body_len();
        if let Some(entry) = reader.cached.get_mut(&block_id) {
            entry.0 = seq_u;
        }
        if body_len > MAX_CACHED_BODY_BYTES as u64 && block_kind != BlockKind::Test {
            reader.cached.remove(&block_id);
        }
        let body_len = usize::try_from(body_len).unwrap_or(usize::MAX);
        self.list.upsert(
            BlockDescriptor {
                block_id: block_id.clone(),
                kind: block_kind,
                run_id: fact.run_id.clone(),
                seq: seq_u,
            },
            body_len,
        );
        // The same version a Focus descriptor gave first: its length is known now (an unread body only).
        self.list.set_body_len(&block_id, seq_u, body_len);
        // The fact is kept while the list keeps the block (its descriptor leaves only at the descriptor bound), and its
        // cached bytes count in the list's ledger.
        if self.list.state().descriptor(&block_id).is_some() {
            self.facts.insert(block_id.clone(), fact);
            self.retain(&block_id);
        } else {
            self.list.reader_mut().cached.remove(&block_id);
        }
        self.advanced(&block_id, replaced);
        Some(block_id)
    }

    /// `block_id` is at a version just taken, from its event or a Focus descriptor, in the place of `replaced` (None:
    /// it is new here): the one path of a version's replacement (DC-S5B12-LIFETIME L10). What was said of the replaced
    /// one's resolution is past; what was asked of it is retired (L1) and its copy ends in the block (C2).
    fn advanced(&mut self, block_id: &str, replaced: Option<u64>) {
        self.resolution_budget.remove(block_id);
        self.unresolved.remove(block_id);
        match replaced {
            // The version a Focus descriptor named, its body known now: a search that waited for it goes on (L4).
            Some(seq) if self.version(block_id) == Some(seq) => {
                if self.awaits(block_id) {
                    self.dispatch();
                }
            }
            Some(_) => self.leave(block_id, None),
            None => {}
        }
        self.forget_dropped();
        self.trim();
        let queued = self.waiting.len();
        self.advance_copy(block_id);
        if self.waiting.len() > queued {
            self.serve();
        }
        self.checked();
    }

    /// MEM-1 give-back: before a newer version of a loaded block is taken, the loaded body's inline ranges go back to
    /// the cache (sliced: still one copy once the newer version drops the loaded body in the same call).
    fn give_back(&mut self, block_id: &str) {
        if !matches!(self.list.body_load(block_id), Some(BodyLoad::Loaded)) {
            return;
        }
        let (Some(fact), Some(body)) = (
            self.facts.get(block_id),
            self.list.state().loaded_body(block_id),
        ) else {
            return;
        };
        let slices: Vec<(u64, String)> = fact
            .pieces
            .values()
            .filter_map(|p| match p {
                Piece::Inline(inline) => {
                    let (from, to) = (
                        usize::try_from(inline.offset).ok()?,
                        usize::try_from(inline.offset.checked_add(inline.len)?).ok()?,
                    );
                    body.get(from..to)
                        .map(|text| (inline.offset, text.to_owned()))
                }
                Piece::Earlier { .. } | Piece::Text { .. } | Piece::Segment(_) => None,
            })
            .collect();
        let seq = fact.seq;
        for (offset, text) in slices {
            self.list.reader_mut().cache(block_id, seq, offset, text);
        }
    }

    /// Register the plan's blocks only. The transcript has already
    /// constructed and priced their task rows before calling this.
    pub(crate) fn observe_plan(
        &mut self,
        project_id: &str,
        run_id: Option<&str>,
        seq: i64,
        payload: &Value,
    ) {
        self.layout_revision += 1;
        for task in payload["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["task_id"].as_str().is_some_and(|id| !id.is_empty()))
        {
            self.observe(project_id, run_id, seq, "plan.imported", task);
        }
    }

    /// A block the Focus shows: one timeline descriptor of the attached Run. A block the Workspace's events already
    /// gave stays as they gave it. One they have not given yet is known from its descriptor when its body is in
    /// artifacts: its refs, whose lengths the descriptor does not carry, are probed only once it is opened (lead ruling
    /// Q3). A body the descriptor does not carry at all (inline text, a handoff's payload) waits for its event, and
    /// the row has no block actions until then. Returns the identity when the row is a block.
    pub(crate) fn observe_descriptor(
        &mut self,
        descriptor: &hoh_core::persistence::BlockDescriptor,
    ) -> Option<String> {
        self.layout_revision += 1;
        let kind = crate::block_kinds::classify(&descriptor.kind, &Value::Null)?;
        let block_id = descriptor.block_id.clone();
        if self.knows(&block_id) {
            // TOOLSTREAM-R-109 (a): a later descriptor of a block known only from descriptors is its newer version
            // (its next part, in artifacts or inline), whether the older one was resolved or not (L10). Its
            // resolution reads that version's event and everything before its part.
            if let Ok(seq) = u64::try_from(descriptor.seq)
                && let Some(replaced) = self
                    .facts
                    .get(&block_id)
                    .filter(|f| f.described && f.seq < seq)
                    .map(|f| f.seq)
            {
                self.describe(descriptor, kind, seq);
                // The older version's text, and its read unless the block is open, leave with it.
                let reader = self.list.reader_mut();
                reader.cached.remove(&block_id);
                reader.bodies.remove(&block_id);
                if !self.shown(&block_id) {
                    self.waiting
                        .retain(|w| !matches!(w, Wait::Load(id) if *id == block_id));
                }
                self.advanced(&block_id, Some(replaced));
            }
            return Some(block_id);
        }
        if !matches!(kind, BlockKind::Message | BlockKind::Tool) {
            return None;
        }
        let seq = u64::try_from(descriptor.seq).ok()?;
        if block_id.is_empty() || described_refs(descriptor).is_empty() {
            return None;
        }
        self.describe(descriptor, kind, seq);
        self.forget_dropped();
        self.checked();
        self.knows(&block_id).then_some(block_id)
    }

    /// The block of `descriptor` at its version `seq`, its body to be resolved once it is opened.
    fn describe(
        &mut self,
        descriptor: &hoh_core::persistence::BlockDescriptor,
        kind: BlockKind,
        seq: u64,
    ) {
        let (block_id, run_id) = (descriptor.block_id.clone(), descriptor.run_id.clone());
        self.list.upsert(
            BlockDescriptor {
                block_id: block_id.clone(),
                kind,
                run_id: run_id.clone(),
                seq,
            },
            0,
        );
        if self.list.state().descriptor(&block_id).is_some() {
            let fact = Fact {
                need: Some(Need::Probe {
                    refs: described_refs(descriptor),
                }),
                provisional: true,
                described: true,
                ..Fact::new(kind, run_id, seq)
            };
            self.facts.insert(block_id, fact);
        }
    }

    /// Slots taken now, the one number every admission checks (DC-S5B12-LIFETIME L7): the pages asked of the list, the
    /// search's among them, handed to the queue or not yet; resolutions (evidence, task, length probes), copies and the
    /// host's search out. Together never more than two (DC-T05S5A-FIX1 rule 1; S5AMEM-R-105). The next page of a body
    /// being read gave its slot back with the page before it: it waits for its turn behind older waiters and holds none.
    fn in_flight_now(&self) -> usize {
        let searching = self.asked.as_ref().is_some_and(|a| a.host.is_some());
        let turns = self.list.reader().turns.len();
        self.list.in_flight().len().saturating_sub(turns)
            + self.resolving.len()
            + self.copy_jobs.len()
            + usize::from(searching)
    }

    /// The one wait list, served from its head (S5AMEM-R-105): each entry starts when it can (a free slot, room in the
    /// bound); one that cannot keeps its place and never blocks the entries behind it (S5AMEM-R-106).
    fn serve(&mut self) {
        let mut tried = BTreeSet::new();
        while let Some(wait) = self.waiting.iter().find(|w| !tried.contains(*w)).cloned() {
            tried.insert(wait.clone());
            let started = match &wait {
                Wait::Load(id) => self.start_load(id),
                Wait::Copy(id) => self.start_copy(id),
                Wait::Page(id) => self.start_page(*id),
                Wait::Scan => self.start_scan(),
            };
            if started {
                self.waiting.retain(|w| *w != wait);
            }
        }
    }

    /// Select `block_id` (a click, or Up/Down through the view's order). The folding of every block is kept.
    pub(crate) fn select(&mut self, block_id: &str) {
        if self.knows(block_id) {
            self.resolution_budget.remove(block_id);
            if self
                .notice
                .as_ref()
                .is_some_and(|(named, _)| named != block_id)
            {
                self.notice = None;
            }
            self.act(BlockAction::Select(block_id.to_owned()));
        }
    }

    /// Open the selected block once: one Expand layer, and its body read (or resolved) when it is not yet; a block
    /// whose read failed is read again (open and retry are one action in the error view, lead ruling Q4).
    pub(crate) fn open(&mut self) {
        let Some(id) = self.anchored() else {
            return;
        };
        if !self.is_expanded(&id) {
            self.act(BlockAction::Expand);
        }
        self.resolution_budget.remove(&id);
        if self.error(&id).is_some()
            && self.scan.as_ref().is_some_and(|s| {
                s.ticket.block_id == id
                    && matches!(s.phase, Phase::Failed(_) | Phase::Unsearchable(_))
            })
        {
            // The read that ended the search is asked again: what it said of the search is past.
            self.end_scan(ScanEnd::Dismiss);
        }
        self.observe_again(&id);
        self.load(&id);
        self.checked();
    }

    /// The observation lines of an opened test block that left the ledger are read again from its event (CR-060
    /// decision 1: every observation is reachable). Asked by the user's own open only, never by a trim.
    fn observe_again(&mut self, block_id: &str) {
        if self.unobserved(block_id)
            && let Some(fact) = self.facts.get_mut(block_id).filter(|f| f.need.is_none())
        {
            fact.need = Some(Need::Observed);
        }
    }

    /// Read the selected block again after a failure or a budget wait; nothing for an untouched healthy block.
    pub(crate) fn retry(&mut self) {
        self.layout_revision += 1;
        let Some(id) = self.anchored() else {
            return;
        };
        if self.resolution_budget.remove(&id).is_some()
            || self.unresolved.contains_key(&id)
            || matches!(self.list.body_load(&id), Some(BodyLoad::Failed(_)))
        {
            self.load(&id);
        }
        self.checked();
    }

    /// Whether the body of `block_id` still needs something: its resolution, else its read. A loaded or loading body,
    /// a resolution out, a binary body or a body above the cache bound (its rows name the bound, lead ruling Q7) needs
    /// nothing.
    fn wants_load(&self, block_id: &str) -> bool {
        let Some(fact) = self.facts.get(block_id) else {
            return false;
        };
        if fact.need.is_some() {
            return !self.resolves(block_id);
        }
        if self.big(block_id) {
            return match self.list.body_load(block_id) {
                Some(BodyLoad::Idle | BodyLoad::Failed(_)) => true,
                Some(BodyLoad::Loaded) => !self.window_matches(block_id),
                _ => false,
            };
        }
        fact.absent.is_none()
            && !fact.binary()
            && matches!(
                self.list.body_load(block_id),
                Some(BodyLoad::Idle | BodyLoad::Failed(_))
            )
            && fact.body_len() <= MAX_CACHED_BODY_BYTES as u64
    }

    /// Whether the window held of `block_id` is the one its base asks for (cut to whole characters: up to three bytes
    /// after it).
    fn window_matches(&self, block_id: &str) -> bool {
        let base = self.base(block_id);
        self.list
            .window(block_id)
            .is_some_and(|(start, _)| (start as u64) >= base && start as u64 - base <= 3)
    }

    /// The byte `block_id`'s window is asked from (0 until a page step, a jump or a match moves it).
    fn base(&self, block_id: &str) -> u64 {
        let seq = self.facts.get(block_id).map_or(0, |f| f.seq);
        self.bases
            .get(block_id)
            .filter(|(s, _)| *s == seq)
            .map_or(0, |(_, b)| *b)
    }

    /// Start what the body of `block_id` needs. An inline body whose every part is cached is loaded in this call (no
    /// page, no slot: MEM-1); anything else goes to the tail of the wait list, which is then served (S5AMEM-R-105).
    fn load(&mut self, block_id: &str) {
        if !self.wants_load(block_id) {
            return;
        }
        if matches!(self.load_whole(block_id), Whole::Loaded) {
            return;
        }
        if !self.waits(block_id) {
            self.waiting.push(Wait::Load(block_id.to_owned()));
        }
        self.serve();
    }

    /// A waiting load leaves the wait list: its resolution goes out, else its body is loaded from the cache or its
    /// first page is asked for. False when it keeps waiting: no slot, no room (S5AMEM-R-106) or two bodies loading.
    fn start_load(&mut self, block_id: &str) -> bool {
        let before = self.lacks.remove(block_id);
        let started = self.try_load(block_id);
        if self.lacks.get(block_id) != before.as_ref() {
            self.layout_revision += 1;
        }
        started
    }

    fn try_load(&mut self, block_id: &str) -> bool {
        if !self.wants_load(block_id) {
            return true;
        }
        let Some(fact) = self.facts.get(block_id) else {
            return true;
        };
        if let Some(need) = fact.need.clone() {
            let copying = self
                .copies
                .get(block_id)
                .is_some_and(|record| matches!(record.state, CopyState::Resolving));
            if !copying
                && self
                    .resolution_budget
                    .get(block_id)
                    .is_some_and(|held| self.list.body_bytes() >= *held)
            {
                // The row did not fit when it came. It is read again when there is room for it.
                let needed = self.list.body_len(block_id).unwrap_or(0);
                if needed > self.free() {
                    self.lacks
                        .insert(block_id.to_owned(), (needed, self.free()));
                    return false;
                }
            }
            if self.in_flight_now() >= MAX_IN_FLIGHT_PAGES {
                return false;
            }
            let tag = self.tag(block_id, fact);
            self.resolution_budget.remove(block_id);
            self.unresolved.remove(block_id);
            let ticket = self.ticket(block_id, Purpose::Resolve);
            self.resolving
                .insert((block_id.to_owned(), tag.seq), ticket);
            self.jobs.push(Job::Resolve { tag, need });
            return true;
        }
        match self.load_whole(block_id) {
            Whole::Loaded => return true,
            Whole::NoRoom(needed, free) => {
                self.lacks.insert(block_id.to_owned(), (needed, free));
                return false;
            }
            Whole::NotCached => {}
        }
        if self.in_flight_now() >= MAX_IN_FLIGHT_PAGES {
            return false;
        }
        let Some(fact) = self.facts.get(block_id) else {
            return true;
        };
        // The references are bound for this read only (MEM-1: no text in the binding).
        let (seq, pieces) = (fact.seq, fact.pieces.values().cloned().collect());
        self.list.reader_mut().bind(block_id, seq, pieces);
        // A body above the bound keeps its references bound: its search pages read them too.
        let (big, len) = (self.big(block_id), fact.body_len());
        if big && self.base(block_id) >= len {
            // The place kept is beyond the body: its last window.
            let last = len.saturating_sub(MAX_PAGE_BYTES as u64);
            self.bases.insert(block_id.to_owned(), (seq, last));
        }
        let ticket = self.ticket(block_id, Purpose::Window(self.base(block_id)));
        let request = if big {
            let base = usize::try_from(self.base(block_id)).unwrap_or(usize::MAX);
            self.list.request_window(block_id, base, MAX_PAGE_BYTES)
        } else {
            self.list.request_body(block_id)
        };
        if matches!(request, BodyRequest::Started { .. }) {
            self.reads.insert(block_id.to_owned(), ticket);
            self.start_seek(block_id);
        } else if !big {
            self.unbind(block_id, seq);
        }
        let started = match request {
            BodyRequest::Loaded { notices } => {
                self.notices(&notices);
                true
            }
            BodyRequest::Started { .. } | BodyRequest::Loading { .. } => true,
            BodyRequest::Refused(Refusal::NoRoom { needed, available }) => {
                if self.forget_search(needed - available) {
                    return self.try_load(block_id);
                }
                self.lacks.insert(block_id.to_owned(), (needed, available));
                false
            }
            BodyRequest::Refused(Refusal::InFlightLimit) => false,
            BodyRequest::Refused(_) => true,
        };
        self.after_list();
        started
    }

    /// A window elsewhere, when a move is pending: the anchor starts again at its start (never clamped by its length)
    /// until the move is applied.
    fn start_seek(&mut self, block_id: &str) {
        if self.seeks.contains_key(block_id)
            && self.anchor().is_some_and(|a| a.block_id == block_id)
        {
            self.act(BlockAction::SetGraphemeOffset(0));
        }
    }

    /// A read of `block_id` at version `seq` ended: the reader keeps its references only while another read of that
    /// version, a page out or waiting for its turn or a search that runs, still goes through them (L7).
    fn unbind(&mut self, block_id: &str, seq: u64) {
        let read = self
            .list
            .in_flight()
            .iter()
            .any(|r| r.block_id == block_id && r.seq == seq)
            || self.scan.as_ref().is_some_and(|s| {
                s.ticket.block_id == block_id
                    && s.ticket.seq == seq
                    && matches!(s.phase, Phase::Running(_))
            });
        if !read {
            self.list.reader_mut().unbind(block_id, seq);
        }
    }

    /// A waiting page leaves the wait list as one job, in the slot its request holds; the next page of a body being read
    /// takes one first. A page whose body is gone is answered at once.
    fn start_page(&mut self, id: RequestId) -> bool {
        let reader = self.list.reader_mut();
        if !reader.defers(id) {
            return true;
        }
        if !reader.bound(id) {
            return reader.refuse(id);
        }
        if reader.turns.contains(&id) && self.in_flight_now() >= MAX_IN_FLIGHT_PAGES {
            return false;
        }
        self.list.reader_mut().submit(id)
    }

    /// The body of `block_id` from its cached inline text, in this call (MEM-1: no page, no slot, one settled read for
    /// the debug record): the list makes room for it and the loaded body takes the cached text over. A test block's
    /// cached text is its observation lines, never its body.
    fn load_whole(&mut self, block_id: &str) -> Whole {
        // Every read of a body starts here, one answered in this call too (T07S5B-R-451): [`Self::resume`].
        if let Some(fact) = self.facts.get(block_id) {
            self.asked_version.insert(block_id.to_owned(), fact.seq);
        }
        let Some(fact) = self
            .facts
            .get(block_id)
            .filter(|f| f.need.is_none() && !f.binary() && f.kind != BlockKind::Test)
        else {
            return Whole::NotCached;
        };
        let seq = fact.seq;
        let Some(texts) = self
            .list
            .reader()
            .cached
            .get(block_id)
            .filter(|(cached, _)| *cached == seq)
            .map(|(_, texts)| texts)
        else {
            return Whole::NotCached;
        };
        let mut end = 0u64;
        for piece in fact.pieces.values() {
            match piece {
                Piece::Inline(inline)
                    if inline.offset == end
                        && texts
                            .get(&inline.offset)
                            .is_some_and(|t| t.len() as u64 == inline.len) =>
                {
                    end += inline.len;
                }
                _ => return Whole::NotCached,
            }
        }
        self.start_seek(block_id);
        let id = block_id.to_owned();
        let cached = |reader: &BodyReader| {
            reader
                .cached
                .get(&id)
                .map(|(_, texts)| texts.values().map(String::as_str).collect())
                .unwrap_or_default()
        };
        let mut built = self.list.load_whole(block_id, seq, cached);
        if let Err(Refusal::NoRoom { needed, available }) = built
            && self.forget_search(needed - available)
        {
            built = self.list.load_whole(block_id, seq, cached);
        }
        match built {
            Ok(notices) => {
                self.settled += 1;
                self.after_list();
                self.loaded(block_id, seq, &notices);
                Whole::Loaded
            }
            Err(Refusal::NoRoom { needed, available }) => Whole::NoRoom(needed, available),
            Err(_) => Whole::NotCached,
        }
    }

    /// The body of `block_id` at version `seq` is loaded (MEM-1 takeover): the reader keeps no binding and no cached
    /// text of it; then a search that waited for it runs (a copy never waits for a body: C3).
    fn loaded(&mut self, block_id: &str, seq: u64, notices: &[Notice]) {
        // A body above the bound keeps its references bound: its next window and its search pages read them.
        let big = self.big(block_id);
        if !big {
            self.unbind(block_id, seq);
        }
        let reader = self.list.reader_mut();
        // A test block's cached text is its observation lines, no part of its body.
        let test = self
            .facts
            .get(block_id)
            .is_some_and(|f| f.kind == BlockKind::Test);
        if !test
            && reader
                .cached
                .get(block_id)
                .is_some_and(|(cached, _)| *cached == seq)
        {
            reader.cached.remove(block_id);
        }
        self.retain(block_id);
        self.notices(notices);
        if big && !self.window_matches(block_id) {
            // A window asked for elsewhere since this one was: that one is read next.
            self.load(block_id);
        } else if let Some(seek) = self.seeks.remove(block_id) {
            self.apply_seek(block_id, &seek);
        }
        if self.awaits(block_id) {
            self.dispatch();
        }
    }

    pub(crate) fn fold(&mut self) {
        if let Some(id) = self.anchored() {
            self.act(BlockAction::Collapse);
            self.leave(&id, None);
            // Any surviving search is now below the next expansion.
            if let Some(scan) = self.scan.as_mut().filter(|s| s.ticket.block_id == id) {
                scan.layer = scan.layer.map(|_| 0);
            }
        }
        self.checked();
    }

    pub(crate) fn full(&mut self) {
        let Some(id) = self.anchored() else {
            return;
        };
        if self.fullscreen().is_none() {
            let seq = self.facts.get(&id).map_or(0, |f| f.seq);
            self.entered = Some((id.clone(), seq, self.base(&id)));
        }
        self.act(BlockAction::Fullscreen);
        self.observe_again(&id);
        self.load(&id);
        self.checked();
    }

    /// Restore the parent view before a departing scan can request its window.
    fn return_from(&mut self, id: &str, layer: ActionLayer) {
        let version = self.facts.get(id).map(|f| f.seq);
        if layer == ActionLayer::Fullscreen
            && let Some((block_id, seq, base)) = self.entered.take()
            && block_id == id
            && version == Some(seq)
            && base != self.base(id)
        {
            // The place Esc returns to is one of the window fullscreen was entered from: the window it ends on leaves
            // first, so its length clamps nothing.
            self.list.release_window(id);
            self.after_list();
            self.bases.insert(id.to_owned(), (seq, base));
        }
        self.act(BlockAction::Return);
    }

    /// Esc: leave exactly one block action layer. False when there was none.
    pub(crate) fn back(&mut self) -> bool {
        let Some(layer) = self.layers().last().copied() else {
            return false;
        };
        let Some(id) = self.anchored() else {
            self.act(BlockAction::Return);
            return true;
        };
        if layer == ActionLayer::Search {
            // Only a loaded body's Search belongs to BlockState.
            self.end_scan(ScanEnd::Dismiss);
            if self.search().is_some() {
                self.act(BlockAction::Return);
            }
            self.checked();
            return true;
        }
        self.leave(&id, Some(layer));
        self.checked();
        true
    }

    /// The full-text search of the selected block (DC-S5B12-LIFETIME L4): a new one, whatever the last one waits for.
    /// Its query is 1 to 256 bytes, as the host's search route takes it, whatever the body is read from (L5). It runs
    /// now when its body is known, else once it is ([`Blocks::dispatch`]).
    pub(crate) fn search_for(&mut self, query: &str) {
        self.layout_revision += 1;
        let Some(id) = self.anchored() else {
            return;
        };
        self.searches += 1;
        let ticket = self.ticket(&id, Purpose::Search(self.searches));
        // The query drawn of one that is too long is its start.
        let cut = !(1..=MAX_SEARCH_QUERY_BYTES).contains(&query.len());
        let drawn: String = if cut {
            query.chars().take(40).collect()
        } else {
            query.to_owned()
        };
        // Restore the previous scan's block, even if this query is invalid
        // or is for a different block.
        self.end_scan(ScanEnd::Dismiss);
        self.scan = Some(Scan::new(ticket, &drawn));
        if cut {
            self.end_scan(ScanEnd::Failed(format!("查询无效 {QUERY_BOUND}")));
        } else {
            self.dispatch();
        }
        self.checked();
    }

    /// DC-S5B3-SCANEND. Retire the old seek and charge L8 before any
    /// admission. Outstanding answers keep their own slots and reservations.
    fn end_scan(&mut self, end: ScanEnd) {
        let Some(scan) = self.scan.as_mut() else {
            return;
        };
        self.layout_revision += 1;
        let id = scan.ticket.block_id.clone();
        // Only a scan that ran over a large body could evict its window.
        let ran = scan.layer.is_some();
        let seq = scan.ticket.seq;
        scan.asked = false;
        let mut hit = None;
        match end {
            ScanEnd::Dismiss => self.scan = None,
            ScanEnd::Done(at) => {
                scan.current = at;
                scan.phase = Phase::Done;
                hit = at.map(|at| (scan.ticket.clone(), at));
            }
            ScanEnd::Failed(why) => scan.phase = Phase::Failed(why),
            ScanEnd::Unsearchable(why) => scan.phase = Phase::Unsearchable(why),
        }
        self.retire(&id);
        self.charge();
        if let Some((ticket, at)) = hit {
            let base = at.saturating_sub(MAX_PAGE_BYTES as u64 / 4);
            self.seek_window(&id, base, at, Back::None, Some(ticket));
        }
        if ran && self.version(&id) == Some(seq) {
            self.show_again(&id);
        }
    }

    /// The search that waits for its body goes on by what the body is now (L4): its resolution or its read is asked
    /// for and it waits on; a body above the bound is searched in place (MEM-6), a loaded one in the block state; a
    /// block without text ends it at once, and says why. One whose block is no longer selected is dropped.
    fn dispatch(&mut self) {
        let Some(id) = self.scan.as_ref().map(|s| s.ticket.block_id.clone()) else {
            return;
        };
        if !self.awaits(&id) {
            return;
        }
        let Some(fact) = self
            .facts
            .get(&id)
            .filter(|_| self.anchored().as_deref() == Some(id.as_str()))
        else {
            self.end_scan(ScanEnd::Dismiss);
            return;
        };
        if let Some(absent) = fact.absent.clone() {
            self.end_scan(ScanEnd::Unsearchable(absent));
        } else if fact.need.is_none() && fact.binary() {
            self.end_scan(ScanEnd::Unsearchable("正文不是文本".to_owned()));
        } else if self.big(&id) {
            self.follow_match = false;
            if let Some(scan) = self.scan.as_mut() {
                scan.phase = Phase::Running(Goal::First);
            }
            self.advance_scan();
        } else if fact.need.is_none() && self.list.state().loaded_body(&id).is_some() {
            self.follow_match = true;
            // BlockState takes over the query. No large-body scan ran here.
            if let Some(scan) = self.scan.as_mut() {
                let query = std::mem::take(&mut scan.query);
                self.end_scan(ScanEnd::Dismiss);
                self.act(BlockAction::Search(query));
            }
        } else {
            self.load(&id);
        }
    }

    pub(crate) fn next_match(&mut self, forward: bool) {
        self.layout_revision += 1;
        let Some(anchored) = self.anchored() else {
            return;
        };
        if let Some(scan) = self.scan.as_mut().filter(|s| s.ticket.block_id == anchored) {
            let ended = matches!(scan.phase, Phase::Done | Phase::Failed(_));
            if let Some(current) = scan.current.filter(|_| ended) {
                scan.phase = Phase::Running(if forward {
                    Goal::After(current)
                } else {
                    Goal::Before(current)
                });
                self.advance_scan();
            }
            self.checked();
            return;
        }
        let action = if forward {
            BlockAction::NextMatch
        } else {
            BlockAction::PrevMatch
        };
        self.follow_match = true;
        // At the end of a bounded window the next window is scanned first (CR-028 section 2).
        let before = self.search().and_then(|s| s.current_index());
        self.act(action.clone());
        let after = self.search().and_then(|s| s.current_index());
        if forward && before == after && self.search().is_some_and(|s| s.next_cursor().is_some()) {
            self.act(BlockAction::ContinueSearch);
        }
    }

    /// Moves the search over a body above the bound toward its goal: from what is known, else by its next request.
    /// A match found is shown: in the window held when it is there, else in the window read around it.
    fn advance_scan(&mut self) {
        self.layout_revision += 1;
        let Some(step) = self.scan_step() else {
            self.end_scan(ScanEnd::Dismiss);
            return;
        };
        let Some(scan) = self.scan.as_mut() else {
            return;
        };
        let Phase::Running(goal) = scan.phase else {
            return;
        };
        scan.layer
            .get_or_insert(self.list.state().action_layers().len());
        let ended = match step {
            Ok(step) => step == Step::End,
            Err(why) => {
                self.end_scan(ScanEnd::Failed(format!("读取失败 {why}")));
                return;
            }
        };
        // Some(Some(at)): the match to show; Some(None): no match at all; None: read on.
        let found: Option<Option<u64>> = match goal {
            Goal::First => match scan.known.first().copied() {
                Some(first) if scan.from == 0 => Some(Some(first)),
                _ if ended && scan.from == 0 => Some(None),
                _ if ended => {
                    scan.restart(Goal::First);
                    None
                }
                _ => None,
            },
            Goal::After(at) => match scan.after(at) {
                Some(next) => Some(Some(next)),
                // Past the last match: the first, from the start again unless it is known.
                None if ended => match scan.known.first().copied() {
                    Some(first) if scan.from == 0 => Some(Some(first)),
                    _ => {
                        scan.restart(Goal::First);
                        None
                    }
                },
                None => None,
            },
            Goal::Before(at) => {
                let previous = scan.before(at);
                if scan.to <= at {
                    None
                } else if previous.is_some() {
                    Some(previous)
                } else if scan.from == 0 {
                    // Before the first match: the last one.
                    scan.phase = Phase::Running(Goal::Last);
                    ended.then(|| scan.known.last().copied())
                } else {
                    scan.restart(Goal::Before(at));
                    None
                }
            }
            Goal::Last => ended.then(|| scan.known.last().copied()),
        };
        match found {
            Some(at) => self.end_scan(ScanEnd::Done(at)),
            None if !scan.asked => {
                scan.asked = true;
                if !self.waiting.contains(&Wait::Scan) {
                    self.waiting.push(Wait::Scan);
                }
            }
            None => {}
        }
        self.serve();
    }

    /// The window of the open block `block_id` that made room for its search (L8) is read again where it was.
    fn show_again(&mut self, block_id: &str) {
        if self.shown(block_id)
            && self.big(block_id)
            && self.list.body_load(block_id) == Some(BodyLoad::Idle)
        {
            self.load(block_id);
        }
    }

    /// What the search asks next of its block's body at its version; None when there is no search or that version is
    /// gone.
    fn scan_step(&self) -> Option<Result<Step, String>> {
        let scan = self.scan.as_ref()?;
        let fact = self
            .facts
            .get(&scan.ticket.block_id)
            .filter(|f| f.seq == scan.ticket.seq)?;
        Some(scan.step(&fact.pieces, fact.body_len()))
    }

    /// The search's next request leaves the wait list for a slot and for room in the ledger: its page or the host's
    /// answer, and what the search keeps then (L8). False, and nothing changed, while there is neither or its last
    /// request is out.
    fn start_scan(&mut self) -> bool {
        if !self
            .scan
            .as_ref()
            .is_some_and(|s| s.asked && matches!(s.phase, Phase::Running(_)))
        {
            return true;
        }
        if self.asked.is_some() || self.in_flight_now() >= MAX_IN_FLIGHT_PAGES {
            return false;
        }
        let (Some(Ok(step)), Some(scan)) = (self.scan_step(), self.scan.as_ref()) else {
            // Its version is gone since it was asked.
            self.end_scan(ScanEnd::Dismiss);
            return true;
        };
        let ticket = scan.ticket.clone();
        let (id, seq) = (ticket.block_id.clone(), ticket.seq);
        let host = match &step {
            Step::Page { offset, len, .. } => {
                let (offset, len) = (*offset as usize, *len as usize);
                let pieces = self
                    .facts
                    .get(&id)
                    .map(|f| f.pieces.values().cloned().collect())
                    .unwrap_or_default();
                self.list.reader_mut().bind(&id, seq, pieces);
                let request = self
                    .list
                    .request_scan(&id, seq, offset, len, kept_bytes(false));
                self.after_list();
                match request {
                    Ok(_) => None,
                    Err(Refusal::UnknownBlock) => {
                        self.end_scan(ScanEnd::Dismiss);
                        return true;
                    }
                    Err(_) => return false,
                }
            }
            Step::Host { segment, .. } => {
                let (segment, query) = (segment.clone(), scan.query.clone());
                let cursor = scan
                    .cursor
                    .clone()
                    .filter(|(start, _)| *start == segment.first_offset)
                    .map(|(_, cursor)| cursor);
                let room = self.list.hold_search(&id, kept_bytes(true));
                self.after_list();
                if room.is_err() {
                    return false;
                }
                Some(self.search_host(segment, query, cursor))
            }
            // Nothing is asked once everything is read ([`Blocks::advance_scan`]).
            Step::End => return true,
        };
        self.asked = Some(Asked {
            ticket,
            step,
            host,
            given_up: false,
        });
        true
    }

    /// One page of the host's search of `segment`, as one job of the blocks' queue (a source that answers at once
    /// answers here): its answer is taken by [`Blocks::poll`].
    fn search_host(
        &self,
        segment: BodySegment,
        query: String,
        cursor: Option<String>,
    ) -> Receiver<Result<ArtifactSearchPage, ReaderError>> {
        let fetch = self.list.reader().fetch.clone();
        let immediate = fetch.immediate();
        let (tx, rx) = mpsc::channel();
        let ask = move || {
            let _ = tx.send(guarded(|| {
                fetch.search(&segment, &query, SEARCH_PAGE_MATCHES, cursor.as_deref())
            }));
        };
        if immediate {
            ask();
        } else {
            self.queue.submit(self.generation, Box::new(ask));
        }
        rx
    }

    /// The answer of the host's search that is out, once it came.
    fn take_searched(&self) -> Option<Result<ArtifactSearchPage, ReaderError>> {
        match self.asked.as_ref()?.host.as_ref()?.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ReaderError {
                kind: ReaderErrorKind::Transport,
                detail: "the search ended without an answer".to_owned(),
            })),
        }
    }

    /// The search request that was out answered (`take` gives its answer to the search): its slot is free; unless its
    /// ticket is still current that is all (L2). The search moves on, or says why it cannot (L3).
    fn answered(&mut self, take: impl FnOnce(&mut Scan, Step) -> Result<(), ReaderError>) {
        let Some(asked) = self.asked.take() else {
            return;
        };
        let current = self.current(&asked.ticket);
        let Some(scan) = self.scan.as_mut().filter(|_| current) else {
            self.charge();
            return;
        };
        if asked.given_up {
            // Its bytes were given up: it is asked again (L4).
            self.waiting.push(Wait::Scan);
            self.charge();
            return;
        }
        scan.asked = false;
        let taken = take(scan, asked.step);
        self.charge();
        match taken {
            Ok(()) => self.advance_scan(),
            Err(error) => {
                if !self.lost(&asked.ticket.block_id, &error) {
                    self.end_scan(ScanEnd::Failed(failed_line(&error)));
                }
            }
        }
    }

    /// A read of the present window or search of `block_id` failed with `error` (L3): when its object was reclaimed and
    /// it is the selected block, the block is unrecoverable (lead ruling Q9) and true is returned; any other failure
    /// stays in its own block with retry and return (LOW7-R-107).
    fn lost(&mut self, block_id: &str, error: &ReaderError) -> bool {
        if error.category() != ReaderErrorCategory::Collected
            || self.anchor().is_none_or(|a| a.block_id != block_id)
        {
            return false;
        }
        self.act(BlockAction::MarkUnrecoverable(block_id.to_owned()));
        self.facts.remove(block_id);
        self.results.remove(block_id);
        self.list.reader_mut().cached.remove(block_id);
        self.forget_dropped();
        true
    }

    /// One page of the body answered (an inline run's, or the bytes around the edge of two stretches).
    fn scanned(&mut self, page: crate::block_cache::Scanned) {
        self.answered(|scan, step| {
            let bytes = page.bytes?;
            match step {
                Step::Page {
                    len, upto, carry, ..
                } if bytes.len() as u64 == len => {
                    scan.take_page(&bytes, upto, carry);
                    Ok(())
                }
                _ => Err(unexpected(format!(
                    "a search page of {} bytes",
                    bytes.len()
                ))),
            }
        });
    }

    /// One page of the host's search answered.
    fn searched(&mut self, answer: Result<ArtifactSearchPage, ReaderError>) {
        self.answered(|scan, step| {
            let page = answer?;
            match step {
                Step::Host { segment, edge } => scan.take_host(segment.first_offset, edge, page),
                Step::End | Step::Page { .. } => {
                    Err(unexpected("a search answer not asked for".to_owned()))
                }
            }
        });
    }

    /// PageUp/PageDown inside the selected expanded or fullscreen block, from where its page is now by as many rows as
    /// the last frame painted of it (V9, P1): forward never past the body's last row. The grid is scanned keeping one
    /// window of row starts, not one per body row (MEM-7). False when the list scrolls: the block is neither expanded
    /// nor fullscreen, or the page is the body's first and the pane cut its first rows off.
    pub(crate) fn page(&mut self, forward: bool) -> bool {
        self.layout_revision += 1;
        let Some(id) = self.anchored() else {
            return false;
        };
        let full = self.fullscreen() == Some(id.as_str());
        if !(full || self.is_expanded(&id)) {
            return false;
        }
        let Some(body) = self.list.state().loaded_body(&id) else {
            return true;
        };
        let seq = self.facts.get(&id).map_or(0, |f| f.seq);
        let Some(page) = self.laid.get().filter(|page| page.seq == seq) else {
            return true;
        };
        // Of a page that no frame showed a row of, all of it counts.
        let seen = self.page_seen().filter(|s| s.rows > 0);
        let Shown { above, rows, .. } = seen.unwrap_or(page);
        let back = self.stride(seq, full).unwrap_or(rows).max(rows);
        let width = self.geometry().0;
        let start = self.page_start(&id, seq);
        let rest = &body[byte_offset_for_grapheme(body, start.at)..];
        if self.big(&id)
            && let Some((base, len)) = self.list.window(&id)
        {
            let (base, len) = (base as u64, len as u64);
            let body_len = self.facts.get(&id).map_or(0, Fact::body_len);
            let half = MAX_PAGE_BYTES as u64 / 2;
            let until = page_rows(rest, start, width, above + rows).1;
            let end = base + len;
            if forward && until.at >= crate::block_action::grapheme_count(body) && end < body_len {
                // The frame reached the window's end: the next page starts where it ends.
                self.follow_match = false;
                let (base, back) = match above {
                    0 => (end, Back::None),
                    cut => (end.saturating_sub(half), Back::Above(Some(cut))),
                };
                self.seek_window(&id, base, end, back, None);
                return true;
            }
            if !forward && start == Offset::default() && base > 0 {
                // PageUp at the window's start: the window before, one screen above this one's first row.
                self.follow_match = false;
                let cut = seen.filter(|s| s.above + s.below > 0).map(|_| rows);
                self.seek_window(&id, base.saturating_sub(half), base, Back::Above(cut), None);
                return true;
            }
        }
        if !forward && start == Offset::default() && above > 0 && !full {
            return false;
        }
        let target = if forward {
            let next = page_rows(rest, start, width, rows).1;
            let (window, _) = row_window(body, width, usize::MAX.into(), above + 1);
            next.min(window.front().copied().unwrap_or_default())
                .max(start)
        } else {
            let (window, _) = row_window(body, width, start, back.max(1) + 1);
            window.front().copied().unwrap_or_default()
        };
        self.follow_match = false;
        self.show_offset(&id, target);
        true
    }

    pub(crate) fn receipt_since(&self, block_id: &str, receipts: u64) -> bool {
        self.results.get(block_id).is_some_and(|r| r.0 > receipts)
    }

    fn receipt(&mut self, block_id: String, lines: Vec<String>) {
        self.receipts += 1;
        self.results.insert(block_id, (self.receipts, lines));
    }

    /// Copy the selected block's public plain text to a file under `.hoh/exports` (CR-028 section 4). A copy the block
    /// state does not ask for is refused in the block, never a silent no-op (DC-T05S5A-FIX1 rule 7); while the block's
    /// copy record exists another asks nothing and the block says so (MEM-5, DC-T05S5A-COPY C1).
    pub(crate) fn copy(&mut self) {
        self.layout_revision += 1;
        let Some(id) = self.anchored() else {
            return;
        };
        if self.copies.contains_key(&id) {
            self.receipt(id, vec![COPY_IN_PROGRESS.to_owned()]);
            return;
        }
        if let Some(absent) = self.facts.get(&id).and_then(|f| f.absent.clone()) {
            self.receipt(
                id,
                vec!["status error".to_owned(), format!("复制被拒绝：{absent}")],
            );
            return;
        }
        match self.act(BlockAction::Copy) {
            Some(BlockEffect::RequestCopy(request)) => self.copy_block(&request.block_id),
            _ => {
                self.receipt(
                    id,
                    vec![
                        "status error".to_owned(),
                        "复制被拒绝：没有可复制的正文".to_owned(),
                    ],
                );
            }
        }
        self.checked();
    }

    /// A copy of `block_id` at its current version: one record (C1), resolving first when the block needs it, else
    /// with its source captured at the tail of the wait list (S5AMEM-R-105).
    fn copy_block(&mut self, block_id: &str) {
        let Some(seq) = self.facts.get(block_id).map(|f| f.seq) else {
            return;
        };
        self.results.remove(block_id);
        self.copies.insert(
            block_id.to_owned(),
            CopyRecord {
                seq,
                state: CopyState::Resolving,
            },
        );
        self.advance_copy(block_id);
        self.serve();
    }

    /// The one re-check of `block_id`'s copy record against its block (DC-T05S5A-COPY C2, C3, C5), run at every
    /// transition and block event. A block gone ends its record silently; a block at another version than the record's
    /// ends it in the block with [`COPY_CANCELLED`] (never retargeted). A resolving record captures its source once
    /// its block needs no resolution (the pieces by reference and the descriptor's length) and takes its place at the
    /// tail of the wait list; while the block still needs it, its resolution is queued unless it is queued or out. A
    /// running record also ends on an update, while its job keeps its own slot. The caller serves the wait list.
    fn advance_copy(&mut self, block_id: &str) {
        let Some(record) = self.copies.get(block_id) else {
            return;
        };
        let seq = record.seq;
        let resolving = matches!(record.state, CopyState::Resolving);
        let Some(fact) = self.facts.get(block_id).filter(|_| self.knows(block_id)) else {
            self.end_copy(block_id, false);
            return;
        };
        if fact.seq != seq {
            self.end_copy(block_id, true);
            return;
        }
        if !resolving {
            return;
        }
        if fact.need.is_some() {
            if !self.resolves(block_id) && !self.waits(block_id) {
                self.waiting.push(Wait::Load(block_id.to_owned()));
            }
            return;
        }
        let Some(len) = self.list.body_len(block_id) else {
            self.end_copy(block_id, false);
            return;
        };
        let source = CopySource {
            block_id: block_id.to_owned(),
            pieces: fact.pieces.values().cloned().collect(),
            len: len as u64,
        };
        if let Some(record) = self.copies.get_mut(block_id) {
            record.state = CopyState::Waiting(source);
        }
        let wait = Wait::Copy(block_id.to_owned());
        if !self.waiting.contains(&wait) {
            self.waiting.push(wait);
        }
    }

    /// `block_id`'s copy record ends: it leaves the wait list, and with `visible` the block says the copy was cancelled
    /// (C2).
    fn end_copy(&mut self, block_id: &str, visible: bool) {
        if self.copies.remove(block_id).is_none() {
            return;
        }
        let wait = Wait::Copy(block_id.to_owned());
        self.waiting.retain(|w| *w != wait);
        if visible {
            self.receipt(block_id.to_owned(), vec![COPY_CANCELLED.to_owned()]);
        }
    }

    /// The copy records' invariant (DC-T05S5A-COPY C5): a resolving record's block is at its version and still needs
    /// its resolution, which is in the wait list or out for that version; a waiting record is in the wait list; a
    /// running one has a job out and is not queued; every queued copy has a waiting record. One record per block
    /// is the map's; an old job whose record ended still holds its slot until its own receipt.
    pub(crate) fn copy_check(&self) -> Result<(), String> {
        for (id, record) in &self.copies {
            let queued = self.waiting.contains(&Wait::Copy(id.clone()));
            match record.state {
                CopyState::Resolving => {
                    let fact = self.facts.get(id);
                    if !fact.is_some_and(|f| f.seq == record.seq && f.need.is_some()) {
                        return Err(format!(
                            "the copy of {id} at seq {} resolves a block not at that version or needing nothing",
                            record.seq
                        ));
                    }
                    if !(self.waits(id) || self.resolving.contains_key(&(id.clone(), record.seq))) {
                        return Err(format!(
                            "the copy of {id} waits for a resolution neither queued nor out"
                        ));
                    }
                    if queued {
                        return Err(format!("the resolving copy of {id} is in the wait list"));
                    }
                }
                CopyState::Waiting(_) if !queued => {
                    return Err(format!("the waiting copy of {id} is not in the wait list"));
                }
                CopyState::Running if queued => {
                    return Err(format!(
                        "the running copy of {id} is still in the wait list"
                    ));
                }
                CopyState::Running
                    if !self
                        .copy_jobs
                        .iter()
                        .any(|tag| tag.block_id == *id && tag.seq == record.seq) =>
                {
                    return Err(format!("the running copy of {id} has no job out"));
                }
                CopyState::Waiting(_) | CopyState::Running => {}
            }
        }
        for wait in &self.waiting {
            if let Wait::Copy(id) = wait
                && !self
                    .copies
                    .get(id)
                    .is_some_and(|r| matches!(r.state, CopyState::Waiting(_)))
            {
                return Err(format!("a copy of {id} waits with no waiting record"));
            }
        }
        Ok(())
    }

    /// DC-S5B12-LIFETIME L4: a search that waits for its body has that body's read or resolution out or in the wait
    /// list, one that runs has its own request out or in the wait list, and the ticket of either is current.
    pub(crate) fn search_check(&self) -> Result<(), String> {
        let Some(scan) = &self.scan else {
            return Ok(());
        };
        let id = &scan.ticket.block_id;
        let answered_by = match scan.phase {
            Phase::AwaitingBody => self.reading(id),
            Phase::Running(_) => {
                self.waiting.contains(&Wait::Scan)
                    || self.asked.as_ref().is_some_and(|a| a.ticket == scan.ticket)
            }
            Phase::Done | Phase::Failed(_) | Phase::Unsearchable(_) => return Ok(()),
        };
        if !answered_by {
            return Err(format!(
                "the search of {id} ({:?}) waits for nothing",
                scan.phase
            ));
        }
        if !self.current(&scan.ticket) {
            return Err(format!("the search of {id} waits in a view that was left"));
        }
        Ok(())
    }

    /// The search's part of the ledger is what it holds now when a call into the blocks returns (L8); in debug builds
    /// C5 and L4 hold then too.
    fn checked(&mut self) {
        self.charge();
        debug_assert_eq!(self.copy_check(), Ok(()), "DC-T05S5A-COPY C5");
        debug_assert_eq!(self.search_check(), Ok(()), "DC-S5B12-LIFETIME L4");
    }

    /// A waiting copy leaves the wait list for a slot (C2: re-checked at its version first): its job carries the
    /// source it captured, references only, whatever the body's size, never the display cache (rule 7, MEM-4). False
    /// while no slot is free.
    fn start_copy(&mut self, block_id: &str) -> bool {
        let Some(seq) = self
            .copies
            .get(block_id)
            .filter(|r| matches!(r.state, CopyState::Waiting(_)))
            .map(|r| r.seq)
        else {
            return true;
        };
        let Some(fact) = self.facts.get(block_id).filter(|f| f.seq == seq) else {
            self.advance_copy(block_id);
            return true;
        };
        let tag = self.tag(block_id, fact);
        if self.in_flight_now() >= MAX_IN_FLIGHT_PAGES || self.copy_jobs.contains(&tag) {
            return false;
        }
        let Some(record) = self.copies.get_mut(block_id) else {
            return true;
        };
        let CopyState::Waiting(source) = std::mem::replace(&mut record.state, CopyState::Running)
        else {
            return true;
        };
        self.results.remove(block_id);
        self.copy_jobs.push(tag.clone());
        self.jobs.push(Job::Copy { tag, source });
        true
    }

    /// Answers of the reader: bodies loaded or failed. True when something changed.
    pub(crate) fn poll(&mut self) -> bool {
        // L2: the answer of a body read whose ticket is no longer current frees its slot and nothing else.
        let stale: BTreeMap<String, u64> = self
            .reads
            .iter()
            .filter(|(_, ticket)| !self.current(ticket))
            .map(|(id, ticket)| (id.clone(), ticket.seq))
            .collect();
        // IORA-A-002: how much of each body being read (two at most) arrived. A page that comes in moves it, and its
        // row (`读取中 k/M 字节`) is drawn again.
        let received = |blocks: &Self| -> Vec<usize> {
            blocks
                .reads
                .keys()
                .filter_map(|id| match blocks.list.body_load(id) {
                    Some(BodyLoad::Loading { received, .. }) => Some(received),
                    _ => None,
                })
                .collect()
        };
        let before = received(self);
        let events = self
            .list
            .poll_current(|r| stale.get(&r.block_id) != Some(&r.seq));
        self.list.reader_mut().give_turns();
        let scanned = self.list.take_scanned();
        self.after_list();
        let searched = self.take_searched();
        let changed = !events.is_empty()
            || !scanned.is_empty()
            || searched.is_some()
            || received(self) != before;
        for page in scanned {
            self.scanned(page);
        }
        if let Some(answer) = searched {
            self.searched(answer);
        }
        if changed {
            self.layout_revision += 1;
        }
        for event in events {
            match event {
                LoadEvent::Loaded {
                    block_id,
                    seq,
                    notices,
                } => {
                    self.settled += 1;
                    self.reads.remove(&block_id);
                    self.loaded(&block_id, seq, &notices);
                }
                LoadEvent::Failed {
                    block_id,
                    seq,
                    error,
                } => {
                    self.settled += 1;
                    self.reads.remove(&block_id);
                    self.unbind(&block_id, seq);
                    // The search that waited for this body ends with it (L4).
                    let reader_error = match &error {
                        LoadError::Reader(error) => Some(error),
                        _ => None,
                    };
                    if !reader_error.is_some_and(|error| self.lost(&block_id, error))
                        && self.awaits(&block_id)
                    {
                        self.end_scan(ScanEnd::Failed(
                            reader_error.map_or_else(|| format!("读取失败 {error:?}"), failed_line),
                        ));
                    }
                    // A failed load moves the block's copy record in the same step (C5).
                    self.advance_copy(&block_id);
                }
                LoadEvent::Discarded { block_id, seq, .. } => {
                    // The same version can already be loading again after
                    // its previous assembly yielded to the transcript.
                    if !matches!(
                        self.list.body_load(&block_id),
                        Some(BodyLoad::Loading { .. })
                    ) {
                        self.unbind(&block_id, seq);
                        // A retired read whose block is open still: what it shows now is read (L2).
                        if stale.get(&block_id) == Some(&seq) {
                            self.reads.remove(&block_id);
                            let version = self.facts.get(&block_id).map(|f| f.seq);
                            if version == Some(seq)
                                && (self.shown(&block_id) || self.awaits(&block_id))
                            {
                                self.load(&block_id);
                            }
                        }
                    }
                    self.advance_copy(&block_id);
                }
            }
        }
        self.forget_dropped();
        let changed = self.resume() || changed;
        self.serve();
        self.checked();
        changed
    }

    /// A job's result. One of an older generation (another Run, or before the connection was renewed) is dropped
    /// before it touches anything (DC-T05S5A-FIX1 rule 2).
    pub(crate) fn done(&mut self, done: JobDone) {
        self.layout_revision += 1;
        let (JobDone::Resolved { tag, .. } | JobDone::Copied { tag, .. }) = &done;
        if tag.generation != self.generation {
            return;
        }
        self.settled += 1;
        match done {
            JobDone::Resolved {
                tag: Tag { block_id, seq, .. },
                result,
            } => {
                let ticket = self.resolving.remove(&(block_id.clone(), seq));
                // Its slot is free. What it resolves belongs to the block's version and is kept whichever view asked;
                // its failure is shown only in the view that asked it, or to the copy that waits for it (L2, L3).
                let wanted = ticket.is_some_and(|ticket| self.current(&ticket))
                    || self
                        .copies
                        .get(&block_id)
                        .is_some_and(|r| r.seq == seq && matches!(r.state, CopyState::Resolving));
                // A result for a version since replaced, or for a block its own event gave meanwhile, is dropped; the
                // block's copy record moves in the same step (C5).
                let Some(fact) = self
                    .facts
                    .get_mut(&block_id)
                    .filter(|f| f.seq == seq && f.need.is_some())
                else {
                    self.advance_copy(&block_id);
                    self.serve();
                    self.checked();
                    return;
                };
                match result {
                    // A test block's own: its candidate, or its observation lines. Its body stays what it is.
                    Ok((_, lines)) if fact.kind == BlockKind::Test => {
                        match fact.need.take() {
                            Some(Need::Observed) => {
                                let reader = self.list.reader_mut();
                                reader.cached.remove(&block_id);
                                reader.cache(&block_id, seq, 0, lines.join("\n"));
                                self.retain(&block_id);
                            }
                            _ => {
                                let candidate =
                                    lines.iter().find_map(|l| l.strip_prefix("candidate "));
                                for line in &mut fact.identity {
                                    *line = line.replace(
                                        &format!("candidate {UNKNOWN}"),
                                        &format!("candidate {}", candidate.unwrap_or(UNKNOWN)),
                                    );
                                }
                            }
                        }
                        self.advance_copy(&block_id);
                        self.forget_dropped();
                        self.trim();
                        // The bound took them back at once: they need room first ([`Self::asks`]).
                        self.unplaced_lines =
                            self.unobserved(&block_id).then(|| (block_id.clone(), seq));
                        if self.shown(&block_id) {
                            self.load(&block_id);
                        }
                    }
                    Ok((pieces, identity)) => {
                        let need = fact.need.take();
                        fact.provisional = false;
                        fact.identity = identity;
                        // A row's text goes to the cache; the fact keeps its reference (MEM-1).
                        let mut texts = Vec::new();
                        fact.pieces = pieces
                            .into_iter()
                            .map(|piece| match piece {
                                Piece::Text { offset, text } => {
                                    let source = match &need {
                                        Some(Need::Task { run_id, task_id }) => Source::Task {
                                            run_id: run_id.clone(),
                                            task_id: task_id.clone(),
                                        },
                                        _ => Source::Payload {
                                            run_id: fact.run_id.clone(),
                                            seq,
                                        },
                                    };
                                    let inline = InlineRef {
                                        offset,
                                        len: text.len() as u64,
                                        sha256: sha256_hex(&text),
                                        source,
                                    };
                                    texts.push((offset, text));
                                    (offset, Piece::Inline(inline))
                                }
                                other => (other.offset(), other),
                            })
                            .collect();
                        let len = fact.body_len();
                        self.list.set_body_len(
                            &block_id,
                            seq,
                            usize::try_from(len).unwrap_or(usize::MAX),
                        );
                        // C3: a copy waiting for this answer captures its source now, before any trim can take the
                        // row's text out of the cache.
                        self.advance_copy(&block_id);
                        let reader = self.list.reader_mut();
                        reader.cached.remove(&block_id);
                        if len <= MAX_CACHED_BODY_BYTES as u64 {
                            for (offset, text) in texts {
                                reader.cache(&block_id, seq, offset, text);
                            }
                        }
                        self.retain(&block_id);
                        self.forget_dropped();
                        self.trim();
                        // The resolved task row did not fit. Keep its follow-up waiting instead of resolving
                        // the same version again at the same budget on every answer/poll (S5AF3-R-100).
                        if self
                            .facts
                            .get(&block_id)
                            .is_some_and(|fact| matches!(fact.need, Some(Need::Task { .. })))
                        {
                            self.resolution_budget
                                .insert(block_id.clone(), self.list.body_bytes());
                        }
                        // Its follow-up load goes to the tail of the wait list (S5AMEM-R-105).
                        if self.shown(&block_id) {
                            self.load(&block_id);
                        }
                    }
                    Err(error) if wanted => {
                        // The copy ends; the block's error view says why (Enter retries the read).
                        self.end_copy(&block_id, false);
                        if self.awaits(&block_id) {
                            let why = crate::tui::fold::visible(&error.detail);
                            self.end_scan(ScanEnd::Unsearchable(why));
                        }
                        self.unresolved
                            .insert(block_id.clone(), LoadError::Reader(error));
                    }
                    Err(_) => {
                        // Asked in a view that was left: the view of now asks again.
                        if self.shown(&block_id) {
                            self.load(&block_id);
                        }
                    }
                }
                // The search that waited for the resolution goes on by what the body is (L4).
                if self.awaits(&block_id) {
                    self.dispatch();
                }
                self.serve();
            }
            JobDone::Copied { tag, lines } => {
                // The job frees only its own slot, independently of the record already ended by an update (C2).
                // An old receipt cannot remove a fresh record or show its result on another version.
                let known = self.copy_jobs.contains(&tag);
                self.copy_jobs.retain(|job| job != &tag);
                let Tag { block_id, seq, .. } = tag;
                let own = known
                    && self
                        .copies
                        .get(&block_id)
                        .is_some_and(|r| r.seq == seq && matches!(r.state, CopyState::Running));
                if own {
                    self.copies.remove(&block_id);
                }
                match self.facts.get(&block_id).map(|f| f.seq) {
                    Some(now) if known && now == seq => {
                        self.receipt(block_id, lines);
                    }
                    Some(_) if own => {
                        self.receipt(block_id, vec![COPY_CANCELLED.to_owned()]);
                    }
                    _ => {}
                }
                self.serve();
            }
        }
        self.checked();
    }

    fn error(&self, block_id: &str) -> Option<LoadError> {
        if let Some(error) = self.unresolved.get(block_id) {
            return Some(error.clone());
        }
        match self.list.body_load(block_id) {
            Some(BodyLoad::Failed(error)) => Some(error),
            _ => None,
        }
    }

    /// The rows drawn after a block's own rows: a failure's one-line marker when folded, its error view, body window
    /// (in `room`), search position and copy result when expanded. Empty for a folded block that has nothing to say.
    #[cfg(test)]
    pub(crate) fn rows(&self, block_id: &str, room: Room) -> Vec<String> {
        self.rows_in(block_id, room, IconSet::Auto)
    }

    pub(crate) fn rows_in(&self, block_id: &str, room: Room, icons: IconSet) -> Vec<String> {
        let dot = Icon::Dot.glyph(icons);
        let Some(fact) = self.facts.get(block_id) else {
            return Vec::new();
        };
        let error = self.error(block_id);
        let mut rows = Vec::new();
        if !self.is_expanded(block_id) {
            if let Some(error) = &error {
                let view = crate::block_ui::block_error_view(block_id, None, error);
                let label = view
                    .lines()
                    .find_map(|l| l.strip_prefix("error "))
                    .unwrap_or("error");
                rows.push(format!("  读取失败 {label} {dot} Enter 重试"));
                rows.extend(stale_line(error, icons));
            }
            rows.extend(
                self.results
                    .get(block_id)
                    .into_iter()
                    .flat_map(|(_, lines)| lines)
                    .map(|l| format!("  {l}")),
            );
            return rows;
        }
        rows.push(format!(
            "  展开 {} {} {dot} Space 折叠 {dot} Esc 返回",
            fact.kind.as_str(),
            crate::tui::fold::visible(block_id)
        ));
        rows.extend(self.content(block_id, fact, error.as_ref(), room, usize::MAX, icons));
        rows
    }

    /// The observation lines of a test block (CR-060 decision 1), at most `most` of them, with their outcomes or without.
    fn observed_rows(
        &self,
        block_id: &str,
        fact: &Fact,
        most: usize,
        dot: &str,
        outcomes: bool,
    ) -> Vec<String> {
        let (count, _) = fact.observed;
        if count == 0 {
            return Vec::new();
        }
        if let Some((needed, free)) = self.lines_lack(block_id) {
            return vec![format!(
                "  观测 {count} 条没有空间读取：{}",
                no_room(needed, free)
            )];
        }
        if self.unobserved(block_id) {
            return vec![format!("  观测 {count} 条已让出内存 {dot} Enter 重新读取")];
        }
        let lines = self.list.reader().cached.get(block_id);
        let mut rows: Vec<String> = lines
            .into_iter()
            .flat_map(|(_, texts)| texts.values())
            .flat_map(|text| text.lines())
            .take(most)
            .map(|line| drawn_line(line, " ", outcomes))
            .collect();
        if rows.len() < count && rows.len() == most {
            rows.push(format!(
                "  观测 其余 {} 条在展开视图中 {dot} Esc 返回",
                count - most
            ));
        }
        rows
    }

    fn page_start(&self, block_id: &str, seq: u64) -> Offset {
        let start = match (self.search(), self.anchor()) {
            (Some(search), _) if self.follow_match && search.block_id() == block_id => {
                search.current_match().map_or(0, |m| m.grapheme_offset)
            }
            (_, Some(anchor)) if anchor.block_id == block_id => anchor.grapheme_offset,
            _ => 0,
        };
        self.continuation
            .filter(|(own, o)| *own == seq && o.at == start && !self.follow_match)
            .map_or_else(|| Offset::from(start), |(_, o)| o)
    }

    /// The rows of the loaded body of `block_id` from its place on, in `room`; none for a body not loaded.
    fn body_rows(&self, block_id: &str, fact: &Fact, room: Room) -> Vec<String> {
        let Some(body) = self.list.state().loaded_body(block_id) else {
            return Vec::new();
        };
        let start = self.page_start(block_id, fact.seq);
        let from = byte_offset_for_grapheme(body, start.at);
        // Two cells of indent; the rest is the window's width.
        let indent = room.width.saturating_sub(1).min(2);
        let width = room.width.saturating_sub(indent);
        // One row more tells whether the body goes on.
        let most = room.rows.max(1);
        let mut shown = page_rows(&body[from..], start, width, most + 1).0;
        if self.anchored().as_deref() == Some(block_id) {
            let window = self.list.window(block_id);
            let end = window.map_or(usize::MAX, |(start, len)| start + len) as u64;
            let whole = !self.big(block_id) || end >= fact.body_len();
            self.laid.set(Some(Shown {
                seq: fact.seq,
                version: self.layout_version(),
                rows: shown.len().min(most),
                ends: whole && shown.len() <= most,
                ..Shown::default()
            }));
        }
        shown.truncate(most);
        let mut rows: Vec<String> = shown
            .into_iter()
            .map(|l| format!("{:indent$}{l}", ""))
            .collect();
        if body.is_empty() {
            rows.push("  （正文为空）".to_owned());
        }
        rows
    }

    fn content(
        &self,
        block_id: &str,
        fact: &Fact,
        error: Option<&LoadError>,
        room: Room,
        observed: usize,
        icons: IconSet,
    ) -> Vec<String> {
        let dot = Icon::Dot.glyph(icons);
        let own = self.anchored().as_deref() == Some(block_id);
        if own {
            self.laid.set(None);
            // L6: the geometry a late answer is placed in, the body read or not.
            self.room.set(Some((
                room.width.saturating_sub(2).max(1),
                room.rows.max(1),
            )));
        }
        // A block whose own body could not be read is no result, of whatever kind (AC-012-03 「无PASS/空成功」): none of
        // its lines then says its outcome.
        let outcomes = error.is_none();
        let mut rows: Vec<String> = fact
            .identity
            .iter()
            .map(|line| drawn_line(line, "，", outcomes))
            .collect();
        rows.extend(self.observed_rows(block_id, fact, observed, dot, outcomes));
        if self.big(block_id) {
            // M4-T05 S5b-2 (lead ruling Q1): one window of the body at a time, in the one 4 MiB ledger. The window
            // asked for is named before it is read too: the line takes the same rows then (L6).
            let (start, len) = self.list.window(block_id).map_or_else(
                || {
                    let base = self.base(block_id);
                    let rest = fact.body_len().saturating_sub(base);
                    (base, rest.min(MAX_PAGE_BYTES as u64))
                },
                |(start, len)| (start as u64, len as u64),
            );
            let window = format!("：窗口 字节 {start}..{}", start + len);
            rows.push(format!(
                "  正文 {} 字节，超过 4 MiB 缓存上限，按窗口读取（每页至多 256 KiB）{window} {dot} PageUp/PageDown 翻页 {dot} Home/End 首尾",
                fact.body_len()
            ));
        }
        let body = rows.len();
        if let Some(error) = error {
            let candidate = fact
                .identity
                .iter()
                .find_map(|l| l.strip_prefix("candidate "))
                .filter(|candidate| *candidate != UNKNOWN);
            rows.extend(
                crate::block_ui::block_error_view(block_id, candidate, error)
                    .lines()
                    .map(|l| format!("  {l}")),
            );
            rows.extend(stale_line(error, icons));
        } else if self.waits(block_id) {
            // Another window of a body above the bound waits: the one held is shown above the line, in the same rows
            // together (L6, L9).
            if self.big(block_id) && room.rows > 1 {
                let rest = Room {
                    rows: room.rows - 1,
                    ..room
                };
                rows.extend(self.body_rows(block_id, fact, rest));
            }
            rows.push(match self.lacks.get(block_id) {
                Some((needed, free)) => format!("  没有空间读取正文：{}", no_room(*needed, *free)),
                None => "  等待读取槽位（同时最多 2 个读取）".to_owned(),
            });
        } else if matches!(fact.need, Some(Need::Probe { .. })) && !self.resolves(block_id) {
            rows.push(format!("  未读取 {dot} Enter 展开（先探测长度）"));
        } else if self.resolves(block_id) || fact.need.is_some() {
            rows.push("  解析中（只读查询）".to_owned());
        } else if let Some(absent) = &fact.absent {
            rows.push(format!("  {absent}"));
        } else if fact.binary() {
            // The metadata and the download action are among the identity lines; no byte of it is shown.
        } else {
            let len = fact.body_len();
            match self.list.body_load(block_id) {
                Some(BodyLoad::Loaded) => rows.extend(self.body_rows(block_id, fact, room)),
                Some(BodyLoad::Loading { received, .. }) => {
                    rows.push(format!("  读取中 {received}/{len} 字节"));
                }
                _ if len > MAX_CACHED_BODY_BYTES as u64 => {
                    rows.push(format!("  未读取 {dot} Enter 展开"))
                }
                _ => rows.push(format!("  未读取 {dot} Enter 展开")),
            }
        }
        let scan = self.scan.as_ref().filter(|s| s.ticket.block_id == block_id);
        if let Some(scan) = scan {
            let query = crate::tui::fold::visible(&scan.query);
            rows.push(match (&scan.phase, scan.current) {
                (Phase::AwaitingBody | Phase::Running(_), _) => {
                    format!("  搜索 {query} {dot} 查找中（只读）")
                }
                (Phase::Failed(why), _) => format!("  搜索 {query} {dot} {why}"),
                (Phase::Unsearchable(why), _) => format!("  搜索 {query} {dot} 无法搜索：{why}"),
                (Phase::Done, Some(at)) => {
                    format!("  搜索 {query} {dot} 字节 {at} {dot} n 下一处 {dot} N 上一处")
                }
                (Phase::Done, None) => format!("  搜索 {query} {dot} 无匹配"),
            });
        }
        // The last search asked is the one named: one in the block state is past when another was asked since.
        if let Some(search) = self
            .search()
            .filter(|s| s.block_id() == block_id && scan.is_none())
        {
            rows.push(match search.current_match() {
                Some(m) => format!(
                    "  搜索 {} {dot} 字节 {} {dot} n 下一处 {dot} N 上一处",
                    crate::tui::fold::visible(search.query()),
                    m.byte_offset
                ),
                None => format!(
                    "  搜索 {} {dot} 无匹配",
                    crate::tui::fold::visible(search.query())
                ),
            });
        }
        rows.extend(
            self.results
                .get(block_id)
                .into_iter()
                .flat_map(|(_, lines)| lines)
                .map(|l| format!("  {l}")),
        );
        if let Some(mut page) = self.laid.get().filter(|_| own) {
            let wrapped = |line: &String| super::canvas::rows(line, room.width, true).len();
            page.after = rows.iter().skip(body + page.rows).map(wrapped).sum();
            self.laid.set(Some(page));
        }
        rows
    }

    /// The body window of the fullscreen block, with its header, filling `room` (rule 4): the body takes the rows
    /// its header, identity, search and copy lines leave.
    pub(crate) fn fullscreen_rows(
        &self,
        room: Room,
        icons: IconSet,
    ) -> Option<(String, Vec<String>)> {
        let dot = Icon::Dot.glyph(icons);
        let id = self.fullscreen()?.to_owned();
        let fact = self.facts.get(&id)?;
        // Every row is cut to the pane's width here, so the layout lays each as one row and the body window gets
        // exactly the rows the others leave (its rows are already cut to fit).
        let cut = |line: &str| page_rows(line, Offset::default(), room.width, usize::MAX).0;
        let mut rows = cut(&format!(
            "全屏 {} {} {dot} Esc 返回",
            fact.kind.as_str(),
            crate::tui::fold::visible(&id)
        ));
        // The notice naming the block is under its first row here too (FIX1-Q-NOTICE, S5AF2-R-200).
        if let Some(notice) = self.notice_for(&id) {
            rows.extend(cut(&format!("  {notice}")));
        }
        // Lay the rest out once with one body row, then give the body every row the others leave.
        let error = self.error(&id);
        // A test block's observations leave the body its place: a third of the rows, the rest in the expanded block.
        let observed = (room.rows / 3).max(1);
        let one = Room { rows: 1, ..room };
        let probe = self.content(&id, fact, error.as_ref(), one, observed, icons);
        let others = probe
            .iter()
            .map(|line| cut(line).len())
            .sum::<usize>()
            .saturating_add(rows.len())
            .saturating_sub(1);
        let body_rows = room.rows.saturating_sub(others).max(1);
        rows.extend(
            self.content(
                &id,
                fact,
                error.as_ref(),
                Room {
                    rows: body_rows,
                    ..room
                },
                observed,
                icons,
            )
            .iter()
            .flat_map(|line| cut(line)),
        );
        Some((id, rows))
    }
}

/// A payload string field for an identity line: control characters made visible, at most 120 characters.
fn shown(value: &Value) -> String {
    crate::tui::fold::visible(value.as_str().unwrap_or("无"))
        .chars()
        .take(120)
        .collect()
}

/// Whether the registered artifact `row` (`ArtifactRow::json`: a diff's, a test's or a public reference) is text: by
/// its registered classification only (CR-060 decision 2), `text_kind` `text`, never its MIME type or name. Any other
/// value, or a row without one, is shown by its metadata and the download action ([`download_lines`]).
fn registered_text(row: &Value) -> bool {
    row["text_kind"] == "text"
}

/// The metadata and the download action of the object `id` of `row`, shown instead of its bytes (AC-012-02).
fn download_lines(row: &Value, id: &str, sha: &str, bytes: u64) -> Vec<String> {
    crate::artifact::binary_download_view(&crate::artifact::BinaryDownload {
        artifact_id: id.to_owned(),
        sha256: sha.to_owned(),
        bytes,
        media_type: row["mime"].as_str().unwrap_or_default().to_owned(),
    })
    .lines()
    .map(str::to_owned)
    .collect()
}

/// The body of one registered artifact row as one segment at offset 0, text by [`registered_text`]. None without an
/// identity or a length.
fn artifact_piece(row: &Value, identity: &mut Vec<String>) -> Option<Piece> {
    let (Some(id), Some(sha), Some(bytes)) = (
        row["artifact_id"].as_str(),
        row["sha256"].as_str(),
        row["bytes"].as_u64(),
    ) else {
        return None;
    };
    let text = registered_text(row);
    if !text {
        identity.extend(download_lines(row, id, sha, bytes));
    }
    Some(Piece::Segment(BodySegment {
        artifact_id: id.to_owned(),
        sha256: sha.to_owned(),
        first_offset: 0,
        len: bytes,
        text,
    }))
}

/// A frozen candidate's diff block (CR-060 decision 3): its stored `candidate_diff` object is the body, with its base
/// and stats; a diff that could not be stored (`diff` null) states its `diff_reason` instead of a body; a historical
/// event without the fields says the diff was not recorded. The candidate is named (C1, never C2).
fn diff_body(payload: &Value) -> (Option<Piece>, Vec<String>, Option<String>) {
    let mut identity = vec![format!("candidate {}", shown(&payload["candidate_id"]))];
    let stored = payload["artifacts"].as_array().and_then(|rows| {
        rows.iter()
            .find(|r| r["kind"] == "candidate_diff")
            .or_else(|| rows.first())
    });
    if let Some(row) = stored {
        let stats = &payload["diff_stats"];
        let count = |key: &str| stats[key].as_u64().unwrap_or(0);
        identity.push(format!(
            "差异 基线 {}，文件 {}，+{} -{}",
            shown(&payload["diff_base"]),
            count("files_changed"),
            count("insertions"),
            count("deletions")
        ));
        let piece = artifact_piece(row, &mut identity);
        return (piece, identity, None);
    }
    let absent = match payload.get("diff_reason") {
        Some(reason) => format!("差异未生成：{}（diff 为 null）", shown(reason)),
        None => "此候选未记录差异（CR-060 之前的事件）".to_owned(),
    };
    (None, identity, Some(absent))
}

/// One check execution's test block (CR-060 decision 1): its body is stdout.log, else stderr.log when stdout.log is 0
/// bytes and stderr.log is not; one file, never the two concatenated. Its lines name that file, the evidence, its
/// candidate (unknown in a historical event without one, until [`Need::Binding`] names it) and check, and every
/// reference (3 + N: execution.json, stdout.log, stderr.log and each declared artifact). Its observations are
/// [`observation_lines`].
fn test_body(payload: &Value) -> (Option<Piece>, Vec<String>) {
    let rows: &[Value] = payload["artifacts"].as_array().map_or(&[], Vec::as_slice);
    let of = |kind: &str| rows.iter().find(|r| r["kind"] == kind);
    let bytes = |row: Option<&Value>| row.and_then(|r| r["bytes"].as_u64()).unwrap_or(0);
    let (stdout, stderr) = (of("stdout"), of("stderr"));
    let body = if bytes(stdout) == 0 && bytes(stderr) > 0 {
        stderr
    } else {
        stdout
    };
    let mut identity = vec![match body {
        Some(row) => format!("正文 {}（{} 字节）", shown(&row["name"]), bytes(Some(row))),
        None => "正文 无 stdout.log 引用".to_owned(),
    }];
    let candidate = payload["candidate_id"].as_str().filter(|c| !c.is_empty());
    identity.push(format!(
        "evidence {}，candidate {}，check {}{OUTCOME}{}",
        shown(&payload["evidence_id"]),
        candidate.map_or_else(|| UNKNOWN.to_owned(), |c| shown(&Value::from(c))),
        shown(&payload["check_id"]),
        shown(&payload["outcome"])
    ));
    for row in rows {
        identity.push(format!(
            "引用 {} {} {} 字节 sha256 {}",
            shown(&row["name"]),
            shown(&row["kind"]),
            bytes(Some(row)),
            shown(&row["sha256"])
        ));
    }
    let piece = body.and_then(|row| artifact_piece(row, &mut identity));
    (piece, identity)
}

/// The observation lines of a check's `payload` (CR-060 decision 1): how many observations it carries, and one line for
/// each, the failing ones first, its TEST id whole. Their text is bounded by [`MAX_OBSERVED_BYTES`]; what is over it is
/// counted in the last line.
fn observation_lines(payload: &Value) -> (usize, String) {
    let all = crate::block_kinds::observations(payload);
    let mut text = String::new();
    for (i, (test, status)) in all.iter().enumerate() {
        let line = format!(
            "观测 {}{OUTCOME}{}",
            crate::tui::fold::visible(test),
            crate::tui::fold::visible(status)
        );
        if text.len() + line.len() > MAX_OBSERVED_BYTES {
            text.push_str(&format!(
                "\n观测 另有 {} 条未列出（文本上限 1 MiB）",
                all.len() - i
            ));
            break;
        }
        if i > 0 {
            text.push('\n');
        }
        text.push_str(&line);
    }
    (all.len(), text)
}

/// The cells [`test_summary`] takes at most in a folded test row.
const TEST_SUMMARY_CELLS: usize = 72;

/// What a check's folded test row says of its observations (CR-060 decision 1), after `dot`:
/// `· FAIL 1 PASS 20 · TEST-777-21 TEST-777-01 +19`. The count of each status and the TEST ids, the failing ones first,
/// as many as [`TEST_SUMMARY_CELLS`] hold (one at least, cut when it is longer), then how many are not named. Empty
/// without observations.
pub(super) fn test_summary(payload: &Value, dot: &str) -> String {
    const STATUSES: usize = 4;
    let all = crate::block_kinds::observations(payload);
    if all.is_empty() {
        return String::new();
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for (_, status) in &all {
        match counts.iter_mut().find(|(s, _)| s == status) {
            Some((_, n)) => *n += 1,
            None => counts.push((status, 1)),
        }
    }
    // Of more statuses than that the first two and the last are named, the others counted together.
    if counts.len() > STATUSES {
        let last = counts.len() - 1;
        let others = counts.drain(STATUSES - 2..last).map(|(_, n)| n).sum();
        counts.insert(STATUSES - 2, ("其余", others));
    }
    let counted: Vec<String> = counts
        .iter()
        .map(|(status, n)| format!("{} {n}", cut(status, 8)))
        .collect();
    let mut out = format!(" {dot} {} {dot}", counted.join(" "));
    let rest = format!(" +{}", all.len());
    let mut room =
        TEST_SUMMARY_CELLS.saturating_sub(super::text_width(&out) + super::text_width(&rest));
    let mut named = 0;
    for (test, _) in &all {
        let name = cut(test, room.saturating_sub(1));
        let whole = named == 0 || test.chars().count() <= name.chars().count();
        if room < 2 || !whole {
            break;
        }
        out.push(' ');
        out.push_str(&name);
        room = room.saturating_sub(super::text_width(&name) + 1);
        named += 1;
    }
    if named < all.len() {
        out.push_str(&format!(" +{}", all.len() - named));
    }
    out
}

/// Escape controls before clipping. A scalar prefix can cut a cluster in half.
fn cut(text: &str, cells: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    let head: String = text.graphemes(true).take(cells + 1).collect();
    super::cut(&crate::tui::fold::visible(&head), cells, IconSet::Auto)
}

/// What a search line says of a read that failed (L3): the failure, and whether asking again can help.
fn failed_line(error: &ReaderError) -> String {
    let why = crate::tui::fold::visible(&error.detail);
    match error.category() {
        ReaderErrorCategory::Transient => format!("读取失败 {why}，可重新搜索"),
        _ => format!("读取失败 {why}"),
    }
}

/// Runs one job against the host (off the draw thread): read-only GETs and a file under `.hoh/exports`.
pub(crate) fn run_job(
    job: Job,
    host: &HostInfo,
    project: Option<&std::path::Path>,
    spawner: Arc<dyn hoh_core::spawn::Spawner>,
) -> JobDone {
    match job {
        Job::Resolve { tag, need } => JobDone::Resolved {
            result: match need {
                Need::Evidence {
                    run_id,
                    evidence_id,
                    sha256s,
                } => resolve_evidence(host, &run_id, &evidence_id, &sha256s),
                Need::Task { run_id, task_id } => resolve_task(host, &run_id, &task_id),
                Need::Binding {
                    run_id,
                    evidence_id,
                } => resolve_binding(host, &run_id, &evidence_id),
                Need::Probe { .. } | Need::Observed => {
                    resolve_with(&AtHost::new(host.clone()), &tag, &need)
                        .unwrap_or_else(|| unreachable!("it resolves through its source"))
                }
            },
            tag,
        },
        Job::Copy { tag, source } => {
            let lines = match project {
                None => vec![
                    "status error".to_owned(),
                    "没有项目，无法复制到文件".to_owned(),
                ],
                Some(project) => run_copy(project, &AtHost::new(host.clone()), spawner, &source),
            };
            JobDone::Copied { tag, lines }
        }
    }
}

/// A copy job's export (MEM-4): `ui.clipboard` read again at copy time (lead ruling Q6 b; a value other than `file`
/// is refused in place, before any read or file), then every piece of the body read now, in offset order, one page at
/// a time: inline parts from the events again (a cached one too, Q3), a task row as it is now (Q8), segments by Range.
/// Never an empty or short success (DC-T05S5A-COPY C4): pieces that do not cover the source's length exactly are
/// refused before any read, and an export of another byte count than that length is refused before its file is
/// published (a task row read now at another length than it was resolved at, too). Nothing is written to the terminal
/// but the receipt's or the refusal's text.
pub(crate) fn run_copy(
    project: &std::path::Path,
    fetch: &dyn SegmentFetch,
    spawner: Arc<dyn hoh_core::spawn::Spawner>,
    source: &CopySource,
) -> Vec<String> {
    let clipboard = match hoh_core::config::load(project) {
        Ok(config) => config.ui.clipboard,
        Err(error) => {
            return vec![
                "status error".to_owned(),
                format!("复制被拒绝：配置无效：{error}"),
            ]
            .into_iter()
            .map(|l| crate::tui::fold::visible(&l))
            .collect();
        }
    };
    let mut pieces = source.pieces.clone();
    pieces.sort_by_key(Piece::offset);
    let result = copy_order(project, &pieces, source.len).and_then(|()| {
        crate::block_export::export_read(project, spawner, &clipboard, |emit| {
            let mut count = 0u64;
            copy_pieces(fetch, &source.block_id, &pieces, &mut |page: &[u8]| {
                count = count.saturating_add(page.len() as u64);
                emit(page)
            })?;
            if count == source.len {
                Ok(())
            } else {
                Err(crate::block_export::ExportError::Io {
                    path: project.join(".hoh/exports"),
                    message: format!(
                        "the copy read {count} bytes, the block's body is {} bytes",
                        source.len
                    ),
                })
            }
        })
    });
    crate::block_export::export_status_view(&result)
        .lines()
        .map(crate::tui::fold::visible)
        .collect()
}

/// A copy's pieces continue from offset 0 with no gap, none is a segment registered as binary, and they end exactly at
/// the body's length `len` (C4: no references, or too few, is no success).
fn copy_order(
    project: &std::path::Path,
    pieces: &[Piece],
    len: u64,
) -> Result<(), crate::block_export::ExportError> {
    let mut expected = 0u64;
    for piece in pieces {
        if let Piece::Segment(segment) = piece
            && !segment.text
        {
            return Err(crate::block_export::ExportError::NotText {
                detail: format!(
                    "segment {} is registered as binary and cannot be exported as plain text",
                    segment.artifact_id
                ),
            });
        }
        if piece.offset() != expected {
            return Err(crate::block_export::ExportError::Io {
                path: project.join(".hoh/exports"),
                message: format!(
                    "segments are not contiguous at offset {expected} (got {})",
                    piece.offset()
                ),
            });
        }
        expected = expected.saturating_add(piece.len());
    }
    if expected != len {
        return Err(crate::block_export::ExportError::Io {
            path: project.join(".hoh/exports"),
            message: format!(
                "the copy's pieces cover {expected} bytes, the block's body is {len} bytes"
            ),
        });
    }
    Ok(())
}

/// Reads `pieces` (in offset order) and hands their text to `emit` a page at a time: consecutive inline parts up to
/// one page of text per events read, each segment page by page.
fn copy_pieces(
    fetch: &dyn SegmentFetch,
    block_id: &str,
    pieces: &[Piece],
    emit: &mut dyn FnMut(&[u8]) -> Result<(), crate::block_export::ExportError>,
) -> Result<(), crate::block_export::ExportError> {
    use crate::block_action::MAX_PAGE_BYTES;
    let fail = |error: ReaderError| {
        crate::block_export::ExportError::Artifact(crate::artifact::ArtifactFailure::new(
            error.kind,
            error.detail,
        ))
    };
    let mut i = 0;
    while let Some(piece) = pieces.get(i) {
        match piece {
            Piece::Earlier { run, version, end } => {
                let mut start = 0u64;
                while start < *end {
                    let stop = (*end).min(start.saturating_add(MAX_PAGE_BYTES as u64));
                    let bytes = fetch
                        .earlier(run.as_deref(), *version, block_id, start, stop)
                        .map_err(fail)?;
                    emit(&bytes)?;
                    start = stop;
                }
                i += 1;
            }
            Piece::Text { text, .. } => {
                for chunk in text.as_bytes().chunks(MAX_PAGE_BYTES) {
                    emit(chunk)?;
                }
                i += 1;
            }
            Piece::Segment(segment) => {
                let mut at = 0u64;
                while at < segment.len {
                    let len = (MAX_PAGE_BYTES as u64).min(segment.len - at);
                    let page = fetch.range(segment, at, at + len - 1).map_err(fail)?;
                    emit(&page)?;
                    at += len;
                }
                i += 1;
            }
            Piece::Inline(_) => {
                let mut group: Vec<&InlineRef> = Vec::new();
                let mut bytes = 0u64;
                while let Some(Piece::Inline(inline)) = pieces.get(i) {
                    if !group.is_empty() && bytes + inline.len > MAX_PAGE_BYTES as u64 {
                        break;
                    }
                    bytes += inline.len;
                    group.push(inline);
                    i += 1;
                }
                let texts = read_inlines(fetch, block_id, &group, false).map_err(fail)?;
                for inline in group {
                    let text = texts.get(&inline.offset).ok_or_else(|| {
                        fail(ReaderError {
                            kind: ReaderErrorKind::NotFound,
                            detail: format!("the part at offset {} was not read", inline.offset),
                        })
                    })?;
                    for chunk in text.as_bytes().chunks(MAX_PAGE_BYTES) {
                        emit(chunk)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// The row of `evidence_id` in the evidence query of `run_id` (`GET /v1/runs/{run_id}/evidence`, `listEvidence`).
fn evidence_item(
    host: &HostInfo,
    run_id: &str,
    evidence_id: &str,
) -> Result<crate::block_ui::EvidenceItem, ReaderError> {
    let mut cursor: Option<String> = None;
    for _ in 0..1_000 {
        let page = crate::block_ui::list_evidence(host, run_id, None, None, 100, cursor.as_deref())
            .map_err(|f| f.reader())?;
        if let Some(item) = page
            .items
            .into_iter()
            .find(|i| i.evidence_id == evidence_id)
        {
            return Ok(item);
        }
        match page.next_cursor {
            Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
            _ => {
                return Err(ReaderError {
                    kind: ReaderErrorKind::NotFound,
                    detail: format!("evidence {evidence_id} not found in run {run_id}"),
                });
            }
        }
    }
    Err(unexpected("evidence cursor did not end".to_owned()))
}

/// The candidate of a historical check's evidence, from the evidence query (CR-060 decision 1). A row of another kind is
/// not that check: an error, never a guess.
fn resolve_binding(host: &HostInfo, run_id: &str, evidence_id: &str) -> Resolution {
    let item = evidence_item(host, run_id, evidence_id)?;
    if item.kind != "check" {
        return Err(ReaderError {
            kind: ReaderErrorKind::BindingMismatch,
            detail: format!(
                "evidence {evidence_id} is of kind {}, its event is a check's",
                item.kind
            ),
        });
    }
    let candidate = crate::tui::fold::visible(&item.candidate_id);
    Ok((Vec::new(), vec![format!("candidate {candidate}")]))
}

/// The evidence record of `evidence_id`, bound to its own candidate (never a same-named file of another one) and to
/// one of the artifacts its event named; its single segment and its identity lines (candidate, evidence, state, kind).
fn resolve_evidence(
    host: &HostInfo,
    run_id: &str,
    evidence_id: &str,
    sha256s: &[String],
) -> Resolution {
    let item = evidence_item(host, run_id, evidence_id)?;
    let Some(art) = item.artifact.clone() else {
        return Err(ReaderError {
            kind: ReaderErrorKind::NotFound,
            detail: format!("evidence {evidence_id} has no bound artifact"),
        });
    };
    if !sha256s.is_empty() && !sha256s.contains(&art.sha256) {
        return Err(ReaderError {
            kind: ReaderErrorKind::BindingMismatch,
            detail: format!(
                "evidence {evidence_id} names {} ({}), not an artifact of its event",
                art.artifact_id, art.sha256
            ),
        });
    }
    let text = art.registered_text();
    let resolved = crate::block_ui::resolve_evidence_for_candidate(
        host,
        &crate::block_ui::EvidenceRef {
            run_id: run_id.to_owned(),
            evidence_id: evidence_id.to_owned(),
            candidate_id: item.candidate_id.clone(),
            name: art.path.clone(),
            artifact_id: art.artifact_id.clone(),
            sha256: art.sha256.clone(),
            text,
        },
    )
    .map_err(|f| f.reader())?;
    let mut identity: Vec<String> = crate::block_ui::evidence_identity_view(&resolved)
        .lines()
        .map(str::to_owned)
        .collect();
    identity.push(format!(
        "kind {}，check {}{OUTCOME}{}",
        crate::tui::fold::visible(&item.kind),
        crate::tui::fold::visible(&item.check_id),
        crate::tui::fold::visible(&item.outcome)
    ));
    Ok((vec![Piece::Segment(resolved.segment)], identity))
}

/// A resolution `need` of block `tag` read through `fetch` (the job's host; a test's scripted source): None for a need
/// that has no such source (evidence and task rows read their routes at the host).
pub(crate) fn resolve_with(fetch: &dyn SegmentFetch, tag: &Tag, need: &Need) -> Option<Resolution> {
    match need {
        Need::Probe { refs } => Some(resolve_descriptor(fetch, tag, refs)),
        Need::Observed => Some(resolve_observed(fetch, tag)),
        Need::Evidence { .. } | Need::Task { .. } | Need::Binding { .. } => None,
    }
}

/// The observation lines of the test block `tag` from its own event, read again by its seq.
fn resolve_observed(fetch: &dyn SegmentFetch, tag: &Tag) -> Resolution {
    let mut lines = None;
    fetch.replay(tag.run_id.as_deref(), &[tag.seq], &mut |event| {
        let kind = event["kind"].as_str().unwrap_or_default();
        let payload = &event["payload"];
        if crate::block_kinds::test_block(kind, payload).as_deref() == Some(tag.block_id.as_str()) {
            lines = Some(observation_lines(payload).1);
        }
        Ok(())
    })?;
    let lines = lines.ok_or_else(|| ReaderError {
        kind: ReaderErrorKind::BindingMismatch,
        detail: format!(
            "event {} read for {} is not its check",
            tag.seq, tag.block_id
        ),
    })?;
    Ok((Vec::new(), vec![lines]))
}

/// TOOLSTREAM-R-109 (a): a Focus block known only from its timeline descriptors is its descriptor version's event read
/// again (one exact read by seq): that part at its own offset, and every byte before it as one frontier read through
/// Run Event pages pinned at that version (CR-062 E), never the descriptor's refs taken for the whole block. The
/// event must be the block's and name the descriptor's refs; a ref without a length is probed.
fn resolve_descriptor(
    fetch: &dyn SegmentFetch,
    tag: &Tag,
    refs: &[(String, String)],
) -> Resolution {
    let mismatch = |what: &str| ReaderError {
        kind: ReaderErrorKind::BindingMismatch,
        detail: format!("event {} read for {}: {what}", tag.seq, tag.block_id),
    };
    let mut found = None;
    fetch.replay(tag.run_id.as_deref(), &[tag.seq], &mut |event| {
        found = Some(event.clone());
        Ok(())
    })?;
    let event = found.ok_or_else(|| mismatch("no event"))?;
    let (kind, payload) = (
        event["kind"].as_str().unwrap_or_default(),
        &event["payload"],
    );
    let identity = crate::block_kinds::classify(kind, payload).map(|k| {
        crate::block_kinds::block_identity(
            event["project_id"].as_str().unwrap_or_default(),
            event["seq"].as_i64().unwrap_or(-1),
            k,
            payload,
        )
    });
    if identity.as_deref() != Some(tag.block_id.as_str()) {
        return Err(mismatch("it is another block's"));
    }
    // Each ref by its object and its digest (L10).
    let named: Vec<(&str, &str)> = payload["refs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((r["artifact_id"].as_str()?, r["sha256"].as_str()?)))
        .collect();
    if refs
        .iter()
        .any(|(id, sha)| !named.contains(&(id.as_str(), sha.as_str())))
    {
        return Err(mismatch("its refs are not the descriptor's"));
    }
    let run = event["run_id"].as_str().map(str::to_owned);
    let first = payload["first_offset"].as_u64().unwrap_or(0);
    let mut pieces = Vec::new();
    if first > 0 {
        pieces.push(Piece::Earlier {
            run: run.clone(),
            version: tag.seq,
            end: first,
        });
    }
    if let Some(text) = payload["text"].as_str() {
        pieces.push(Piece::Inline(InlineRef {
            offset: first,
            len: text.len() as u64,
            sha256: sha256_hex(text),
            source: Source::Part {
                run_id: run,
                seq: tag.seq,
            },
        }));
        return Ok((pieces, Vec::new()));
    }
    let (mut offset, mut identity) = (first, Vec::new());
    for r in payload["refs"].as_array().into_iter().flatten() {
        let (Some(id), Some(sha)) = (r["artifact_id"].as_str(), r["sha256"].as_str()) else {
            return Err(mismatch("a ref without its object"));
        };
        let len = match r["bytes"].as_u64() {
            Some(bytes) => bytes,
            None => fetch.probe(id, sha)?,
        };
        pieces.push(Piece::Segment(BodySegment {
            artifact_id: id.to_owned(),
            sha256: sha.to_owned(),
            first_offset: offset,
            len,
            text: registered_text(r),
        }));
        if !registered_text(r) {
            identity.extend(download_lines(r, id, sha, len));
        }
        offset = offset.saturating_add(len);
    }
    Ok((pieces, identity))
}

/// The row of `task_id` from `GET /v1/runs/{run_id}/tasks`, as its public JSON text.
fn resolve_task(
    host: &HostInfo,
    run_id: &str,
    task_id: &str,
) -> Result<(Vec<Piece>, Vec<String>), ReaderError> {
    let mut cursor: Option<String> = None;
    for _ in 0..1_000 {
        let mut path = format!("/v1/runs/{}/tasks?limit=100", crate::client::encode(run_id));
        if let Some(c) = &cursor {
            path.push_str("&cursor=");
            path.push_str(&crate::client::encode(c));
        }
        let reply = crate::client::exchange(host, "GET", &path, &[])
            .map_err(|e| crate::artifact::fail_io(e).reader())?;
        if reply.status != 200 {
            return Err(crate::artifact::failure_status(reply.status, &reply.body, false).reader());
        }
        let page: Value = serde_json::from_slice(&reply.body).map_err(|e| ReaderError {
            kind: ReaderErrorKind::UnexpectedResponse,
            detail: format!("tasks page is not JSON: {e}"),
        })?;
        if let Some(item) = page["items"]
            .as_array()
            .and_then(|items| items.iter().find(|i| i["task_id"] == task_id))
        {
            let text = serde_json::to_string_pretty(item).unwrap_or_default();
            return Ok((vec![Piece::Text { offset: 0, text }], Vec::new()));
        }
        match page["next_cursor"].as_str() {
            Some(next) if cursor.as_deref() != Some(next) => cursor = Some(next.to_owned()),
            _ => {
                return Err(ReaderError {
                    kind: ReaderErrorKind::NotFound,
                    detail: format!("task {task_id} not found in run {run_id}"),
                });
            }
        }
    }
    Err(ReaderError {
        kind: ReaderErrorKind::UnexpectedResponse,
        detail: "tasks cursor did not end".to_owned(),
    })
}

#[cfg(debug_assertions)]
impl super::App {
    /// [`Blocks::body_witness`], for `HOH_DEBUG_TUI_DRAFT`.
    pub(crate) fn block_body_debug(&self) -> Option<(u64, usize, String)> {
        self.blocks.body_witness()
    }
}

#[cfg(all(test, debug_assertions))]
#[test]
fn s4_the_witness_names_the_held_body_and_hashes_it_once() {
    let mut blocks = Blocks::new(Arc::new(NoHost));
    let version = |blocks: &mut Blocks, seq: i64, text: &str| {
        let payload = serde_json::json!({"block_id": "m", "speaker": "assistant", "text": text,
            "first_offset": 0, "complete": true});
        blocks.observe("p", Some("R"), seq, "public.message", &payload);
        blocks.select("m");
    };
    version(&mut blocks, 1, "正文 one");
    assert_eq!(blocks.body_witness(), None, "nothing is held yet");
    blocks.open();
    blocks.poll();
    let one = Some((1, "正文 one".len(), sha256_hex("正文 one")));
    assert_eq!(blocks.body_witness(), one);
    // What was kept is given again: the body is not hashed a second time.
    let key = ("m".to_owned(), 1);
    let kept = blocks.hashed.borrow_mut().insert(key, "kept".to_owned());
    assert_eq!(kept.as_deref(), Some(sha256_hex("正文 one").as_str()));
    let again = blocks.body_witness().expect("held");
    assert_eq!(again.2, "kept");
    // Another version is another body.
    version(&mut blocks, 2, "two");
    blocks.open();
    blocks.poll();
    assert_eq!(blocks.body_witness(), Some((2, 3, sha256_hex("two"))));
}

#[cfg(test)]
mod fix5_probe_row_tests {
    use super::*;
    use crate::tui::icons::IconSet;
    use serde_json::json;

    #[test]
    fn s5a_fix5_r101_m8_probe_row_uses_ascii_dot() {
        // S5ARB-R-101: kills M8 hunk 5 (blocks.rs:2748 probe row literal '·').
        // Renders an expanded Focus Need::Probe block before any probe job is dispatched.
        let mut blocks = Blocks::new(Arc::new(NoHost));
        let descriptor: hoh_core::persistence::BlockDescriptor = serde_json::from_value(json!({
            "block_id": "blk-probe",
            "seq": 1,
            "run_id": "R",
            "iteration_id": null,
            "attempt_id": "A1",
            "role": "developer",
            "role_epoch": 1,
            "session_id": "S1",
            "spec_id": null,
            "candidate_id": null,
            "kind": "public.tool_completed",
            "summary": "tool",
            "refs": [{"type": "artifact", "id": "a_probe", "sha256": "1".repeat(64)}]
        }))
        .expect("descriptor");
        assert_eq!(
            blocks.observe_descriptor(&descriptor).as_deref(),
            Some("blk-probe")
        );
        blocks.select("blk-probe");
        blocks.act(BlockAction::Expand);
        let rows = blocks.rows_in(
            "blk-probe",
            Room {
                width: 80,
                rows: EXPANDED_LINES,
            },
            IconSet::Ascii,
        );
        assert!(
            rows.iter()
                .any(|row| row == "  未读取 - Enter 展开（先探测长度）"),
            "probe row must use ASCII '-' under IconSet::Ascii: {rows:?}"
        );
        assert!(
            rows.iter()
                .filter(|row| row.contains("先探测长度"))
                .all(|row| !row.contains('·')),
            "probe row must not draw literal '·' under IconSet::Ascii: {rows:?}"
        );
    }
}

#[cfg(test)]
#[test]
fn measured_block_window_pages_by_visible_rows() {
    // Four-path measurements 55/81: tmux rejects concatenated thumbs.
    let (rows, taken) = page_rows("👍🏻!", Offset::default(), 6, 3);
    assert_eq!(rows, ["<U+1F4", "4D U+1", "F3FB>!"]);
    assert_eq!(taken, Offset::from(2));
    let mut offset = Offset::default();
    for (line, next) in rows.iter().zip([
        Offset { at: 0, inside: 6 },
        Offset { at: 0, inside: 12 },
        Offset::from(2),
    ]) {
        let (page, end) = page_rows("👍🏻!", offset, 6, 1);
        assert_eq!(page, [line.as_str()]);
        assert_eq!(end, next);
        let (starts, _) = row_window("👍🏻!", 6, offset, 1);
        assert_eq!(starts.back(), Some(&offset));
        offset = next;
    }
    assert_eq!(cut("e\u{301}e\u{301}!", 2), "e\u{301}…");
}

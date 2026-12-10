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
#![allow(dead_code)] // S5a red: the App does not call these yet.

use crate::artifact::{BodySegment, get_range};
use crate::block_action::{
    ActionLayer, Anchor, BlockAction, BlockDescriptor, BlockEffect, BlockKind,
    MAX_CACHED_BODY_BYTES, Notice, byte_offset_for_grapheme, grapheme_count,
};
use crate::block_cache::{
    BlockList, BodyLoad, BodyRequest, LoadError, LoadEvent, PageReader, PageRequest, ReaderError,
    ReaderErrorKind, RequestId,
};
use crate::client::HostInfo;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// Lines of a body an in-list expansion shows at once (lead ruling Q16: at most one pane).
pub(super) const EXPANDED_LINES: usize = 12;
/// Lines a fullscreen block shows at once; the layout cuts them to the pane.
pub(super) const FULLSCREEN_LINES: usize = 200;

/// Where the bytes of one artifact segment come from: the host's Range route in the product, a fake in the tests.
pub(crate) trait SegmentFetch: Send + Sync + std::fmt::Debug {
    /// Bytes `start..=end` of `segment`'s object, checked against its sha256 (ETag) and Content-Range.
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError>;
    /// Whether [`SegmentFetch::range`] answers at once (a test's fake): the reader then answers in `start`.
    fn immediate(&self) -> bool {
        false
    }
}

/// The product's segments: `GET /v1/artifacts/{artifact_id}` with one byte Range ([`get_range`]).
#[derive(Debug)]
pub(crate) struct HostFetch(pub(crate) HostInfo);

impl SegmentFetch for HostFetch {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        get_range(&self.0, &segment.artifact_id, &segment.sha256, start, end)
            .map_err(|failure| failure.reader())
    }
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

/// One stretch of a block's public body: text the event carried inline (at most 16 KiB), or a sealed segment read by
/// Range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Text { offset: u64, text: String },
    Segment(BodySegment),
}

impl Piece {
    fn offset(&self) -> u64 {
        match self {
            Piece::Text { offset, .. } => *offset,
            Piece::Segment(segment) => segment.first_offset,
        }
    }

    fn len(&self) -> u64 {
        match self {
            Piece::Text { text, .. } => text.len() as u64,
            Piece::Segment(segment) => segment.len,
        }
    }
}

/// The page reader of the Workspace's blocks (the [`PageReader`] contract of S2): inline pieces are answered at once,
/// a page that needs a segment is read on its own thread, which ends with that one answer.
#[derive(Debug)]
pub(crate) struct BodyReader {
    fetch: Arc<dyn SegmentFetch>,
    bodies: BTreeMap<(String, u64), Vec<Piece>>,
    ready: BTreeMap<RequestId, Result<Vec<u8>, ReaderError>>,
    pending: BTreeMap<RequestId, Receiver<Result<Vec<u8>, ReaderError>>>,
}

impl BodyReader {
    fn new(fetch: Arc<dyn SegmentFetch>) -> Self {
        Self {
            fetch,
            bodies: BTreeMap::new(),
            ready: BTreeMap::new(),
            pending: BTreeMap::new(),
        }
    }

    /// The pieces of `(block_id, seq)`, by increasing offset. Later calls replace them.
    fn bind(&mut self, block_id: &str, seq: u64, mut pieces: Vec<Piece>) {
        pieces.sort_by_key(Piece::offset);
        self.bodies.insert((block_id.to_owned(), seq), pieces);
    }
}

/// Bytes `[start, end)` of a body made of `pieces` (sorted by offset): no gap, no overlap, a binary segment refused.
fn read_pieces(
    fetch: &dyn SegmentFetch,
    pieces: &[Piece],
    start: u64,
    end: u64,
) -> Result<Vec<u8>, ReaderError> {
    let mut out = Vec::with_capacity(usize::try_from(end - start).unwrap_or(0));
    let mut covered = start;
    for piece in pieces {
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
        match piece {
            Piece::Text { text, .. } => {
                let bytes = text.as_bytes();
                out.extend_from_slice(&bytes[(lo - first) as usize..(hi - first) as usize]);
            }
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
                out.extend(fetch.range(segment, lo - first, hi - first - 1)?);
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
        if self.ready.contains_key(&request.id) || self.pending.contains_key(&request.id) {
            return;
        }
        let Some(pieces) = self
            .bodies
            .get(&(request.block_id.clone(), request.seq))
            .cloned()
        else {
            self.ready.insert(
                request.id,
                Err(ReaderError {
                    kind: ReaderErrorKind::NotFound,
                    detail: format!(
                        "no body registered for {} at seq {}",
                        request.block_id, request.seq
                    ),
                }),
            );
            return;
        };
        let (start, end) = (request.offset as u64, (request.offset + request.len) as u64);
        let inline = pieces
            .iter()
            .filter(|p| p.offset() < end && p.offset().saturating_add(p.len()) > start)
            .all(|p| matches!(p, Piece::Text { .. }));
        if inline || self.fetch.immediate() {
            let answer = read_pieces(self.fetch.as_ref(), &pieces, start, end);
            self.ready.insert(request.id, answer);
            return;
        }
        let fetch = self.fetch.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(format!("block-page-{}", request.id))
            .spawn(move || {
                let _ = tx.send(read_pieces(fetch.as_ref(), &pieces, start, end));
            });
        match spawned {
            Ok(_) => {
                self.pending.insert(request.id, rx);
            }
            Err(err) => {
                self.ready.insert(
                    request.id,
                    Err(ReaderError {
                        kind: ReaderErrorKind::Transport,
                        detail: format!("the page thread did not start: {err}"),
                    }),
                );
            }
        }
    }

    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>> {
        if let Some(answer) = self.ready.remove(&id) {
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
}

/// A read-only job the event loop runs off the draw thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Job {
    Resolve {
        block_id: String,
        seq: u64,
        need: Need,
    },
    Copy {
        block_id: String,
        source: CopySource,
    },
}

/// What a copy exports: the block's public plain text, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CopySource {
    Text(String),
    Segments(Vec<BodySegment>),
}

/// What a job brought back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JobDone {
    Resolved {
        block_id: String,
        seq: u64,
        result: Result<(Vec<Piece>, Vec<String>), ReaderError>,
    },
    Copied {
        block_id: String,
        lines: Vec<String>,
    },
}

#[derive(Debug, Clone)]
struct Fact {
    kind: BlockKind,
    run_id: Option<String>,
    seq: u64,
    /// The body's pieces by offset; a streamed block's later part at the same offset replaces the earlier.
    pieces: BTreeMap<u64, Piece>,
    need: Option<Need>,
    /// The candidate identity of a resolved evidence block (`evidence_identity_view`).
    identity: Vec<String>,
}

impl Fact {
    fn body_len(&self) -> u64 {
        self.pieces
            .values()
            .map(|p| p.offset().saturating_add(p.len()))
            .max()
            .unwrap_or(0)
    }
}

/// The Workspace's blocks: the bounded list and what each block's body is read from.
#[derive(Debug)]
pub(crate) struct Blocks {
    list: BlockList<BodyReader>,
    facts: BTreeMap<String, Fact>,
    /// A resolution that failed (evidence or task route), shown as the block's error view until a retry.
    unresolved: BTreeMap<String, LoadError>,
    /// Blocks whose resolution job is out.
    resolving: BTreeSet<String>,
    /// Result lines of the last copy of a block (receipt or refusal).
    results: BTreeMap<String, Vec<String>>,
    /// A search asked before its block's body was loaded: run once it is.
    pending_search: Option<(String, String)>,
    /// A copy asked before its block's body source was resolved: run once it is.
    pending_copy: BTreeSet<String>,
    jobs: Vec<Job>,
    notes: Vec<String>,
}

impl Default for Blocks {
    fn default() -> Self {
        Self::new(Arc::new(NoHost))
    }
}

/// A body's text, ASCII-safe for the terminal: control bytes become visible tokens.
fn visible_lines(text: &str) -> Vec<String> {
    text.split('\n').map(crate::tui::fold::visible).collect()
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
        Self {
            list: BlockList::new(BodyReader::new(fetch)),
            facts: BTreeMap::new(),
            unresolved: BTreeMap::new(),
            resolving: BTreeSet::new(),
            results: BTreeMap::new(),
            pending_search: None,
            pending_copy: BTreeSet::new(),
            jobs: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Segments are read through `fetch` from now on (the event loop gives the connected host's).
    pub(crate) fn set_fetch(&mut self, fetch: Arc<dyn SegmentFetch>) {
        self.list.reader_mut().fetch = fetch;
    }

    pub(crate) fn knows(&self, block_id: &str) -> bool {
        self.facts.contains_key(block_id) && self.list.state().descriptor(block_id).is_some()
    }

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

    pub(crate) fn layers(&self) -> &[ActionLayer] {
        self.list.state().action_layers()
    }

    pub(crate) fn is_expanded(&self, block_id: &str) -> bool {
        self.list.state().is_expanded(block_id)
    }

    pub(crate) fn fullscreen(&self) -> Option<&str> {
        self.list.state().fullscreen_block()
    }

    pub(crate) fn body_load(&self, block_id: &str) -> Option<BodyLoad> {
        self.list.body_load(block_id)
    }

    pub(crate) fn loaded_body(&self, block_id: &str) -> Option<&str> {
        self.list.state().loaded_body(block_id)
    }

    pub(crate) fn search(&self) -> Option<&crate::block_action::SearchState> {
        self.list.state().search()
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.list.in_flight().len()
    }

    pub(crate) fn body_bytes(&self) -> usize {
        self.list.body_bytes()
    }

    /// The notices owed to the transcript (clamps, an unrecoverable block), taken once.
    pub(crate) fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// The read-only jobs owed to the event loop, taken once.
    pub(crate) fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    fn notices(&mut self, notices: &[Notice]) {
        self.notes.extend(notices.iter().map(notice_line));
    }

    fn act(&mut self, action: BlockAction) -> Option<BlockEffect> {
        match self.list.apply(action) {
            Ok(outcome) => {
                self.notices(&outcome.notices);
                Some(outcome.effect)
            }
            Err(_) => None,
        }
    }

    /// One committed event. Returns the identity of the block it belongs to, when it is one.
    pub(crate) fn observe(
        &mut self,
        project_id: &str,
        seq: i64,
        kind: &str,
        payload: &Value,
    ) -> Option<String> {
        let _ = (project_id, seq, kind, payload);
        None
    }

    pub(crate) fn select(&mut self, block_id: &str) {
        let _ = block_id;
    }

    pub(crate) fn open(&mut self) {}

    pub(crate) fn retry(&mut self) {}

    pub(crate) fn fold(&mut self) {}

    pub(crate) fn full(&mut self) {}

    pub(crate) fn back(&mut self) -> bool {
        false
    }

    pub(crate) fn search_for(&mut self, query: &str) {
        let _ = query;
    }

    pub(crate) fn next_match(&mut self, forward: bool) {
        let _ = forward;
    }

    pub(crate) fn page(&mut self, forward: bool) -> bool {
        let _ = forward;
        false
    }

    pub(crate) fn copy(&mut self) {}

    pub(crate) fn poll(&mut self) -> bool {
        false
    }

    pub(crate) fn done(&mut self, done: JobDone) {
        let _ = done;
    }

    pub(crate) fn rows(&self, block_id: &str, lines: usize) -> Vec<String> {
        let _ = (block_id, lines);
        Vec::new()
    }

    pub(crate) fn fullscreen_rows(&self) -> Option<(String, Vec<String>)> {
        None
    }
}

/// Runs one job against the host (off the draw thread): read-only GETs and a file under `.hoh/exports`.
pub(crate) fn run_job(
    job: Job,
    host: &HostInfo,
    project: Option<&std::path::Path>,
    spawner: Arc<dyn hoh_core::spawn::Spawner>,
) -> JobDone {
    let _ = (host, project, spawner);
    match job {
        Job::Resolve { block_id, seq, .. } => JobDone::Resolved {
            block_id,
            seq,
            result: Err(ReaderError {
                kind: ReaderErrorKind::UnexpectedResponse,
                detail: "S5a red".to_owned(),
            }),
        },
        Job::Copy { block_id, .. } => JobDone::Copied {
            block_id,
            lines: Vec::new(),
        },
    }
}

fn unused(_: BlockDescriptor, _: BodyRequest, _: LoadEvent) -> usize {
    let _ = (
        byte_offset_for_grapheme("", 0),
        grapheme_count(""),
        MAX_CACHED_BODY_BYTES,
    );
    let _: Option<BlockEffect> = None;
    0
}

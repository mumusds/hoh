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

use crate::artifact::{BodySegment, get_range};
use crate::block_action::{
    ActionLayer, Anchor, BlockAction, BlockDescriptor, BlockEffect, BlockKind,
    MAX_CACHED_BODY_BYTES, MAX_IN_FLIGHT_PAGES, Notice, byte_offset_for_grapheme, grapheme_count,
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

/// The product's segments: `GET /v1/artifacts/{artifact_id}` with one byte Range ([`get_range`]) from the host the
/// shell's connection found last (stopped while it is stale, M4-T05 S5a-2).
#[derive(Debug)]
pub(crate) struct HostFetch(pub(crate) Arc<crate::connection::Connection>);

impl SegmentFetch for HostFetch {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        get_range(
            &self.0.host(),
            &segment.artifact_id,
            &segment.sha256,
            start,
            end,
        )
        .map_err(|failure| failure.reader())
    }
}

/// The line under a block whose read met a 403 or was stopped by the stale connection (M4-T05 S5a-2, lead ruling Q2):
/// the ASCII error view names `403 AUTH_REQUIRED`; this says it is the connection's state and what to do.
fn stale_line(error: &LoadError) -> Option<String> {
    matches!(error, LoadError::Reader(e) if e.kind == ReaderErrorKind::Forbidden)
        .then(|| "  连接认证失效（stale）· 在命令面板中选「重新连接」，之后 Enter 重试".to_owned())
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
    /// The lengths of a Focus block's artifact refs `(artifact_id, sha256)`, in body order: its timeline descriptor
    /// names no length, so each is probed with one Range request, the total from Content-Range (lead ruling Q3).
    Probe { refs: Vec<(String, String)> },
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

#[cfg(test)]
impl Job {
    /// The block a job is for (tests).
    pub(crate) fn block_id(&self) -> &str {
        match self {
            Job::Resolve { block_id, .. } | Job::Copy { block_id, .. } => block_id,
        }
    }

    /// The block version a job is for; a copy names none (tests).
    pub(crate) fn seq(&self) -> Option<u64> {
        match self {
            Job::Resolve { seq, .. } => Some(*seq),
            Job::Copy { .. } => None,
        }
    }

    /// The answer `run_job` gives a resolution job, with `result` (tests).
    pub(crate) fn resolved(
        &self,
        result: Result<(Vec<Piece>, Vec<String>), ReaderError>,
    ) -> JobDone {
        match self {
            Job::Resolve { block_id, seq, .. } => JobDone::Resolved {
                block_id: block_id.clone(),
                seq: *seq,
                result,
            },
            Job::Copy { .. } => panic!("a copy is not resolved: {self:?}"),
        }
    }

    /// The answer `run_job` gives a copy job, with `lines` (tests).
    pub(crate) fn copied(&self, lines: Vec<String>) -> JobDone {
        match self {
            Job::Copy { block_id, .. } => JobDone::Copied {
                block_id: block_id.clone(),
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
    /// Bytes held: inline text of the facts and of the reader's bindings, and every loaded body.
    pub(crate) bytes: usize,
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
    /// Known only from a Focus timeline descriptor: the block's own event, once it comes, replaces it.
    provisional: bool,
}

impl Fact {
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
    /// Blocks whose read (a length probe or a body's pages) waits for one of the two read slots, oldest first.
    waiting: Vec<String>,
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
            waiting: Vec::new(),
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

    pub(crate) fn layers(&self) -> &[ActionLayer] {
        self.list.state().action_layers()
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

    #[cfg(test)]
    pub(crate) fn held(&self) -> Held {
        let inline = |pieces: &mut dyn Iterator<Item = &Piece>| -> usize {
            pieces
                .map(|p| match p {
                    Piece::Text { text, .. } => text.len(),
                    Piece::Segment(_) => 0,
                })
                .sum()
        };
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
            .map(|pieces| inline(&mut pieces.iter()))
            .sum();
        let loaded: usize = self
            .facts
            .keys()
            .filter_map(|id| self.list.state().loaded_body(id))
            .map(str::len)
            .sum();
        Held {
            facts: self.facts.len(),
            descriptors: self.list.descriptor_count(),
            versions: self.list.reader().bodies.len(),
            bytes: facts + bound + loaded,
        }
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

    /// Sets a block-state filter (tests: the TUI sets none, so a copy the block state refuses needs one).
    #[cfg(test)]
    pub(crate) fn set_filter(&mut self, filter: crate::block_action::BlockFilter) {
        let _ = self.act(BlockAction::SetFilter(filter));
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
        let block_kind = crate::block_kinds::classify(kind, payload)?;
        let seq_u = u64::try_from(seq).ok()?;
        let block_id = crate::block_kinds::block_identity(project_id, seq, block_kind, payload);
        let run_id = run_id
            .filter(|r| !r.is_empty())
            .or_else(|| payload["run_id"].as_str())
            .map(str::to_owned);
        if self
            .facts
            .get(&block_id)
            .is_some_and(|f| f.seq >= seq_u && !f.provisional)
        {
            return Some(block_id);
        }
        // A fact from a Focus descriptor is replaced whole: the event carries the lengths the descriptor did not.
        let mut fact = match self.facts.remove(&block_id) {
            Some(fact) if !fact.provisional => fact,
            replaced => {
                if replaced.is_some() {
                    self.waiting.retain(|id| *id != block_id);
                }
                Fact {
                    kind: block_kind,
                    run_id: run_id.clone(),
                    seq: seq_u,
                    pieces: BTreeMap::new(),
                    need: None,
                    identity: Vec::new(),
                    provisional: false,
                }
            }
        };
        fact.seq = seq_u;
        if fact.run_id.is_none() {
            fact.run_id = run_id;
        }
        match block_kind {
            BlockKind::Message | BlockKind::Tool => {
                let first = payload["first_offset"].as_u64().unwrap_or(0);
                if let Some(text) = payload["text"].as_str() {
                    fact.pieces.insert(
                        first,
                        Piece::Text {
                            offset: first,
                            text: text.to_owned(),
                        },
                    );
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
                        let mime = r["mime"].as_str();
                        let text = mime.is_none_or(|m| m.starts_with("text/"));
                        if !text {
                            let view = crate::artifact::binary_download_view(
                                &crate::artifact::BinaryDownload {
                                    artifact_id: id.to_owned(),
                                    sha256: sha.to_owned(),
                                    bytes,
                                    media_type: mime.unwrap_or_default().to_owned(),
                                },
                            );
                            for line in view.lines() {
                                if !fact.identity.iter().any(|l| l == line) {
                                    fact.identity.push(line.to_owned());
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
                        offset = offset.saturating_add(bytes);
                    }
                }
            }
            BlockKind::Evidence => {
                fact.pieces.clear();
                fact.identity.clear();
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
            BlockKind::Task if block_id.starts_with("entity:task:") => {
                fact.pieces.clear();
                fact.need = Some(Need::Task {
                    run_id: fact.run_id.clone().unwrap_or_default(),
                    task_id: block_id["entity:task:".len()..].to_owned(),
                });
            }
            // Handoff, decision and a whole plan: the event's own public payload is the body.
            _ => {
                fact.pieces.clear();
                fact.pieces.insert(
                    0,
                    Piece::Text {
                        offset: 0,
                        text: serde_json::to_string_pretty(payload).unwrap_or_default(),
                    },
                );
            }
        }
        let body_len = usize::try_from(fact.body_len()).unwrap_or(usize::MAX);
        let pieces: Vec<Piece> = fact.pieces.values().cloned().collect();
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
        self.list.reader_mut().bind(&block_id, seq_u, pieces);
        self.unresolved.remove(&block_id);
        self.facts.insert(block_id.clone(), fact);
        Some(block_id)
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
        let kind = crate::block_kinds::classify(&descriptor.kind, &Value::Null)?;
        let block_id = descriptor.block_id.clone();
        if self.knows(&block_id) {
            return Some(block_id);
        }
        if !matches!(kind, BlockKind::Message | BlockKind::Tool) {
            return None;
        }
        let refs: Vec<(String, String)> = descriptor
            .refs
            .iter()
            .filter(|r| r.ref_type == "artifact")
            .filter_map(|r| Some((r.id.clone(), r.sha256.clone()?)))
            .collect();
        let seq = u64::try_from(descriptor.seq).ok()?;
        if refs.is_empty() || block_id.is_empty() {
            return None;
        }
        self.list.upsert(
            BlockDescriptor {
                block_id: block_id.clone(),
                kind,
                run_id: descriptor.run_id.clone(),
                seq,
            },
            0,
        );
        self.list.reader_mut().bind(&block_id, seq, Vec::new());
        self.facts.insert(
            block_id.clone(),
            Fact {
                kind,
                run_id: descriptor.run_id.clone(),
                seq,
                pieces: BTreeMap::new(),
                need: Some(Need::Probe { refs }),
                identity: Vec::new(),
                provisional: true,
            },
        );
        self.knows(&block_id).then_some(block_id)
    }

    /// Reads out now: the bounded list's pages and the length probes. Together never more than two.
    fn reads_in_flight(&self) -> usize {
        self.list.in_flight().len()
            + self
                .resolving
                .iter()
                .filter(|id| {
                    self.facts
                        .get(*id)
                        .is_some_and(|f| matches!(f.need, Some(Need::Probe { .. })))
                })
                .count()
    }

    /// Start the reads that waited for a slot, oldest first, while a slot is free.
    fn start_waiting(&mut self) {
        while self.reads_in_flight() < MAX_IN_FLIGHT_PAGES && !self.waiting.is_empty() {
            let id = self.waiting.remove(0);
            self.load(&id);
        }
    }

    /// Select `block_id` (a click, or Up/Down through the view's order). The folding of every block is kept.
    pub(crate) fn select(&mut self, block_id: &str) {
        if self.knows(block_id) {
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
        self.load(&id);
    }

    /// Read the selected block again after a failure; nothing when it did not fail.
    pub(crate) fn retry(&mut self) {
        let Some(id) = self.anchored() else {
            return;
        };
        if self.unresolved.contains_key(&id)
            || matches!(self.list.body_load(&id), Some(BodyLoad::Failed(_)))
        {
            self.load(&id);
        }
    }

    /// Start what the body of `block_id` needs: its resolution, else its first page. A loaded or loading body is
    /// left as it is; a body above the cache bound is not read (its rows name the bound, lead ruling Q7).
    fn load(&mut self, block_id: &str) {
        let Some(fact) = self.facts.get(block_id) else {
            return;
        };
        let probe = matches!(fact.need, Some(Need::Probe { .. }));
        let page = fact.need.is_none()
            && !fact.binary()
            && matches!(
                self.list.body_load(block_id),
                Some(BodyLoad::Idle | BodyLoad::Failed(_))
            )
            && fact.body_len() <= MAX_CACHED_BODY_BYTES as u64;
        if ((probe && !self.resolving.contains(block_id)) || page)
            && self.reads_in_flight() >= MAX_IN_FLIGHT_PAGES
        {
            // Two reads are out: this one waits for a slot (lead ruling Q3: within the 2-in-flight bound).
            if !self.waiting.iter().any(|id| id == block_id) {
                self.waiting.push(block_id.to_owned());
            }
            return;
        }
        self.waiting.retain(|id| id != block_id);
        if let Some(need) = fact.need.clone() {
            if !self.resolving.contains(block_id) {
                self.unresolved.remove(block_id);
                self.resolving.insert(block_id.to_owned());
                self.jobs.push(Job::Resolve {
                    block_id: block_id.to_owned(),
                    seq: fact.seq,
                    need,
                });
            }
            return;
        }
        if fact.binary() {
            return;
        }
        if let BodyRequest::Loaded { notices } = self.list.request_body(block_id) {
            self.notices(&notices);
        }
    }

    pub(crate) fn fold(&mut self) {
        if self.anchored().is_some() {
            self.act(BlockAction::Collapse);
        }
    }

    pub(crate) fn full(&mut self) {
        let Some(id) = self.anchored() else {
            return;
        };
        self.act(BlockAction::Fullscreen);
        self.load(&id);
    }

    /// Esc: leave exactly one block action layer. False when there was none.
    pub(crate) fn back(&mut self) -> bool {
        if self.layers().is_empty() {
            return false;
        }
        self.act(BlockAction::Return);
        true
    }

    /// The full-text search of the selected block: run now when its body is loaded, else once it is.
    pub(crate) fn search_for(&mut self, query: &str) {
        let Some(id) = self.anchored() else {
            return;
        };
        if query.is_empty() {
            return;
        }
        if self.list.state().loaded_body(&id).is_some() {
            self.act(BlockAction::Search(query.to_owned()));
        } else {
            self.pending_search = Some((id.clone(), query.to_owned()));
            self.load(&id);
        }
    }

    pub(crate) fn next_match(&mut self, forward: bool) {
        if self.anchored().is_none() {
            return;
        }
        let action = if forward {
            BlockAction::NextMatch
        } else {
            BlockAction::PrevMatch
        };
        // At the end of a bounded window the next window is scanned first (CR-028 section 2).
        let before = self.search().and_then(|s| s.current_index());
        self.act(action.clone());
        let after = self.search().and_then(|s| s.current_index());
        if forward && before == after && self.search().is_some_and(|s| s.next_cursor().is_some()) {
            self.act(BlockAction::ContinueSearch);
        }
    }

    /// PageUp/PageDown inside the selected expanded or fullscreen block. False when it is neither (the list scrolls).
    pub(crate) fn page(&mut self, forward: bool) -> bool {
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
        let lines = if full {
            FULLSCREEN_LINES
        } else {
            EXPANDED_LINES
        };
        let offset = self.anchor().map_or(0, |a| a.grapheme_offset);
        let delta = if forward {
            let start = byte_offset_for_grapheme(body, offset);
            let window: String = body[start..].split_inclusive('\n').take(lines).collect();
            grapheme_count(&window).max(1) as isize
        } else {
            let start = byte_offset_for_grapheme(body, offset);
            let before = &body[..start];
            let mut cut = before.len();
            for _ in 0..=lines {
                match before[..cut].rfind('\n') {
                    Some(at) => cut = at,
                    None => {
                        cut = 0;
                        break;
                    }
                }
            }
            let from = if cut == 0 { 0 } else { cut + 1 };
            // `0 - n`, not `-n`: a negation's overflow check names `isize::MIN`, a constant the UI glyph
            // inventory's MIR scan does not accept (crates/hoh-client/tests/ui_glyph_inventory.rs EXTERNAL_CONSTS).
            0 - grapheme_count(&before[from..]).max(1) as isize
        };
        self.act(BlockAction::ScrollGraphemes(delta));
        true
    }

    /// Copy the selected block's public plain text to a file under `.hoh/exports` (CR-028 section 4).
    pub(crate) fn copy(&mut self) {
        let Some(id) = self.anchored() else {
            return;
        };
        let Some(Some(BlockEffect::RequestCopy(request))) = Some(self.act(BlockAction::Copy))
        else {
            return;
        };
        self.copy_block(&request.block_id);
        let _ = id;
    }

    fn copy_block(&mut self, block_id: &str) {
        let Some(fact) = self.facts.get(block_id) else {
            return;
        };
        if fact.need.is_some() {
            self.pending_copy.insert(block_id.to_owned());
            self.load(block_id);
            return;
        }
        let pieces: Vec<&Piece> = fact.pieces.values().collect();
        let source = if !pieces.is_empty() && pieces.iter().all(|p| matches!(p, Piece::Segment(_)))
        {
            CopySource::Segments(
                pieces
                    .iter()
                    .filter_map(|p| match p {
                        Piece::Segment(segment) => Some(segment.clone()),
                        Piece::Text { .. } => None,
                    })
                    .collect(),
            )
        } else if let Some(body) = self.list.state().loaded_body(block_id) {
            CopySource::Text(body.to_owned())
        } else if pieces.iter().all(|p| matches!(p, Piece::Text { .. })) {
            let mut text = String::new();
            for piece in &pieces {
                if let Piece::Text { text: part, .. } = piece {
                    text.push_str(part);
                }
            }
            CopySource::Text(text)
        } else {
            // Mixed inline and segment pieces not read yet: read the body first, then copy it.
            self.pending_copy.insert(block_id.to_owned());
            self.load(block_id);
            return;
        };
        self.results.remove(block_id);
        self.jobs.push(Job::Copy {
            block_id: block_id.to_owned(),
            source,
        });
    }

    /// Answers of the reader: bodies loaded or failed. True when something changed.
    pub(crate) fn poll(&mut self) -> bool {
        let events = self.list.poll();
        let changed = !events.is_empty();
        for event in events {
            match event {
                LoadEvent::Loaded {
                    block_id, notices, ..
                } => {
                    self.notices(&notices);
                    if let Some((id, query)) = self.pending_search.take() {
                        if id == block_id && self.anchored().as_deref() == Some(id.as_str()) {
                            self.act(BlockAction::Search(query));
                        } else if id != block_id {
                            self.pending_search = Some((id, query));
                        }
                    }
                    if self.pending_copy.remove(&block_id) {
                        self.copy_block(&block_id);
                    }
                }
                LoadEvent::Failed {
                    block_id, error, ..
                } => {
                    self.pending_copy.remove(&block_id);
                    // Only a reclaimed object of the selected block is unrecoverable (lead ruling Q9); any other
                    // failure stays in its own block with retry and return (LOW7-R-107).
                    if let LoadError::Reader(err) = &error
                        && err.kind == ReaderErrorKind::NotFound
                        && err.detail.contains("(collected)")
                        && self.anchor().is_some_and(|a| a.block_id == block_id)
                    {
                        self.act(BlockAction::MarkUnrecoverable(block_id.clone()));
                        self.facts.remove(&block_id);
                        self.results.remove(&block_id);
                    }
                }
                LoadEvent::Discarded { .. } => {}
            }
        }
        self.start_waiting();
        changed
    }

    /// A job's result.
    pub(crate) fn done(&mut self, done: JobDone) {
        match done {
            JobDone::Resolved {
                block_id,
                seq,
                result,
            } => {
                self.resolving.remove(&block_id);
                // A result for a version since replaced, or for a block its own event gave meanwhile, is dropped.
                let Some(fact) = self
                    .facts
                    .get_mut(&block_id)
                    .filter(|f| f.seq == seq && f.need.is_some())
                else {
                    self.start_waiting();
                    return;
                };
                match result {
                    Ok((pieces, identity)) => {
                        fact.need = None;
                        fact.provisional = false;
                        fact.identity = identity;
                        fact.pieces = pieces.into_iter().map(|p| (p.offset(), p)).collect();
                        let len = usize::try_from(fact.body_len()).unwrap_or(usize::MAX);
                        let pieces: Vec<Piece> = fact.pieces.values().cloned().collect();
                        self.list.set_body_len(&block_id, seq, len);
                        self.list.reader_mut().bind(&block_id, seq, pieces);
                        if self.pending_copy.remove(&block_id) {
                            self.copy_block(&block_id);
                        }
                        if self.is_expanded(&block_id)
                            || self.fullscreen() == Some(block_id.as_str())
                            || self
                                .pending_search
                                .as_ref()
                                .is_some_and(|(id, _)| *id == block_id)
                        {
                            self.load(&block_id);
                        }
                    }
                    Err(error) => {
                        self.pending_copy.remove(&block_id);
                        self.unresolved.insert(block_id, LoadError::Reader(error));
                    }
                }
                self.start_waiting();
            }
            JobDone::Copied { block_id, lines } => {
                self.results.insert(block_id, lines);
            }
        }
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

    /// The rows drawn after a block's own rows: a failure's one-line marker when folded, its error view, body window,
    /// search position and copy result when expanded. Empty for a folded block that has nothing to say.
    pub(crate) fn rows(&self, block_id: &str, lines: usize) -> Vec<String> {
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
                rows.push(format!("  读取失败 {label} · Enter 重试"));
                rows.extend(stale_line(error));
            }
            rows.extend(
                self.results
                    .get(block_id)
                    .into_iter()
                    .flatten()
                    .map(|l| format!("  {l}")),
            );
            return rows;
        }
        rows.push(format!(
            "  展开 {} {} · Space 折叠 · Esc 返回",
            fact.kind.as_str(),
            crate::tui::fold::visible(block_id)
        ));
        rows.extend(self.content(block_id, fact, error.as_ref(), lines));
        rows
    }

    fn content(
        &self,
        block_id: &str,
        fact: &Fact,
        error: Option<&LoadError>,
        lines: usize,
    ) -> Vec<String> {
        let mut rows: Vec<String> = fact.identity.iter().map(|l| format!("  {l}")).collect();
        if let Some(error) = error {
            let candidate = fact
                .identity
                .iter()
                .find_map(|l| l.strip_prefix("candidate "));
            rows.extend(
                crate::block_ui::block_error_view(block_id, candidate, error)
                    .lines()
                    .map(|l| format!("  {l}")),
            );
            rows.extend(stale_line(error));
        } else if self.waiting.iter().any(|id| id == block_id) {
            rows.push("  等待读取槽位（同时最多 2 个读取）".to_owned());
        } else if matches!(fact.need, Some(Need::Probe { .. }))
            && !self.resolving.contains(block_id)
        {
            rows.push("  未读取 · Enter 展开（先探测长度）".to_owned());
        } else if self.resolving.contains(block_id) || fact.need.is_some() {
            rows.push("  解析中（只读查询）".to_owned());
        } else if fact.binary() {
            // The metadata and the download action are among the identity lines; no byte of it is shown.
        } else {
            let len = fact.body_len();
            match self.list.body_load(block_id) {
                Some(BodyLoad::Loaded) => {
                    if let Some(body) = self.list.state().loaded_body(block_id) {
                        let start = match (self.search(), self.anchor()) {
                            (Some(search), _) if search.block_id() == block_id => search
                                .current_match()
                                .map_or(0, |m| m.grapheme_offset),
                            (_, Some(anchor)) if anchor.block_id == block_id => anchor.grapheme_offset,
                            _ => 0,
                        };
                        let from = byte_offset_for_grapheme(body, start);
                        rows.extend(
                            visible_lines(&body[from..])
                                .into_iter()
                                .take(lines)
                                .map(|l| format!("  {l}")),
                        );
                        if body.is_empty() {
                            rows.push("  （正文为空）".to_owned());
                        }
                    }
                }
                Some(BodyLoad::Loading { received, .. }) => {
                    rows.push(format!("  读取中 {received}/{len} 字节"));
                }
                _ if len > MAX_CACHED_BODY_BYTES as u64 => rows.push(format!(
                    "  正文 {len} 字节，超过 4 MiB 缓存上限：本版本不在终端分页显示（S5b），y 仍可复制到文件"
                )),
                _ => rows.push("  未读取 · Enter 展开".to_owned()),
            }
        }
        if let Some(search) = self.search().filter(|s| s.block_id() == block_id) {
            rows.push(match search.current_match() {
                Some(m) => format!(
                    "  搜索 {} · 字节 {} · n 下一处 · N 上一处",
                    crate::tui::fold::visible(search.query()),
                    m.byte_offset
                ),
                None => format!(
                    "  搜索 {} · 无匹配",
                    crate::tui::fold::visible(search.query())
                ),
            });
        }
        rows.extend(
            self.results
                .get(block_id)
                .into_iter()
                .flatten()
                .map(|l| format!("  {l}")),
        );
        rows
    }

    /// The body window of the fullscreen block, with its header.
    pub(crate) fn fullscreen_rows(&self) -> Option<(String, Vec<String>)> {
        let id = self.fullscreen()?.to_owned();
        let fact = self.facts.get(&id)?;
        let mut rows = vec![format!(
            "全屏 {} {} · Esc 返回",
            fact.kind.as_str(),
            crate::tui::fold::visible(&id)
        )];
        rows.extend(self.content(&id, fact, self.error(&id).as_ref(), FULLSCREEN_LINES));
        Some((id, rows))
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
        Job::Resolve {
            block_id,
            seq,
            need,
        } => JobDone::Resolved {
            block_id,
            seq,
            result: match need {
                Need::Evidence {
                    run_id,
                    evidence_id,
                    sha256s,
                } => resolve_evidence(host, &run_id, &evidence_id, &sha256s),
                Need::Task { run_id, task_id } => resolve_task(host, &run_id, &task_id),
                Need::Probe { refs } => resolve_probe(host, &refs),
            },
        },
        Job::Copy { block_id, source } => {
            let lines = match project {
                None => vec![
                    "status error".to_owned(),
                    "没有项目，无法复制到文件".to_owned(),
                ],
                Some(project) => copy_lines(project, host, spawner, &source),
            };
            JobDone::Copied { block_id, lines }
        }
    }
}

/// `ui.clipboard` read again at copy time (lead ruling Q6 b): a value other than `file` is refused in place, before
/// any file, and nothing is written to the terminal but the refusal's text.
fn copy_lines(
    project: &std::path::Path,
    host: &HostInfo,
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
    let result = match source {
        CopySource::Text(text) => {
            crate::block_export::export_plain_text(project, spawner, &clipboard, text)
        }
        CopySource::Segments(segments) => {
            crate::block_export::export_segments(project, host, spawner, &clipboard, segments)
        }
    };
    crate::block_export::export_status_view(&result)
        .lines()
        .map(crate::tui::fold::visible)
        .collect()
}

/// The evidence record of `evidence_id`, bound to its own candidate (never a same-named file of another one) and to
/// one of the artifacts its event named; its single segment and its identity lines (candidate, evidence, state).
fn resolve_evidence(
    host: &HostInfo,
    run_id: &str,
    evidence_id: &str,
    sha256s: &[String],
) -> Result<(Vec<Piece>, Vec<String>), ReaderError> {
    let mut cursor: Option<String> = None;
    for _ in 0..1_000 {
        let page = crate::block_ui::list_evidence(host, run_id, None, None, 100, cursor.as_deref())
            .map_err(|f| f.reader())?;
        if let Some(item) = page.items.iter().find(|i| i.evidence_id == evidence_id) {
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
            let text = art.mime.starts_with("text/") || art.mime.contains("json");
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
            if !text {
                // Registered as binary (the product's evidence record object is): its metadata and the download
                // action, never its bytes (AC-012-02).
                identity.extend(
                    crate::artifact::binary_download_view(&crate::artifact::BinaryDownload {
                        artifact_id: art.artifact_id.clone(),
                        sha256: art.sha256.clone(),
                        bytes: art.bytes,
                        media_type: art.mime.clone(),
                    })
                    .lines()
                    .map(str::to_owned),
                );
            }
            return Ok((vec![Piece::Segment(resolved.segment)], identity));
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
    Err(ReaderError {
        kind: ReaderErrorKind::UnexpectedResponse,
        detail: "evidence cursor did not end".to_owned(),
    })
}

/// A Focus block's segments: each artifact ref probed once for its length (one `Range: bytes=0-0` each, one after the
/// other), laid end to end in the order the descriptor names them. A public message or tool body is text.
fn resolve_probe(
    host: &HostInfo,
    refs: &[(String, String)],
) -> Result<(Vec<Piece>, Vec<String>), ReaderError> {
    let mut pieces = Vec::with_capacity(refs.len());
    let mut offset = 0u64;
    for (artifact_id, sha256) in refs {
        let len = crate::artifact::probe_length(host, artifact_id, sha256)
            .map_err(|failure| failure.reader())?;
        pieces.push(Piece::Segment(BodySegment {
            artifact_id: artifact_id.clone(),
            sha256: sha256.clone(),
            first_offset: offset,
            len,
            text: true,
        }));
        offset = offset.saturating_add(len);
    }
    Ok((pieces, Vec::new()))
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

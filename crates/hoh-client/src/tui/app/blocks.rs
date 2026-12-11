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
    MAX_CACHED_BODY_BYTES, MAX_IN_FLIGHT_PAGES, Notice, byte_offset_for_grapheme,
};
use crate::block_cache::{
    BlockList, BodyLoad, BodyRequest, LoadError, LoadEvent, PageReader, PageRequest, ReaderError,
    ReaderErrorKind, RequestId,
};
use crate::client::HostInfo;
use crate::tui::block_queue::BlockQueue;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// Rows of a body an in-list expansion shows at once at most (lead ruling Q16: at most one pane).
pub(super) const EXPANDED_LINES: usize = 12;

/// Where the bytes of one artifact segment come from: the host's Range route in the product, a fake in the tests.
pub(crate) trait SegmentFetch: Send + Sync + std::fmt::Debug {
    /// Bytes `start..=end` of `segment`'s object, checked against its sha256 (ETag) and Content-Range.
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError>;
    /// Whether [`SegmentFetch::range`] answers at once (a test's fake): the reader then answers in `start`.
    fn immediate(&self) -> bool {
        false
    }
    /// The committed events `seqs` (increasing) of `run_id` (the project's scope for None), each handed to `take` in
    /// seq order (DC-T05S5A-MEM MEM-3): red-commit stub (tests only), built in the implementation commit.
    #[cfg(test)]
    fn replay(
        &self,
        _run_id: Option<&str>,
        _seqs: &[u64],
        _take: &mut dyn FnMut(&Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        Err(ReaderError {
            kind: ReaderErrorKind::Transport,
            detail: "replay: not built yet (red commit)".to_owned(),
        })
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
/// a page that needs a segment is a job of the blocks' one queue (DC-T05S5A-FIX1 rule 1), which ends with that one
/// answer. The reader belongs to one block-state generation: a reset replaces it, and the answers of its jobs still
/// running go to dropped receivers (rule 2).
#[derive(Debug)]
pub(crate) struct BodyReader {
    fetch: Arc<dyn SegmentFetch>,
    queue: BlockQueue,
    generation: u64,
    /// The pieces of each body being read, its block's latest version only, bound while its pages are read (rule 3).
    bodies: BTreeMap<String, (u64, Vec<Piece>)>,
    ready: BTreeMap<RequestId, Result<Vec<u8>, ReaderError>>,
    pending: BTreeMap<RequestId, Receiver<Result<Vec<u8>, ReaderError>>>,
}

impl BodyReader {
    fn new(fetch: Arc<dyn SegmentFetch>, queue: BlockQueue, generation: u64) -> Self {
        Self {
            fetch,
            queue,
            generation,
            bodies: BTreeMap::new(),
            ready: BTreeMap::new(),
            pending: BTreeMap::new(),
        }
    }

    /// The pieces of `block_id` at version `seq`, by increasing offset, for the read that starts now. They replace any
    /// earlier version's.
    fn bind(&mut self, block_id: &str, seq: u64, mut pieces: Vec<Piece>) {
        pieces.sort_by_key(Piece::offset);
        self.bodies.insert(block_id.to_owned(), (seq, pieces));
    }

    /// The read of `block_id` at version `seq` ended: its pieces are not kept here.
    fn unbind(&mut self, block_id: &str, seq: u64) {
        if self
            .bodies
            .get(block_id)
            .is_some_and(|(bound, _)| *bound == seq)
        {
            self.bodies.remove(block_id);
        }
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
            .get(&request.block_id)
            .filter(|(seq, _)| *seq == request.seq)
            .map(|(_, pieces)| pieces.clone())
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
        // A job the queue drops (closed, or of an older generation) drops its sender: the page fails as unanswered.
        self.queue.submit(
            self.generation,
            Box::new(move || {
                let _ = tx.send(read_pieces(fetch.as_ref(), &pieces, start, end));
            }),
        );
        self.pending.insert(request.id, rx);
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

/// What a copy exports: the block's public plain text, whole, from its pieces and never from the display cache
/// (DC-T05S5A-FIX1 rule 7): inline text only, segments only, or both in offset order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CopySource {
    Text(String),
    Segments(Vec<BodySegment>),
    Parts(Vec<crate::block_export::ExportPart>),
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

#[cfg(test)]
impl Job {
    /// The bytes of body text a job carries (tests).
    pub(crate) fn body_bytes(&self) -> usize {
        match self {
            Job::Resolve { .. } => 0,
            Job::Copy { source, .. } => match source {
                CopySource::Text(text) => text.len(),
                CopySource::Segments(_) => 0,
                CopySource::Parts(parts) => parts
                    .iter()
                    .map(|p| match p {
                        crate::block_export::ExportPart::Text { text, .. } => text.len(),
                        crate::block_export::ExportPart::Segment(_) => 0,
                    })
                    .sum(),
            },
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
    /// Bytes held: inline text of the facts and of the reader's bindings, every loaded body, the reservations of the
    /// loads in progress and the body bytes of the queued copies.
    pub(crate) bytes: usize,
    /// The list's ledger (`BlockList::body_bytes`).
    pub(crate) ledger: usize,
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
    /// Blocks whose copy job is out.
    copying: BTreeSet<String>,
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
    /// The selected block's window as the last frame drew it: the page steps' geometry (rule 4).
    drawn: std::cell::Cell<Option<(u64, Drawn)>>,
    /// The window of the selected block follows the search's current match until a page step moves it.
    follow_match: bool,
}

/// What waits for a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wait {
    Load(String),
    Copy(String),
}

impl Default for Blocks {
    fn default() -> Self {
        Self::new(Arc::new(NoHost))
    }
}

/// The rows a body shows from byte `from`, ASCII-safe for the terminal (a control byte becomes its visible token),
/// cut at `width` cells (a line break ends a row too), at most `rows` of them; and the graphemes those rows took,
/// line breaks included (DC-T05S5A-FIX1 rule 4: the window drawn is the page).
fn window(body: &str, from: usize, width: usize, rows: usize) -> (Vec<String>, usize) {
    use unicode_segmentation::UnicodeSegmentation as _;
    let width = width.max(1);
    let (mut out, mut row, mut cells, mut taken) = (Vec::new(), String::new(), 0usize, 0usize);
    for g in body[from..].graphemes(true) {
        if out.len() >= rows {
            return (out, taken);
        }
        if g == "\n" || g == "\r\n" {
            out.push(std::mem::take(&mut row));
            cells = 0;
            taken += 1;
            continue;
        }
        let shown = crate::tui::fold::visible(g);
        let w: usize = shown.graphemes(true).map(crate::tui::editor::cells).sum();
        if cells > 0 && cells + w > width {
            out.push(std::mem::take(&mut row));
            cells = 0;
            if out.len() >= rows {
                return (out, taken);
            }
        }
        row.push_str(&shown);
        cells += w;
        taken += 1;
    }
    if out.len() < rows {
        out.push(row);
    }
    (out, taken)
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

/// The grapheme index where each row of `body` starts when it is cut at `width` cells from its start (the grid the
/// page steps keep to).
fn row_starts(body: &str, width: usize) -> Vec<usize> {
    use unicode_segmentation::UnicodeSegmentation as _;
    let width = width.max(1);
    let (mut starts, mut cells) = (vec![0usize], 0usize);
    for (i, g) in body.graphemes(true).enumerate() {
        if g == "\n" || g == "\r\n" {
            starts.push(i + 1);
            cells = 0;
            continue;
        }
        let w: usize = crate::tui::fold::visible(g)
            .graphemes(true)
            .map(crate::tui::editor::cells)
            .sum();
        if cells > 0 && cells + w > width {
            starts.push(i);
            cells = 0;
        }
        cells += w;
    }
    note_row_starts(starts.len());
    starts
}

/// The window of the selected block drawn last: where it started, its width, its rows and the graphemes they took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Drawn {
    start: usize,
    width: usize,
    rows: usize,
    taken: usize,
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
            resolving: BTreeSet::new(),
            results: BTreeMap::new(),
            pending_search: None,
            pending_copy: BTreeSet::new(),
            copying: BTreeSet::new(),
            waiting: Vec::new(),
            jobs: Vec::new(),
            notes: Vec::new(),
            generation,
            queue,
            settled,
            drawn: std::cell::Cell::new(None),
            follow_match: false,
        }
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
    /// facts, selection, expansion, fullscreen, search, queued jobs), the queue drops the queued jobs of the older
    /// generation, and an answer of that generation is dropped when it comes. The fetch and the queue stay.
    pub(crate) fn reset(&mut self) {
        let generation = self.generation + 1;
        self.queue.drop_older(generation);
        let fetch = self.list.reader().fetch.clone();
        *self = Self::fresh(fetch, self.queue.clone(), generation, self.settled);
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
        } else if self.resolving.contains(&id) || fact.is_some_and(|f| f.need.is_some()) {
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

    fn waits(&self, block_id: &str) -> bool {
        self.waiting
            .iter()
            .any(|w| matches!(w, Wait::Load(id) if id == block_id))
    }

    fn tag(&self, block_id: &str, fact: &Fact) -> Tag {
        Tag {
            generation: self.generation,
            run_id: fact.run_id.clone(),
            block_id: block_id.to_owned(),
            seq: fact.seq,
        }
    }

    /// The inline bytes a fact keeps: they count against the list's byte bound (rule 3).
    fn retained(fact: &Fact) -> usize {
        fact.pieces
            .values()
            .map(|p| match p {
                Piece::Text { text, .. } => text.len(),
                Piece::Segment(_) => 0,
            })
            .sum()
    }

    /// Whatever the blocks keep for a descriptor the list dropped leaves with it (rule 3). A job out for it still
    /// counts in flight until its answer comes (and is dropped).
    fn forget_dropped(&mut self) {
        for id in self.list.take_dropped() {
            self.facts.remove(&id);
            self.unresolved.remove(&id);
            self.results.remove(&id);
            self.pending_copy.remove(&id);
            self.waiting
                .retain(|w| !matches!(w, Wait::Load(x) | Wait::Copy(x) if *x == id));
            if self
                .pending_search
                .as_ref()
                .is_some_and(|(pending, _)| *pending == id)
            {
                self.pending_search = None;
            }
            self.list.reader_mut().bodies.remove(&id);
        }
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
            bytes: facts + bound + loaded + self.list.reserved_bytes() + copies,
            ledger: self.list.body_bytes(),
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
        self.facts
            .get(block_id)
            .map(|f| {
                f.pieces
                    .iter()
                    .filter(|(_, p)| matches!(p, Piece::Text { .. }))
                    .map(|(o, _)| *o)
                    .collect()
            })
            .unwrap_or_default()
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
                    self.waiting
                        .retain(|w| !matches!(w, Wait::Load(id) if *id == block_id));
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
                fact.identity.clear();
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
        self.unresolved.remove(&block_id);
        // The fact is kept only while the list keeps the block, and its inline bytes count against the list's bound.
        if self.list.state().descriptor(&block_id).is_some() {
            let retained = Self::retained(&fact);
            self.facts.insert(block_id.clone(), fact);
            self.list.set_retained(&block_id, seq_u, retained);
        }
        self.forget_dropped();
        Some(block_id)
    }

    /// A committed `plan.imported` (DC-T05S5A-FIX1 rule 6): one task block per task of its payload
    /// ([`crate::block_kinds::block_identities`]), each the same block as its task's later `task.*` events, its body
    /// read through the tasks route. Returns each block with its row's text, in the payload's order.
    pub(crate) fn observe_plan(
        &mut self,
        project_id: &str,
        run_id: Option<&str>,
        seq: i64,
        payload: &Value,
    ) -> Vec<(String, String)> {
        let ids = crate::block_kinds::block_identities(project_id, seq, BlockKind::Task, payload);
        let tasks = payload["tasks"].as_array().cloned().unwrap_or_default();
        let mut rows = Vec::new();
        for task in tasks
            .iter()
            .filter(|t| t["task_id"].as_str().is_some_and(|id| !id.is_empty()))
        {
            let Some(id) = self.observe(project_id, run_id, seq, "plan.imported", task) else {
                continue;
            };
            if !ids.contains(&id) {
                continue;
            }
            let text = format!(
                "  任务 {} · {} · {}",
                crate::tui::fold::visible(task["task_id"].as_str().unwrap_or_default()),
                crate::tui::fold::visible(task["title"].as_str().unwrap_or_default()),
                crate::tui::fold::visible(task["state"].as_str().unwrap_or_default())
            );
            rows.push((id, text));
        }
        rows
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
        self.forget_dropped();
        self.list.state().descriptor(&block_id)?;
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

    /// Jobs out now: the bounded list's pages, the resolutions (evidence, task, length probes) and the copies.
    /// Together never more than two (DC-T05S5A-FIX1 rule 1).
    fn in_flight_now(&self) -> usize {
        self.list.in_flight().len() + self.resolving.len() + self.copying.len()
    }

    /// Start what waited for a slot, oldest first, while a slot is free.
    fn start_waiting(&mut self) {
        while self.in_flight_now() < MAX_IN_FLIGHT_PAGES && !self.waiting.is_empty() {
            match self.waiting.remove(0) {
                Wait::Load(id) => self.load(&id),
                Wait::Copy(id) => self.copy_block(&id),
            }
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
        let resolve = fact.need.is_some() && !self.resolving.contains(block_id);
        let page = fact.need.is_none()
            && !fact.binary()
            && matches!(
                self.list.body_load(block_id),
                Some(BodyLoad::Idle | BodyLoad::Failed(_))
            )
            && fact.body_len() <= MAX_CACHED_BODY_BYTES as u64;
        if (resolve || page) && self.in_flight_now() >= MAX_IN_FLIGHT_PAGES {
            // Two jobs are out: this one waits for a slot, first in first out (rule 1; lead ruling Q3).
            if !self.waits(block_id) {
                self.waiting.push(Wait::Load(block_id.to_owned()));
            }
            return;
        }
        self.waiting
            .retain(|w| !matches!(w, Wait::Load(id) if id == block_id));
        if let Some(need) = fact.need.clone() {
            if resolve {
                let tag = self.tag(block_id, fact);
                self.unresolved.remove(block_id);
                self.resolving.insert(block_id.to_owned());
                self.jobs.push(Job::Resolve { tag, need });
            }
            return;
        }
        if !page {
            return;
        }
        // The pieces are bound for this read only (rule 3).
        let (seq, pieces) = (fact.seq, fact.pieces.values().cloned().collect());
        self.list.reader_mut().bind(block_id, seq, pieces);
        match self.list.request_body(block_id) {
            BodyRequest::Loaded { notices } => {
                self.list.reader_mut().unbind(block_id, seq);
                self.notices(&notices);
            }
            BodyRequest::Started { .. } | BodyRequest::Loading { .. } => {}
            BodyRequest::Refused(_) => self.list.reader_mut().unbind(block_id, seq),
        }
        self.forget_dropped();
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
        self.follow_match = true;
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
        self.follow_match = true;
        // At the end of a bounded window the next window is scanned first (CR-028 section 2).
        let before = self.search().and_then(|s| s.current_index());
        self.act(action.clone());
        let after = self.search().and_then(|s| s.current_index());
        if forward && before == after && self.search().is_some_and(|s| s.next_cursor().is_some()) {
            self.act(BlockAction::ContinueSearch);
        }
    }

    /// PageUp/PageDown inside the selected expanded or fullscreen block, by the window the last frame drew (rule 4):
    /// forward to the grapheme after its last row (never past the body's last row), back by as many rows of the body's
    /// row grid. False when the block is neither expanded nor fullscreen (the list scrolls).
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
        let seq = self.facts.get(&id).map_or(0, |f| f.seq);
        let Some(drawn) = self
            .drawn
            .get()
            .filter(|(drawn_seq, _)| *drawn_seq == seq)
            .map(|(_, drawn)| drawn)
        else {
            return true;
        };
        let grid = row_starts(body, drawn.width);
        let target = if forward {
            let last = grid.last().copied().unwrap_or(0);
            (drawn.start + drawn.taken).min(last).max(drawn.start)
        } else {
            let at = grid
                .partition_point(|start| *start <= drawn.start)
                .saturating_sub(1);
            grid[at.saturating_sub(drawn.rows.max(1))]
        };
        let offset = self.anchor().map_or(0, |a| a.grapheme_offset);
        // `0 - n`, not `-n`: a negation's overflow check names `isize::MIN`, a constant the UI glyph inventory's MIR
        // scan does not accept (crates/hoh-client/tests/ui_glyph_inventory.rs EXTERNAL_CONSTS).
        let delta = if target >= offset {
            (target - offset) as isize
        } else {
            0 - (offset - target) as isize
        };
        self.follow_match = false;
        if delta != 0 {
            self.act(BlockAction::ScrollGraphemes(delta));
        }
        true
    }

    /// Copy the selected block's public plain text to a file under `.hoh/exports` (CR-028 section 4). A copy the block
    /// state does not ask for is refused in the block, never a silent no-op (DC-T05S5A-FIX1 rule 7).
    pub(crate) fn copy(&mut self) {
        let Some(id) = self.anchored() else {
            return;
        };
        match self.act(BlockAction::Copy) {
            Some(BlockEffect::RequestCopy(request)) => self.copy_block(&request.block_id),
            _ => {
                self.results.insert(
                    id,
                    vec![
                        "status error".to_owned(),
                        "复制被拒绝：没有可复制的正文".to_owned(),
                    ],
                );
            }
        }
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
        if self.in_flight_now() >= MAX_IN_FLIGHT_PAGES {
            // Two jobs are out: the copy waits for a slot, first in first out, once per block (rule 1).
            let wait = Wait::Copy(block_id.to_owned());
            if !self.waiting.contains(&wait) {
                self.waiting.push(wait);
            }
            return;
        }
        // The pieces in offset order, whatever the body's size, never the display cache (rule 7).
        let pieces: Vec<&Piece> = fact.pieces.values().collect();
        let source = if pieces.iter().all(|p| matches!(p, Piece::Text { .. })) {
            let mut text = String::new();
            for piece in &pieces {
                if let Piece::Text { text: part, .. } = piece {
                    text.push_str(part);
                }
            }
            CopySource::Text(text)
        } else if pieces.iter().all(|p| matches!(p, Piece::Segment(_))) {
            CopySource::Segments(
                pieces
                    .iter()
                    .filter_map(|p| match p {
                        Piece::Segment(segment) => Some(segment.clone()),
                        Piece::Text { .. } => None,
                    })
                    .collect(),
            )
        } else {
            CopySource::Parts(
                pieces
                    .iter()
                    .map(|p| match p {
                        Piece::Text { offset, text } => crate::block_export::ExportPart::Text {
                            offset: *offset,
                            text: text.clone(),
                        },
                        Piece::Segment(segment) => {
                            crate::block_export::ExportPart::Segment(segment.clone())
                        }
                    })
                    .collect(),
            )
        };
        let Some(fact) = self.facts.get(block_id) else {
            return;
        };
        let tag = self.tag(block_id, fact);
        self.results.remove(block_id);
        self.copying.insert(block_id.to_owned());
        self.jobs.push(Job::Copy { tag, source });
    }

    /// Answers of the reader: bodies loaded or failed. True when something changed.
    pub(crate) fn poll(&mut self) -> bool {
        let events = self.list.poll();
        let changed = !events.is_empty();
        for event in events {
            match event {
                LoadEvent::Loaded {
                    block_id,
                    seq,
                    notices,
                } => {
                    self.settled += 1;
                    self.list.reader_mut().unbind(&block_id, seq);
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
                    block_id,
                    seq,
                    error,
                } => {
                    self.settled += 1;
                    self.list.reader_mut().unbind(&block_id, seq);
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
                LoadEvent::Discarded { block_id, seq, .. } => {
                    self.list.reader_mut().unbind(&block_id, seq);
                }
            }
        }
        self.forget_dropped();
        self.start_waiting();
        changed
    }

    /// A job's result. One of an older generation (another Run, or before the connection was renewed) is dropped
    /// before it touches anything (DC-T05S5A-FIX1 rule 2).
    pub(crate) fn done(&mut self, done: JobDone) {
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
                        let retained = Self::retained(fact);
                        self.list.set_body_len(&block_id, seq, len);
                        self.list.set_retained(&block_id, seq, retained);
                        self.forget_dropped();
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
            JobDone::Copied {
                tag: Tag { block_id, .. },
                lines,
            } => {
                self.copying.remove(&block_id);
                if self.facts.contains_key(&block_id) {
                    self.results.insert(block_id, lines);
                }
                self.start_waiting();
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

    /// The rows drawn after a block's own rows: a failure's one-line marker when folded, its error view, body window
    /// (in `room`), search position and copy result when expanded. Empty for a folded block that has nothing to say.
    pub(crate) fn rows(&self, block_id: &str, room: Room) -> Vec<String> {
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
        rows.extend(self.content(block_id, fact, error.as_ref(), room));
        rows
    }

    fn content(
        &self,
        block_id: &str,
        fact: &Fact,
        error: Option<&LoadError>,
        room: Room,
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
        } else if self.waits(block_id) {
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
                            (Some(search), _)
                                if self.follow_match && search.block_id() == block_id =>
                            {
                                search.current_match().map_or(0, |m| m.grapheme_offset)
                            }
                            (_, Some(anchor)) if anchor.block_id == block_id => anchor.grapheme_offset,
                            _ => 0,
                        };
                        let from = byte_offset_for_grapheme(body, start);
                        // Two cells of indent; the rest is the window's width.
                        let width = room.width.saturating_sub(2);
                        let (shown, taken) = window(body, from, width, room.rows.max(1));
                        if self.anchored().as_deref() == Some(block_id) {
                            let drawn = Drawn {
                                start,
                                width,
                                rows: shown.len(),
                                taken,
                            };
                            self.drawn.set(Some((fact.seq, drawn)));
                        }
                        rows.extend(shown.into_iter().map(|l| format!("  {l}")));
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

    /// The body window of the fullscreen block, with its header, filling `room` (rule 4): the body takes the rows
    /// its header, identity, search and copy lines leave.
    pub(crate) fn fullscreen_rows(&self, room: Room) -> Option<(String, Vec<String>)> {
        let id = self.fullscreen()?.to_owned();
        let fact = self.facts.get(&id)?;
        // Every row is cut to the pane's width here, so the layout lays each as one row and the body window gets
        // exactly the rows the others leave (its rows are already cut to fit).
        let cut = |line: &str| window(line, 0, room.width, usize::MAX).0;
        let mut rows = cut(&format!(
            "全屏 {} {} · Esc 返回",
            fact.kind.as_str(),
            crate::tui::fold::visible(&id)
        ));
        // Lay the rest out once with one body row, then give the body every row the others leave.
        let error = self.error(&id);
        let probe = self.content(&id, fact, error.as_ref(), Room { rows: 1, ..room });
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
            )
            .iter()
            .flat_map(|line| cut(line)),
        );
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
        Job::Resolve { tag, need } => JobDone::Resolved {
            tag,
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
        Job::Copy { tag, source } => {
            let lines = match project {
                None => vec![
                    "status error".to_owned(),
                    "没有项目，无法复制到文件".to_owned(),
                ],
                Some(project) => copy_lines(project, host, spawner, &source),
            };
            JobDone::Copied { tag, lines }
        }
    }
}

/// A copy job's export (DC-T05S5A-MEM MEM-4): red-commit stub (tests only), built in the implementation commit.
#[cfg(test)]
pub(crate) fn run_copy(
    _project: &std::path::Path,
    _fetch: &dyn SegmentFetch,
    _spawner: Arc<dyn hoh_core::spawn::Spawner>,
    _source: &CopySource,
) -> Vec<String> {
    vec![
        "status error".to_owned(),
        "export failed: run_copy not built yet (red commit)".to_owned(),
    ]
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
        CopySource::Parts(parts) => {
            crate::block_export::export_parts(project, host, spawner, &clipboard, parts)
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

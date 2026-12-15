//! Bounded virtual block list and body cache over a page reader (REQ-012, CR-028 §1, AC-012-01
//! cache bounds; M4-T05 S2).
//!
//! [`BlockList`] owns the pure [`BlockState`] and is its only writer of descriptors and bodies:
//! descriptors arrive through [`BlockList::upsert`], bodies are fetched page by page through a
//! [`PageReader`] and handed to the state whole with [`BlockAction::LoadBody`], and room is made
//! with [`BlockAction::EvictBody`] / [`BlockAction::EvictDescriptor`]. UI actions go through
//! [`BlockList::apply`], which refuses the actions this module owns. No terminal, host or file
//! I/O lives here; S3 supplies the real reader over the artifact Range route.
//!
//! Bounds (CR-028 §1, AC-064-02), held after every call:
//! - at most [`MAX_CACHED_DESCRIPTORS`] descriptors; inserting one more drops the cached
//!   descriptor farthest from the anchor that is neither the anchor nor in the viewport, which
//!   may be the new one itself ([`UpsertOutcome::NotCached`]); a dropped descriptor is not a
//!   tombstone and comes back on a later [`BlockList::upsert`];
//! - at most [`MAX_CACHED_BODY_BYTES`] of body text, counting every loaded body plus the full
//!   length of every body being loaded (reserved before its first page is requested, released
//!   on failure, version change or descriptor drop). A body longer than the bound is refused
//!   ([`Refusal::BodyTooLarge`]); windowed display of such bodies is later-slice work. The bytes
//!   a caller keeps for a block's latest version besides ([`BlockList::set_retained`]: the
//!   Workspace's cached inline text, M4-T05 S5a DC-T05S5A-MEM MEM-1) count against the same
//!   bound: a block counts the SUM of its retained bytes and its loaded or loading body
//!   ([`BlockList::body_bytes`] is the one ledger). [`BlockList::trim`] brings the ledger back
//!   within the bound after the caller kept more (MEM-2): bytes leave, never identity (a
//!   descriptor leaves only at [`MAX_CACHED_DESCRIPTORS`]); [`BlockList::take_released`] names
//!   every block whose retained bytes or loaded body were dropped. A body the caller has whole
//!   ([`BlockList::load_whole`]) is loaded in one call, its retained bytes taken over;
//! - at most [`MAX_IN_FLIGHT_PAGES`] page requests outstanding, one per body being loaded;
//! - every page at most [`MAX_PAGE_BYTES`]: the list asks for `min(MAX_PAGE_BYTES, rest)` bytes
//!   and fails the load on a longer, shorter or failed page ([`LoadError`]); nothing of a failed
//!   load is counted as loaded and its reservation is released;
//! - at most [`MAX_UTF8_CARRY_BYTES`] (3) bytes of an incomplete code point carried across a page
//!   edge ([`Utf8PageDecoder`]): a cut inside a code point never yields U+FFFD or a dropped or
//!   duplicated byte; bytes that are not UTF-8 fail the load.
//!
//! Concurrency for this slice: single-threaded and poll-driven. Every call returns without
//! blocking. [`BlockList::request_body`] either starts the first page at once or refuses with a
//! typed [`Refusal`]; a third concurrent body load gets [`Refusal::InFlightLimit`] and nothing is
//! queued. [`BlockList::poll`] asks the reader for each outstanding request in slot order
//! ([`BlockList::in_flight`]); a finished page issues the next page of the same body in the same
//! slot, completes the body, or fails it. Nothing is cancelled: a request whose block got a newer
//! version, lost its descriptor or was marked unrecoverable keeps its slot until the reader
//! answers it, and that answer is then discarded ([`LoadEvent::Discarded`]). An answer counts
//! only for the request the body load is waiting on, matched by [`RequestId`]: the same
//! `(block_id, seq, offset, len)` can be outstanding twice (a loading block dropped at the
//! descriptor bound, re-added at the same version and requested again), and the older answer is
//! discarded. The reader keeps the [`PageReader`] contract: keyed by request id, every request
//! answered exactly once, its own timeout one failed answer.
//!
//! Eviction order, used when a body request needs room and by [`BlockList::trim`]: first blocks
//! outside the viewport, then viewport blocks, the anchor last; within each class the block
//! farthest from the anchor's list position first, and on equal distance the later block first.
//! A victim loses its loaded body and its retained bytes; a body being loaded is never a victim.
//! A request may evict only blocks that come before its own block in this order, so loading an
//! off-screen body never evicts a viewport or anchor body, and the anchor's body is never evicted
//! for another block: such a request gets [`Refusal::NoRoom`] and evicts nothing. When the
//! anchor's own request still lacks room, its own retained bytes are released last (its load
//! reads them again). [`BlockList::trim`] never takes the anchor. Eviction keeps the anchor
//! `(block_id, grapheme_offset)` untouched; an evicted body is [`BodyLoad::Idle`] again and is
//! fetched anew when the caller requests it on return, so no server fact is lost.
//!
//! Distance is measured in list positions (the state's `(seq, block_id)` order) from the anchor,
//! a hidden (filtered) anchor included; without an anchor from the first viewport block, and
//! without either from the end of the list.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::block_action::{
    BlockAction, BlockBody, BlockDescriptor, BlockState, MAX_CACHED_BODY_BYTES,
    MAX_CACHED_DESCRIPTORS, MAX_IN_FLIGHT_PAGES, MAX_PAGE_BYTES, Notice, StepOutcome,
};

/// Most bytes of one incomplete UTF-8 code point carried from one page to the next.
pub const MAX_UTF8_CARRY_BYTES: usize = 3;

/// Identity of one page request, unique within a [`BlockList`].
pub type RequestId = u64;

/// One page of a block's plain-text body, by byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    pub id: RequestId,
    pub block_id: String,
    /// Block version (descriptor `seq`) the page belongs to.
    pub seq: u64,
    /// Byte offset of the page in the body.
    pub offset: usize,
    /// Requested length, `1..=MAX_PAGE_BYTES`, never past the end of the body.
    pub len: usize,
}

/// Why the reader could not deliver a page: one kind per documented failure of the artifact
/// route `GET /v1/artifacts/{artifact_id}` with a single byte Range (contracts/openapi.json,
/// CR-028), one per check the reader makes before it returns text ([`PageReader`]), and its
/// timeout. [`BlockList`] passes the kind through unchanged in [`LoadError::Reader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderErrorKind {
    /// 403: token, Host or Origin refused. The whole connection is stale (AC-012-03): the caller
    /// stops retrying the old token. Never a per-object permission.
    Forbidden,
    /// 404 ARTIFACT_NOT_FOUND; `details.reason` (unknown_id, missing_file or collected) goes in
    /// [`ReaderError::detail`].
    NotFound,
    /// 409 ARTIFACT_INVALID: the host found the object's registered size or sha256 wrong.
    Invalid,
    /// 416 ARTIFACT_RANGE_INVALID: malformed, multiple or unsatisfiable range.
    RangeInvalid,
    /// 503 ARTIFACT_UNREADABLE; `details.reason` (permission or io) goes in the detail.
    Unreadable,
    /// 503 DB_BUSY.
    DbBusy,
    /// 503 DB_FULL.
    DbFull,
    /// The block's registered classification is not text, so its bytes are never returned.
    ///
    /// `GET /v1/artifacts/{artifact_id}` has no 422: a Range GET of a binary object is 200 or 206
    /// and carries the bytes. 422 `ARTIFACT_NOT_TEXT` belongs only to
    /// `GET /v1/artifacts/{artifact_id}/search`. The reader refuses from the registered
    /// classification (M4T05S2-402), not by waiting for a Range GET to answer 422.
    NotText,
    /// The answer is not the bound object: its ETag is not the sha256 of the block's reference,
    /// or the reference names another candidate (C1 is never replaced by a same-named C2).
    BindingMismatch,
    /// Any other answer: a status or error code the route does not document, or a 206 whose
    /// Content-Range is not the requested range. A refused, reset or early-closed connection is
    /// [`ReaderErrorKind::Transport`], not this and not the host's 503
    /// [`ReaderErrorKind::Unreadable`].
    UnexpectedResponse,
    /// No answer within the reader's timeout. A connection reset that arrives first is
    /// [`ReaderErrorKind::Transport`], not a timeout.
    Timeout,
    /// The connection failed before a documented HTTP status: refused (`ECONNREFUSED`), reset
    /// (`ECONNRESET`), aborted, or closed before a complete response (early EOF). This is not the
    /// host's 503 `ARTIFACT_UNREADABLE` and not [`ReaderErrorKind::Timeout`] (M4T05S2-401).
    Transport,
}

/// A page the reader could not deliver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderError {
    pub kind: ReaderErrorKind,
    /// Free text for diagnosis: the Error body's code and `details.reason`, or what the reader's
    /// own check found.
    pub detail: String,
}

/// What a failed read means for what asked it (M4-T05 S5b, DC-S5B12-LIFETIME L3): the one place that reads a
/// [`ReaderError`] for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderErrorCategory {
    /// The object was reclaimed (404 with reason `collected`): it never comes back (lead ruling Q9).
    Collected,
    /// 403: the connection is stale.
    Forbidden,
    /// The same read asked again can succeed: no answer, a busy or unreadable store, an object not there now.
    Transient,
    /// The read is refused whatever is tried: the object is not what was asked.
    Invalid,
}

impl ReaderError {
    pub fn category(&self) -> ReaderErrorCategory {
        use ReaderErrorKind as Kind;
        match self.kind {
            Kind::NotFound if self.detail.contains("(collected)") => ReaderErrorCategory::Collected,
            Kind::Forbidden => ReaderErrorCategory::Forbidden,
            Kind::NotFound
            | Kind::Unreadable
            | Kind::DbBusy
            | Kind::DbFull
            | Kind::UnexpectedResponse
            | Kind::Timeout
            | Kind::Transport => ReaderErrorCategory::Transient,
            Kind::Invalid | Kind::RangeInvalid | Kind::NotText | Kind::BindingMismatch => {
                ReaderErrorCategory::Invalid
            }
        }
    }
}

/// Non-blocking source of body pages: the fake in the tests and the real artifact reader (S3)
/// over the artifact Range route.
///
/// Contract [`BlockList`] relies on:
/// - Requests are keyed by [`PageRequest::id`] alone, never by `(block_id, seq, offset, len)`:
///   the same fields can be outstanding under two ids at once (see the module docs), and each id
///   gets its own answer. The reader never merges, dedups or answers requests by their fields.
/// - Every started request is answered exactly once: [`PageReader::poll`] returns `Some` for its
///   id once, eventually. Nothing is cancelled.
/// - An unknown or settled id is ignored: `poll` of an id never started or already answered
///   returns `None` and changes nothing, and a response that arrives for a request already
///   answered (after its timeout) is dropped.
/// - `Ok` holds exactly the requested bytes, checked before they are returned. The reader resolves
///   `(block_id, seq)` to that block's public body. A body above 16 KiB is more than one
///   `public_segments` row, each at most 1 MiB, identified by `(block_id, stream, first_offset)`
///   (M4T05S2-402). One page can span those segments. Each segment is its own
///   `GET /v1/artifacts/{artifact_id}` with a single byte Range: only a 206 whose Content-Range
///   is that segment's requested range ([`ReaderErrorKind::UnexpectedResponse`]) and whose ETag
///   is that segment's sha256 ([`ReaderErrorKind::BindingMismatch`]). A segment whose registered
///   classification is not text is [`ReaderErrorKind::NotText`] and its bytes are not returned.
///   Range GET itself does not answer 422; 422 `ARTIFACT_NOT_TEXT` is only the search route.
/// - A request with no response within the reader's timeout is answered once with
///   [`ReaderErrorKind::Timeout`].
/// - Each documented failure of the route is answered with its [`ReaderErrorKind`].
///
/// The list itself still fails a page of the wrong length or a body that is not UTF-8
/// ([`LoadError`]).
pub trait PageReader {
    /// Starts fetching `request`. Must not block.
    fn start(&mut self, request: &PageRequest);
    /// The answer for `id` if it is ready, exactly once per started request; `None` for an
    /// unknown or already answered id. Must not block.
    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>>;
}

/// Why a page or a whole body load failed. Nothing of the load is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The reader failed the page; its kind is kept.
    Reader(ReaderError),
    /// The page is longer than [`MAX_PAGE_BYTES`].
    PageTooLarge { got: usize },
    /// The page is longer than requested (and within [`MAX_PAGE_BYTES`]).
    PageLongerThanRequested { got: usize, requested: usize },
    /// The page is shorter than requested.
    ShortPage { got: usize, requested: usize },
    /// The body is not UTF-8 text from this byte offset on.
    InvalidUtf8 { offset: usize },
    /// The body ends inside the code point that starts at this byte offset.
    TruncatedUtf8 { offset: usize },
}

/// Why a body request was refused. Nothing was queued, started or evicted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No cached descriptor has this block id.
    UnknownBlock,
    /// [`MAX_IN_FLIGHT_PAGES`] page requests are already outstanding.
    InFlightLimit,
    /// The body is longer than [`MAX_CACHED_BODY_BYTES`].
    BodyTooLarge { body_len: usize },
    /// Evicting every body that comes before this block in eviction order frees too little.
    NoRoom { needed: usize, available: usize },
}

/// Result of [`BlockList::request_body`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyRequest {
    /// The first page was requested; `evicted` lists the bodies evicted for room, in order.
    Started {
        request: RequestId,
        evicted: Vec<String>,
    },
    /// The body is loaded: already (no `notices`), or by this call because it is empty, with the
    /// state's notices for that load (an anchor clamped to the empty text), as
    /// [`LoadEvent::Loaded`] carries them for a body completed by [`BlockList::poll`].
    Loaded {
        notices: Vec<Notice>,
    },
    /// A load of this version is already in progress.
    Loading {
        request: RequestId,
    },
    Refused(Refusal),
}

/// Result of [`BlockList::upsert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpsertOutcome {
    /// A new descriptor is cached; `evicted` names the descriptor dropped to stay within
    /// [`MAX_CACHED_DESCRIPTORS`].
    Inserted { evicted: Option<String> },
    /// The new descriptor was the farthest from the anchor at the bound and is not cached.
    NotCached,
    /// A newer version replaced the cached one; its body is not loaded.
    Updated,
    /// An older or equal version, or the replay of a reclaimed block: nothing changed.
    Ignored,
}

/// What [`BlockList::poll`] observed for one answered request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadEvent {
    /// The whole body is loaded into the state; `notices` are the state's (an anchor clamped to
    /// the loaded text).
    Loaded {
        block_id: String,
        seq: u64,
        notices: Vec<Notice>,
    },
    /// The load failed; nothing of it is kept.
    Failed {
        block_id: String,
        seq: u64,
        error: LoadError,
    },
    /// The answer belongs to a version or block no longer being loaded and was dropped.
    Discarded {
        block_id: String,
        seq: u64,
        request: RequestId,
    },
}

/// Body load status of one cached block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyLoad {
    /// Not loaded: never requested, evicted, or its version changed.
    Idle,
    /// Pages are arriving: `received` body bytes so far, `carry` of them still undecoded.
    Loading {
        received: usize,
        carry: usize,
    },
    Loaded,
    Failed(LoadError),
}

/// Error of [`BlockList::apply`] for an action this module owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheOwnedAction;

/// Invalid or truncated UTF-8 found by [`Utf8PageDecoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Utf8PageError {
    /// The bytes from this absolute offset on are not UTF-8.
    Invalid { offset: usize },
    /// The text ends inside the code point that starts at this absolute offset.
    Truncated { offset: usize },
}

/// Incremental UTF-8 decoder over byte pages that carries at most [`MAX_UTF8_CARRY_BYTES`] bytes
/// of an incomplete code point across a page edge.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Utf8PageDecoder {
    carry: [u8; MAX_UTF8_CARRY_BYTES],
    carry_len: usize,
    /// Bytes pushed so far, the carry included.
    consumed: usize,
}

impl Utf8PageDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes of an incomplete code point held back from the last page.
    pub fn carry_len(&self) -> usize {
        self.carry_len
    }

    /// Appends the text completed by `page` to `out`, holding back an incomplete trailing code
    /// point. On error `out` may hold part of the page; callers drop it.
    pub fn push(&mut self, page: &[u8], out: &mut String) -> Result<(), Utf8PageError> {
        let page_start = self.consumed;
        let mut rest = page;
        if self.carry_len > 0 {
            let char_start = page_start - self.carry_len;
            let width =
                utf8_width(self.carry[0]).ok_or(Utf8PageError::Invalid { offset: char_start })?;
            let need = width.saturating_sub(self.carry_len);
            let take = need.min(rest.len());
            let mut buf = [0u8; 4];
            buf[..self.carry_len].copy_from_slice(&self.carry[..self.carry_len]);
            buf[self.carry_len..self.carry_len + take].copy_from_slice(&rest[..take]);
            let n = self.carry_len + take;
            match std::str::from_utf8(&buf[..n]) {
                Ok(text) => {
                    out.push_str(text);
                    self.carry_len = 0;
                }
                Err(e) if e.error_len().is_none() && take == rest.len() && n < width => {
                    // Still inside the code point: the page ended first.
                    self.carry[..n].copy_from_slice(&buf[..n]);
                    self.carry_len = n;
                    self.consumed += page.len();
                    return Ok(());
                }
                Err(e) => {
                    return Err(Utf8PageError::Invalid {
                        offset: char_start + e.valid_up_to(),
                    });
                }
            }
            rest = &rest[take..];
        }
        let rest_start = page_start + (page.len() - rest.len());
        match std::str::from_utf8(rest) {
            Ok(text) => out.push_str(text),
            Err(e) => {
                let valid = e.valid_up_to();
                let tail = &rest[valid..];
                if e.error_len().is_some() || tail.len() > MAX_UTF8_CARRY_BYTES {
                    return Err(Utf8PageError::Invalid {
                        offset: rest_start + valid,
                    });
                }
                match std::str::from_utf8(&rest[..valid]) {
                    Ok(text) => out.push_str(text),
                    Err(_) => {
                        return Err(Utf8PageError::Invalid { offset: rest_start });
                    }
                }
                self.carry[..tail.len()].copy_from_slice(tail);
                self.carry_len = tail.len();
            }
        }
        self.consumed += page.len();
        Ok(())
    }

    /// Ends the text: an incomplete carried code point is an error.
    pub fn finish(&self) -> Result<(), Utf8PageError> {
        if self.carry_len > 0 {
            return Err(Utf8PageError::Truncated {
                offset: self.consumed - self.carry_len,
            });
        }
        Ok(())
    }
}

/// Encoded length of the code point a UTF-8 lead byte starts, `None` for a byte that cannot lead
/// a multi-byte code point.
fn utf8_width(lead: u8) -> Option<usize> {
    match lead {
        0xC2..=0xDF => Some(2),
        0xE0..=0xEF => Some(3),
        0xF0..=0xF4 => Some(4),
        _ => None,
    }
}

#[derive(Debug)]
struct Assembly {
    request: RequestId,
    received: usize,
    text: String,
    decoder: Utf8PageDecoder,
}

#[derive(Debug)]
enum Load {
    Idle,
    Loading(Assembly),
    Loaded,
    Failed(LoadError),
}

#[derive(Debug)]
struct Entry {
    seq: u64,
    body_len: usize,
    load: Load,
    /// Bytes the caller keeps for this version besides the body ([`BlockList::set_retained`]).
    retained: usize,
    /// The window being read or held instead of the whole body (a body above [`MAX_CACHED_BODY_BYTES`], M4-T05
    /// S5b-2): its first byte and its length.
    window: Option<(usize, usize)>,
}

impl Entry {
    /// The bytes this block counts against [`MAX_CACHED_BODY_BYTES`]: its loaded or loading body (its window's bytes
    /// for a body above the bound) plus its retained bytes (M4-T05 S5a DC-T05S5A-MEM MEM-1: one ledger, every holder
    /// counted).
    fn held(&self) -> usize {
        let body = self.window.map_or(self.body_len, |(_, len)| len);
        match self.load {
            Load::Loaded | Load::Loading(_) => body.saturating_add(self.retained),
            Load::Idle | Load::Failed(_) => self.retained,
        }
    }
}

/// Bounded virtual list of public blocks over a [`PageReader`]; see the module docs.
#[derive(Debug)]
pub struct BlockList<R> {
    state: BlockState,
    reader: R,
    external: usize,
    entries: BTreeMap<String, Entry>,
    viewport: BTreeSet<String>,
    in_flight: Vec<PageRequest>,
    next_request: RequestId,
    /// Descriptors dropped since the last [`BlockList::take_dropped`].
    dropped: Vec<String>,
    /// Blocks whose retained bytes or loaded body were dropped since the last [`BlockList::take_released`].
    released: Vec<String>,
    /// The search pages in flight ([`BlockList::request_scan`]), each with the bytes reserved for it (None once they
    /// were given up: its answer is dropped), and those answered, not yet taken.
    scans: BTreeMap<RequestId, Option<usize>>,
    scanned: Vec<Scanned>,
    /// The bytes the caller's search keeps or waits for besides its pages ([`BlockList::hold_search`]).
    search: usize,
}

/// One answered search page of a body ([`BlockList::request_scan`]): its block, version and first byte. The bytes of a
/// page given up meanwhile ([`BlockList::yield_scans`]) are dropped: an empty answer.
#[derive(Debug)]
pub struct Scanned {
    pub block_id: String,
    pub seq: u64,
    pub offset: usize,
    pub bytes: Result<Vec<u8>, ReaderError>,
}

enum PageStep {
    Next(PageRequest),
    Complete(String),
}

impl<R: PageReader> BlockList<R> {
    pub fn new(reader: R) -> Self {
        Self {
            state: BlockState::new(),
            reader,
            external: 0,
            entries: BTreeMap::new(),
            viewport: BTreeSet::new(),
            in_flight: Vec::new(),
            next_request: 1,
            dropped: Vec::new(),
            released: Vec::new(),
            scans: BTreeMap::new(),
            scanned: Vec::new(),
            search: 0,
        }
    }

    pub fn state(&self) -> &BlockState {
        &self.state
    }

    pub fn reader(&self) -> &R {
        &self.reader
    }

    pub fn reader_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// Cached descriptors, at most [`MAX_CACHED_DESCRIPTORS`].
    pub fn descriptor_count(&self) -> usize {
        self.entries.len()
    }

    /// The ledger: body bytes held or reserved (loaded bodies plus bodies being loaded) plus the
    /// bytes retained besides them ([`BlockList::set_retained`]), and what a search holds (DC-S5B12-LIFETIME L8): its
    /// pages, reserved or answered, and what the caller keeps of it ([`BlockList::hold_search`]). At most
    /// [`MAX_CACHED_BODY_BYTES`] once [`BlockList::trim`] ran and the anchor's retained bytes fit.
    pub fn body_bytes(&self) -> usize {
        let bodies: usize = self.entries.values().map(Entry::held).sum();
        let pages: usize = self.scans.values().flatten().sum();
        let answers = self.scanned.iter().filter_map(|s| s.bytes.as_ref().ok());
        bodies + pages + answers.map(Vec::len).sum::<usize>() + self.search
    }

    /// Capacity already reserved by the transcript sharing this list's budget.
    pub(crate) fn set_external(&mut self, bytes: usize) {
        self.external = bytes;
    }
    pub(crate) fn allowance(&self) -> usize {
        MAX_CACHED_BODY_BYTES.saturating_sub(self.external)
    }

    /// Bytes reserved by the loads in progress (tests).
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn reserved_bytes(&self) -> usize {
        self.entries
            .values()
            .filter(|e| matches!(e.load, Load::Loading(_)))
            .map(|e| e.window.map_or(e.body_len, |(_, len)| len))
            .sum()
    }

    /// The bytes the search pages in flight will bring (tests).
    #[cfg(test)]
    pub(crate) fn scan_page_bytes(&self) -> usize {
        self.in_flight
            .iter()
            .filter(|r| self.scans.get(&r.id).is_some_and(Option::is_some))
            .map(|r| r.len)
            .sum()
    }

    /// Every descriptor dropped since the last call (at the descriptor bound, for room, or marked
    /// unrecoverable), taken once: the caller drops what it keeps for them.
    pub fn take_dropped(&mut self) -> Vec<String> {
        std::mem::take(&mut self.dropped)
    }

    /// Every block whose retained bytes or loaded body were dropped since the last call (by
    /// [`BlockList::trim`] or for a request's room), taken once: the caller drops what it keeps
    /// for them.
    pub fn take_released(&mut self) -> Vec<String> {
        std::mem::take(&mut self.released)
    }

    /// Sets the bytes the caller keeps for `block_id` at version `seq` (M4-T05 S5a DC-T05S5A-MEM
    /// MEM-1): they count against [`MAX_CACHED_BODY_BYTES`] beside its body; [`BlockList::trim`]
    /// brings the ledger back within the bound. False, and nothing changed, for another version
    /// or an unknown block.
    pub fn set_retained(&mut self, block_id: &str, seq: u64, bytes: usize) -> bool {
        match self.entries.get_mut(block_id) {
            Some(entry) if entry.seq == seq => {
                entry.retained = bytes;
                true
            }
            _ => false,
        }
    }

    /// Brings the ledger within [`MAX_CACHED_BODY_BYTES`] (M4-T05 S5a DC-T05S5A-MEM MEM-2): blocks
    /// that hold bytes, are not being loaded and are not the anchor lose their loaded body and
    /// their retained bytes, in eviction order, until the bound holds or none is left. Their
    /// descriptors stay; [`BlockList::take_released`] names them. The anchor's bytes are the
    /// caller's to drop last.
    pub fn trim(&mut self) {
        self.trim_to_allowance(false);
    }

    /// Last resort for a committed event that cannot fit beside the
    /// anchor or a pending load. Keep descriptors and in-flight slots.
    /// An abandoned assembly's reply is discarded by request id in poll.
    pub(crate) fn yield_bodies(&mut self) {
        self.trim_to_allowance(true);
    }

    fn trim_to_allowance(&mut self, include_pinned: bool) {
        while self.body_bytes() > self.allowance() {
            let positions = self.positions();
            let reference = self.reference(&positions);
            let Some(victim) = self
                .entries
                .iter()
                .filter(|(_, e)| {
                    e.held() > 0 && (include_pinned || !matches!(e.load, Load::Loading(_)))
                })
                .map(|(id, _)| (self.eviction_key(id, &positions, reference), id))
                .filter(|(key, _)| include_pinned || key.0 < 2)
                .min()
                .map(|(_, id)| id.clone())
            else {
                break;
            };
            self.release(&victim);
        }
    }

    /// `block_id` loses its loaded body and its retained bytes; named in [`BlockList::take_released`].
    fn release(&mut self, block_id: &str) {
        let Some(entry) = self.entries.get_mut(block_id) else {
            return;
        };
        let loaded = matches!(entry.load, Load::Loaded);
        if loaded || matches!(entry.load, Load::Loading(_)) {
            entry.load = Load::Idle;
            entry.window = None;
        }
        entry.retained = 0;
        if loaded {
            self.state
                .apply(BlockAction::EvictBody(block_id.to_owned()));
        }
        self.released.push(block_id.to_owned());
    }

    /// Loads `block_id`'s whole body at version `seq` in this call, from text the caller already
    /// has (M4-T05 S5a DC-T05S5A-MEM MEM-1: an inline body whose every part is cached): room is
    /// made for the body less the block's retained bytes, which the loaded body takes over (its
    /// retained bytes become 0), then `text` builds the body from the reader. Returns the state's
    /// notices (none for a body already loaded); refused, with nothing changed and `text` not
    /// called, for another version ([`Refusal::UnknownBlock`]), a load in progress
    /// ([`Refusal::InFlightLimit`]), a body above the bound or no room.
    pub fn load_whole(
        &mut self,
        block_id: &str,
        seq: u64,
        text: impl FnOnce(&R) -> String,
    ) -> Result<Vec<Notice>, Refusal> {
        let Some(entry) = self.entries.get(block_id).filter(|e| e.seq == seq) else {
            return Err(Refusal::UnknownBlock);
        };
        match entry.load {
            Load::Loaded => return Ok(Vec::new()),
            Load::Loading(_) => return Err(Refusal::InFlightLimit),
            Load::Idle | Load::Failed(_) => {}
        }
        let (body_len, retained) = (entry.body_len, entry.retained);
        if body_len > MAX_CACHED_BODY_BYTES {
            return Err(Refusal::BodyTooLarge { body_len });
        }
        self.make_room(block_id, body_len.saturating_sub(retained), 0)?;
        let text = text(&self.reader);
        let outcome = self.state.apply(BlockAction::LoadBody {
            block_id: block_id.to_owned(),
            seq,
            text,
        });
        if let Some(entry) = self.entries.get_mut(block_id) {
            entry.load = Load::Loaded;
            entry.retained = 0;
        }
        Ok(outcome.notices)
    }

    /// Outstanding page requests in slot order, at most [`MAX_IN_FLIGHT_PAGES`]: each body load
    /// keeps one slot until its last answer, and a next page takes its finished page's place, so
    /// slots are in the order the loads started, not in [`RequestId`] order.
    pub fn in_flight(&self) -> &[PageRequest] {
        &self.in_flight
    }

    pub fn viewport(&self) -> &BTreeSet<String> {
        &self.viewport
    }

    /// Body load status of a cached block.
    pub fn body_load(&self, block_id: &str) -> Option<BodyLoad> {
        let entry = self.entries.get(block_id)?;
        Some(match &entry.load {
            Load::Idle => BodyLoad::Idle,
            Load::Loading(a) => BodyLoad::Loading {
                received: a.received,
                carry: a.decoder.carry_len(),
            },
            Load::Loaded => BodyLoad::Loaded,
            Load::Failed(e) => BodyLoad::Failed(e.clone()),
        })
    }

    /// Plain-text length of a cached block's body (from its descriptor's references).
    pub fn body_len(&self, block_id: &str) -> Option<usize> {
        self.entries.get(block_id).map(|e| e.body_len)
    }

    /// Applies a UI action to the state. Descriptor and body actions belong to this module and
    /// are refused; [`BlockAction::MarkUnrecoverable`] also drops the block's cache entry.
    pub fn apply(&mut self, action: BlockAction) -> Result<StepOutcome, CacheOwnedAction> {
        match action {
            BlockAction::UpsertBlock { .. }
            | BlockAction::LoadBody { .. }
            | BlockAction::EvictBody(_)
            | BlockAction::EvictDescriptor(_) => Err(CacheOwnedAction),
            BlockAction::MarkUnrecoverable(block_id) => {
                let outcome = self
                    .state
                    .apply(BlockAction::MarkUnrecoverable(block_id.clone()));
                if self.state.descriptor(&block_id).is_none() {
                    if self.entries.remove(&block_id).is_some() {
                        self.dropped.push(block_id.clone());
                    }
                    self.viewport.remove(&block_id);
                }
                Ok(outcome)
            }
            other => Ok(self.state.apply(other)),
        }
    }

    /// Sets the blocks currently on screen; ids without a cached descriptor are ignored.
    pub fn set_viewport<I, S>(&mut self, block_ids: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.viewport = block_ids
            .into_iter()
            .map(Into::into)
            .filter(|id| self.entries.contains_key(id))
            .collect();
    }

    /// Caches a committed descriptor whose plain-text body is `body_len` bytes; its body is not
    /// loaded.
    pub fn upsert(&mut self, descriptor: BlockDescriptor, body_len: usize) -> UpsertOutcome {
        let block_id = descriptor.block_id.clone();
        let seq = descriptor.seq;
        let existed = match self.entries.get(&block_id) {
            Some(entry) if seq <= entry.seq => return UpsertOutcome::Ignored,
            Some(_) => true,
            None => false,
        };
        self.state.apply(BlockAction::UpsertBlock {
            descriptor,
            body: BlockBody::NotLoaded,
        });
        if self.state.descriptor(&block_id).map(|d| d.seq) != Some(seq) {
            return UpsertOutcome::Ignored;
        }
        let fresh = Entry {
            seq,
            body_len,
            load: Load::Idle,
            retained: 0,
            window: None,
        };
        if existed {
            self.entries.insert(block_id, fresh);
            return UpsertOutcome::Updated;
        }
        self.entries.insert(block_id.clone(), fresh);
        if self.entries.len() <= MAX_CACHED_DESCRIPTORS {
            return UpsertOutcome::Inserted { evicted: None };
        }
        let Some(victim) = self.descriptor_victim() else {
            // Unreachable while the new block is neither anchor nor viewport; keep the bound.
            self.drop_descriptor(&block_id);
            return UpsertOutcome::NotCached;
        };
        self.drop_descriptor(&victim);
        if victim == block_id {
            UpsertOutcome::NotCached
        } else {
            UpsertOutcome::Inserted {
                evicted: Some(victim),
            }
        }
    }

    /// Sets the body length of `block_id` at version `seq` while its body is neither loaded nor loading: for a block
    /// whose length is known only after a read of another route (an evidence or task block, M4-T05 S5a). Nothing is
    /// reserved for a body that is not loading, so the byte bound is unchanged. False, and nothing changed, for
    /// another version, an unknown block or a body loaded or loading.
    pub fn set_body_len(&mut self, block_id: &str, seq: u64, body_len: usize) -> bool {
        match self.entries.get_mut(block_id) {
            Some(entry)
                if entry.seq == seq && matches!(entry.load, Load::Idle | Load::Failed(_)) =>
            {
                entry.body_len = body_len;
                true
            }
            _ => false,
        }
    }

    /// Starts loading a cached block's whole body, or says why not; see the module docs.
    pub fn request_body(&mut self, block_id: &str) -> BodyRequest {
        let Some(entry) = self.entries.get(block_id) else {
            return BodyRequest::Refused(Refusal::UnknownBlock);
        };
        let (seq, body_len) = (entry.seq, entry.body_len);
        match &entry.load {
            Load::Loaded => {
                return BodyRequest::Loaded {
                    notices: Vec::new(),
                };
            }
            Load::Loading(a) => {
                return BodyRequest::Loading { request: a.request };
            }
            Load::Idle | Load::Failed(_) => {}
        }
        if body_len > MAX_CACHED_BODY_BYTES {
            return BodyRequest::Refused(Refusal::BodyTooLarge { body_len });
        }
        if body_len == 0 {
            let outcome = self.state.apply(BlockAction::LoadBody {
                block_id: block_id.to_owned(),
                seq,
                text: String::new(),
            });
            if let Some(entry) = self.entries.get_mut(block_id) {
                entry.load = Load::Loaded;
            }
            return BodyRequest::Loaded {
                notices: outcome.notices,
            };
        }
        if self.in_flight.len() >= MAX_IN_FLIGHT_PAGES {
            return BodyRequest::Refused(Refusal::InFlightLimit);
        }
        let own = self.own_retained(block_id);
        let evicted = match self.make_room(block_id, body_len, own) {
            Ok(evicted) => evicted,
            Err(refusal) => return BodyRequest::Refused(refusal),
        };
        let request = self.issue(block_id, seq, 0, body_len.min(MAX_PAGE_BYTES));
        if let Some(entry) = self.entries.get_mut(block_id) {
            entry.load = Load::Loading(Assembly {
                request,
                received: 0,
                text: String::with_capacity(body_len),
                decoder: Utf8PageDecoder::new(),
            });
        }
        BodyRequest::Started { request, evicted }
    }

    /// Starts reading one window of a body above [`MAX_CACHED_BODY_BYTES`] (M4-T05 S5b-2, lead ruling Q1): bytes
    /// `start..start + len` (at most one page, cut at the body's end) as one page request in the same two slots, room
    /// made for it in the same ledger, the bytes of the window held before counted as its own. That window is dropped
    /// when the request starts (the anchor stays); a refusal changes nothing (DC-S5B12-LIFETIME L9). Once answered the
    /// window starts at the first character boundary from `start` and ends at the
    /// last one within it ([`BlockList::window`]); the state's body is the window's text.
    pub fn request_window(&mut self, block_id: &str, start: usize, len: usize) -> BodyRequest {
        let Some(entry) = self.entries.get(block_id) else {
            return BodyRequest::Refused(Refusal::UnknownBlock);
        };
        let (seq, body_len) = (entry.seq, entry.body_len);
        if let Load::Loading(a) = &entry.load {
            return BodyRequest::Loading { request: a.request };
        }
        let start = start.min(body_len);
        let len = len.min(MAX_PAGE_BYTES).min(body_len - start);
        if len == 0 {
            return BodyRequest::Refused(Refusal::UnknownBlock);
        }
        if self.in_flight.len() >= MAX_IN_FLIGHT_PAGES {
            return BodyRequest::Refused(Refusal::InFlightLimit);
        }
        let held = match (&entry.load, entry.window) {
            (Load::Loaded, Some((_, held))) => held,
            _ => 0,
        };
        let own = self.own_retained(block_id);
        let evicted = match self.make_room(block_id, len.saturating_sub(held), own) {
            Ok(evicted) => evicted,
            Err(refusal) => return BodyRequest::Refused(refusal),
        };
        if held > 0 {
            self.state
                .apply(BlockAction::EvictBody(block_id.to_owned()));
        }
        let request = self.issue(block_id, seq, start, len);
        if let Some(entry) = self.entries.get_mut(block_id) {
            entry.window = Some((start, len));
            entry.load = Load::Loading(Assembly {
                request,
                received: 0,
                text: String::new(),
                decoder: Utf8PageDecoder::new(),
            });
        }
        BodyRequest::Started { request, evicted }
    }

    /// The window of `block_id` held now: its first byte and its length (M4-T05 S5b-2).
    pub fn window(&self, block_id: &str) -> Option<(usize, usize)> {
        self.entries
            .get(block_id)
            .filter(|e| matches!(e.load, Load::Loaded))
            .and_then(|e| e.window)
    }

    /// Drops `block_id`'s window (its bytes leave the ledger; its anchor stays): the anchor's own window goes last,
    /// when the transcript takes the budget (M4-T05 S5b-2, DC-T10-TRANSCRIPT R8).
    pub fn release_window(&mut self, block_id: &str) -> bool {
        let windowed = self
            .entries
            .get(block_id)
            .is_some_and(|e| e.window.is_some() && matches!(e.load, Load::Loaded));
        if windowed {
            self.release(block_id);
        }
        windowed
    }

    /// Asks for one search page of `block_id` at version `seq` (M4-T05 S5b-2): bytes `offset..offset + len` (at most
    /// one page) in the same two slots, room made in the same ledger for it and for the `kept` bytes the caller's
    /// search holds once it answered (DC-S5B12-LIFETIME L8): the bodies of other blocks leave first, the block's own
    /// last. Nothing is kept of it but its answer, taken by [`BlockList::take_scanned`]. A refusal changes nothing.
    pub fn request_scan(
        &mut self,
        block_id: &str,
        seq: u64,
        offset: usize,
        len: usize,
        kept: usize,
    ) -> Result<RequestId, Refusal> {
        if !self.entries.get(block_id).is_some_and(|e| e.seq == seq) {
            return Err(Refusal::UnknownBlock);
        }
        if self.in_flight.len() >= MAX_IN_FLIGHT_PAGES {
            return Err(Refusal::InFlightLimit);
        }
        let len = len.min(MAX_PAGE_BYTES);
        self.room_for_search(block_id, len + kept)?;
        self.search = kept;
        let id = self.issue(block_id, seq, offset, len);
        self.scans.insert(id, Some(len));
        Ok(id)
    }

    /// The caller's search of `block_id` keeps or waits for `kept` bytes besides its pages: room is made for them as
    /// for a page ([`BlockList::request_scan`]), or nothing changes.
    pub fn hold_search(&mut self, block_id: &str, kept: usize) -> Result<(), Refusal> {
        self.room_for_search(block_id, kept)?;
        self.search = kept;
        Ok(())
    }

    /// What the caller's search keeps now, after it let go of some of it.
    pub(crate) fn set_search(&mut self, kept: usize) {
        self.search = kept;
    }

    /// Room for `needed` bytes of the search of `block_id`, what it keeps now among them.
    fn room_for_search(&mut self, block_id: &str, needed: usize) -> Result<(), Refusal> {
        let own = self
            .entries
            .get(block_id)
            .filter(|e| !matches!(e.load, Load::Loading(_)))
            .map_or(0, Entry::held);
        self.make_room(block_id, needed.saturating_sub(self.search), own)
            .map(|_| ())
    }

    /// Gives up the bytes of every search page that is out or answered: the last resort for a committed event, like
    /// [`BlockList::yield_bodies`]. Each still answers, with nothing in it.
    pub(crate) fn yield_scans(&mut self) {
        for reserved in self.scans.values_mut() {
            *reserved = None;
        }
        for scanned in &mut self.scanned {
            scanned.bytes = Ok(Vec::new());
        }
    }

    /// The search pages answered since the last call, taken once.
    pub fn take_scanned(&mut self) -> Vec<Scanned> {
        std::mem::take(&mut self.scanned)
    }

    /// Collects every answered page request without blocking; see the module docs.
    pub fn poll(&mut self) -> Vec<LoadEvent> {
        self.poll_current(|_| true)
    }

    /// [`BlockList::poll`], where the answer of a body page that is not `current` (the caller no longer wants it) ends
    /// its load with nothing kept: its slot and its reservation are free, the body is idle (neither loaded nor failed),
    /// the state is untouched, and the event is [`LoadEvent::Discarded`].
    pub(crate) fn poll_current(
        &mut self,
        current: impl Fn(&PageRequest) -> bool,
    ) -> Vec<LoadEvent> {
        let mut events = Vec::new();
        let mut i = 0;
        while i < self.in_flight.len() {
            let id = self.in_flight[i].id;
            let Some(answer) = self.reader.poll(id) else {
                i += 1;
                continue;
            };
            let request = self.in_flight.remove(i);
            if let Some(reserved) = self.scans.remove(&id) {
                self.scanned.push(Scanned {
                    block_id: request.block_id,
                    seq: request.seq,
                    offset: request.offset,
                    bytes: reserved.map_or_else(|| Ok(Vec::new()), |_| answer),
                });
                continue;
            }
            let next_id = self.next_request;
            if !current(&request)
                && let Some(entry) = self.entries.get_mut(&request.block_id)
                && matches!(&entry.load, Load::Loading(assembly) if assembly.request == id)
            {
                entry.load = Load::Idle;
                entry.window = None;
            }
            let step = match self.entries.get_mut(&request.block_id) {
                Some(Entry {
                    seq,
                    body_len,
                    load: Load::Loading(assembly),
                    window: Some(window),
                    ..
                }) if *seq == request.seq && assembly.request == id => {
                    accept_window(window, *body_len, &request, answer)
                }
                Some(Entry {
                    seq,
                    body_len,
                    load: Load::Loading(assembly),
                    ..
                }) if *seq == request.seq && assembly.request == id => {
                    accept_page(assembly, *body_len, &request, answer, next_id)
                }
                _ => {
                    events.push(LoadEvent::Discarded {
                        block_id: request.block_id,
                        seq: request.seq,
                        request: id,
                    });
                    continue;
                }
            };
            match step {
                Ok(PageStep::Next(next)) => {
                    self.next_request += 1;
                    self.reader.start(&next);
                    self.in_flight.insert(i, next);
                    i += 1;
                }
                Ok(PageStep::Complete(text)) => {
                    let outcome = self.state.apply(BlockAction::LoadBody {
                        block_id: request.block_id.clone(),
                        seq: request.seq,
                        text,
                    });
                    if let Some(entry) = self.entries.get_mut(&request.block_id) {
                        entry.load = Load::Loaded;
                    }
                    events.push(LoadEvent::Loaded {
                        block_id: request.block_id,
                        seq: request.seq,
                        notices: outcome.notices,
                    });
                }
                Err(error) => {
                    if let Some(entry) = self.entries.get_mut(&request.block_id) {
                        entry.load = Load::Failed(error.clone());
                    }
                    events.push(LoadEvent::Failed {
                        block_id: request.block_id,
                        seq: request.seq,
                        error,
                    });
                }
            }
        }
        events
    }

    fn issue(&mut self, block_id: &str, seq: u64, offset: usize, len: usize) -> RequestId {
        let id = self.next_request;
        self.next_request += 1;
        let request = PageRequest {
            id,
            block_id: block_id.to_owned(),
            seq,
            offset,
            len,
        };
        self.reader.start(&request);
        self.in_flight.push(request);
        id
    }

    /// Positions of cached blocks in the state's list order.
    fn positions(&self) -> BTreeMap<&str, usize> {
        self.state
            .descriptors()
            .iter()
            .enumerate()
            .map(|(i, d)| (d.block_id.as_str(), i))
            .collect()
    }

    /// Reference position eviction distances are measured from.
    fn reference(&self, positions: &BTreeMap<&str, usize>) -> usize {
        if let Some(pos) = self
            .state
            .anchor()
            .and_then(|a| positions.get(a.block_id.as_str()))
        {
            return *pos;
        }
        self.viewport
            .iter()
            .filter_map(|id| positions.get(id.as_str()).copied())
            .min()
            .unwrap_or(positions.len())
    }

    /// Eviction key: smaller is evicted first (class, then farther, then later).
    fn eviction_key(
        &self,
        block_id: &str,
        positions: &BTreeMap<&str, usize>,
        reference: usize,
    ) -> (u8, Reverse<usize>, Reverse<usize>) {
        let class = if self.state.anchor().is_some_and(|a| a.block_id == block_id) {
            2
        } else if self.viewport.contains(block_id) {
            1
        } else {
            0
        };
        let pos = positions.get(block_id).copied().unwrap_or(0);
        (class, Reverse(pos.abs_diff(reference)), Reverse(pos))
    }

    /// Cached descriptor to drop at the descriptor bound: the first in eviction order among
    /// blocks that are neither the anchor nor in the viewport.
    fn descriptor_victim(&self) -> Option<String> {
        let positions = self.positions();
        let reference = self.reference(&positions);
        self.entries
            .keys()
            .map(|id| (self.eviction_key(id, &positions, reference), id))
            .filter(|(key, _)| key.0 == 0)
            .min()
            .map(|(_, id)| id.clone())
    }

    pub(crate) fn drop_descriptor(&mut self, block_id: &str) {
        self.state
            .apply(BlockAction::EvictDescriptor(block_id.to_owned()));
        if self.state.descriptor(block_id).is_none() {
            if self.entries.remove(block_id).is_some() {
                self.dropped.push(block_id.to_owned());
            }
            self.viewport.remove(block_id);
        }
    }

    /// The bytes the anchor's own load may take back last: its retained ones (it reads them again).
    fn own_retained(&self, block_id: &str) -> usize {
        self.entries
            .get(block_id)
            .filter(|_| self.state.anchor().is_some_and(|a| a.block_id == block_id))
            .map_or(0, |e| e.retained)
    }

    /// Evicts the blocks before `block_id` in eviction order (their loaded bodies and retained
    /// bytes; never a body being loaded) until `needed` bytes fit, or evicts nothing and refuses.
    /// `own` bytes of `block_id` itself are released last when the others free too little.
    fn make_room(
        &mut self,
        block_id: &str,
        needed: usize,
        own: usize,
    ) -> Result<Vec<String>, Refusal> {
        let free = self.allowance().saturating_sub(self.body_bytes());
        if needed <= free {
            return Ok(Vec::new());
        }
        let positions = self.positions();
        let reference = self.reference(&positions);
        let own_key = self.eviction_key(block_id, &positions, reference);
        let mut candidates: Vec<_> = self
            .entries
            .iter()
            .filter(|(id, e)| {
                id.as_str() != block_id && e.held() > 0 && !matches!(e.load, Load::Loading(_))
            })
            .map(|(id, e)| {
                (
                    self.eviction_key(id, &positions, reference),
                    id.clone(),
                    e.held(),
                )
            })
            .filter(|(key, _, _)| *key < own_key)
            .collect();
        candidates.sort();
        let reclaimable: usize = candidates.iter().map(|(_, _, len)| *len).sum();
        if free + reclaimable + own < needed {
            return Err(Refusal::NoRoom {
                needed,
                available: free + reclaimable + own,
            });
        }
        let mut freed = free;
        let mut evicted = Vec::new();
        for (_, id, len) in candidates {
            if freed >= needed {
                break;
            }
            if self
                .entries
                .get(&id)
                .is_some_and(|e| matches!(e.load, Load::Loaded))
            {
                evicted.push(id.clone());
            }
            self.release(&id);
            freed += len;
        }
        if freed < needed {
            self.release(block_id);
        }
        Ok(evicted)
    }
}

/// Checks one answered page of the body being loaded and appends its text; `next_id` names the
/// next page's request.
fn accept_page(
    assembly: &mut Assembly,
    body_len: usize,
    request: &PageRequest,
    answer: Result<Vec<u8>, ReaderError>,
    next_id: RequestId,
) -> Result<PageStep, LoadError> {
    let page = answer.map_err(LoadError::Reader)?;
    let got = page.len();
    if got > MAX_PAGE_BYTES {
        return Err(LoadError::PageTooLarge { got });
    }
    if got > request.len {
        return Err(LoadError::PageLongerThanRequested {
            got,
            requested: request.len,
        });
    }
    if got < request.len {
        return Err(LoadError::ShortPage {
            got,
            requested: request.len,
        });
    }
    assembly
        .decoder
        .push(&page, &mut assembly.text)
        .map_err(utf8_load_error)?;
    assembly.received += got;
    if assembly.received >= body_len {
        assembly.decoder.finish().map_err(utf8_load_error)?;
        return Ok(PageStep::Complete(std::mem::take(&mut assembly.text)));
    }
    assembly.request = next_id;
    Ok(PageStep::Next(PageRequest {
        id: next_id,
        block_id: request.block_id.clone(),
        seq: request.seq,
        offset: assembly.received,
        len: (body_len - assembly.received).min(MAX_PAGE_BYTES),
    }))
}

/// The one page of a window (M4-T05 S5b-2): exactly the bytes asked, cut to whole characters. Up to
/// [`MAX_UTF8_CARRY_BYTES`] continuation bytes at its start (a character begun before it) and an incomplete character
/// at its end (one the next window begins with) are left out, never at the body's own start or end; anything else
/// that is not UTF-8 fails the window. `window` becomes the bytes kept.
fn accept_window(
    window: &mut (usize, usize),
    body_len: usize,
    request: &PageRequest,
    answer: Result<Vec<u8>, ReaderError>,
) -> Result<PageStep, LoadError> {
    let mut page = answer.map_err(LoadError::Reader)?;
    let got = page.len();
    if got > request.len {
        return Err(LoadError::PageLongerThanRequested {
            got,
            requested: request.len,
        });
    }
    if got < request.len {
        return Err(LoadError::ShortPage {
            got,
            requested: request.len,
        });
    }
    let offset = request.offset;
    if offset > 0 {
        let begun = page
            .iter()
            .take(MAX_UTF8_CARRY_BYTES)
            .take_while(|b| **b & 0xC0 == 0x80)
            .count();
        page.drain(..begun);
    }
    let start = offset + (got - page.len());
    if let Err(e) = std::str::from_utf8(&page)
        && e.error_len().is_none()
        && offset + got < body_len
    {
        // The last character goes on in the next window; bytes no character begins with or goes on by fail below.
        page.truncate(e.valid_up_to());
    }
    let text = String::from_utf8(page).map_err(|e| LoadError::InvalidUtf8 {
        offset: start + e.utf8_error().valid_up_to(),
    })?;
    *window = (start, text.len());
    Ok(PageStep::Complete(text))
}

fn utf8_load_error(error: Utf8PageError) -> LoadError {
    match error {
        Utf8PageError::Invalid { offset } => LoadError::InvalidUtf8 { offset },
        Utf8PageError::Truncated { offset } => LoadError::TruncatedUtf8 { offset },
    }
}

#[cfg(test)]
mod tests;

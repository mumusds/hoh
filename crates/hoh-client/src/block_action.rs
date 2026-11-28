//! Pure state machine for the eight public content block kinds and their local UI actions
//! (REQ-012, CR-028 §1 & §4, docs/03-ux.md).
//!
//! No TUI, terminal, host, body cache, or filesystem I/O lives here: later slices wire this
//! state machine into the TUI shell, bounded body cache, and on-demand artifact reader.
//!
//! Data boundaries follow CR-028 §1:
//! - Block metadata ([`BlockDescriptor`]) and scroll [`Anchor`] live separately from body text
//!   ([`BlockBody`]).
//! - [`BlockBody`] distinguishes [`BlockBody::Loaded`] from [`BlockBody::NotLoaded`] and
//!   [`BlockBody::Evicted`]; eviction never clamps the anchor.
//! - Local search runs only over loaded text and returns at most [`MAX_SEARCH_MATCHES`] matches
//!   per page with a [`SearchContinuation`].
//! - [`BlockAction::Copy`] emits a [`CopyRequest`] carrying block identity and grapheme range
//!   rather than cloning the full body string.
//!
//! Search state and bounded windows (design correction for M4T05S0-101/102):
//! - [`SearchState`] is the query, the searched block's identity and version (`seq`), and the
//!   CURRENT match identified by its stable text position: its grapheme offset plus the byte offset
//!   of the match start inside that grapheme cluster ([`SearchMatch::byte_in_grapheme`]; several
//!   matches can start inside one cluster on combining marks or ZWJ). It never keeps an index into
//!   a page as state.
//! - Matches are held only as a bounded window: at most [`MAX_SEARCH_MATCHES`] consecutive matches
//!   in full-text order that contains the current match, plus a [`SearchContinuation`] to the first
//!   match after the window (`None` = confirmed no match after the window). There is never an
//!   unbounded match list.
//! - [`BlockAction::NextMatch`] / [`BlockAction::PrevMatch`] move to the adjacent match in full-text
//!   order. When the current match is the last / first of its window they fetch the next window
//!   from the continuation / the window of matches before the current one, and wrap to the first /
//!   last match of the text only at a confirmed end (no match after / before the current one).
//! - [`BlockAction::ContinueSearch`] jumps to the first match of the next window when there is one.
//! - A body refresh (a newer `UpsertBlock` or a `LoadBody`) rebuilds the window at the current
//!   match's stable position. Only when no match starts there any more does the single rule apply:
//!   nearest following match, else nearest preceding match, else no current match (the search stays
//!   open). Without a current match the window restarts at the first match of the text.
//!
//! Version and replay precondition (M4T05S0-004):
//! - Every [`BlockAction::UpsertBlock`] carries the block's committed event sequence number
//!   (`descriptor.seq`) as its monotonic version. Each genuine committed update to a block MUST
//!   carry a strictly greater `seq` than previously applied versions of that block.
//! - [`BlockState::apply`] enforces this version barrier locally by ignoring any `UpsertBlock`
//!   whose `descriptor.seq <= existing.seq`, so replaying historical or duplicate committed
//!   events never rewinds a block's descriptor, body, search state, or scroll anchor.
//! - Body cache loads and evictions for an already-applied version must go through
//!   [`BlockAction::LoadBody`] (matched against the current `seq`) and [`BlockAction::EvictBody`]
//!   rather than `UpsertBlock`.
//! - Callers remain responsible for not re-inserting permanently unrecoverable blocks after
//!   [`BlockAction::MarkUnrecoverable`] (no unbounded tombstone set is kept in S0).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::iter::Peekable;
use unicode_segmentation::{GraphemeIndices, UnicodeSegmentation};

/// CR-028 §1 client descriptor cache bound (informational; cache eviction lives in S2).
pub const MAX_CACHED_DESCRIPTORS: usize = 1_000;
/// CR-028 §1 client body cache bound in bytes (4 MiB; cache eviction lives in S2).
pub const MAX_CACHED_BODY_BYTES: usize = 4 * 1024 * 1024;
/// CR-028 §1 maximum in-flight page requests (S2/S3).
pub const MAX_IN_FLIGHT_PAGES: usize = 2;
/// CR-028 §1 maximum page body size in bytes (256 KiB; S2/S3).
pub const MAX_PAGE_BYTES: usize = 256 * 1024;
/// CR-028 §1/§2 maximum search matches returned per page (default and max limit = 100).
pub const MAX_SEARCH_MATCHES: usize = 100;
/// CR-028 §2 maximum search query length in UTF-8 bytes.
pub const MAX_SEARCH_QUERY_BYTES: usize = 256;

/// The eight public content block kinds (docs/03-ux.md, REQ-012).
/// `public.gap` and `public.diagnostic` remain event lines rather than a ninth kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BlockKind {
    Message,
    Task,
    Tool,
    Diff,
    Test,
    Evidence,
    Decision,
    Handoff,
}

impl BlockKind {
    pub const ALL: [BlockKind; 8] = [
        BlockKind::Message,
        BlockKind::Task,
        BlockKind::Tool,
        BlockKind::Diff,
        BlockKind::Test,
        BlockKind::Evidence,
        BlockKind::Decision,
        BlockKind::Handoff,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            BlockKind::Message => "message",
            BlockKind::Task => "task",
            BlockKind::Tool => "tool",
            BlockKind::Diff => "diff",
            BlockKind::Test => "test",
            BlockKind::Evidence => "evidence",
            BlockKind::Decision => "decision",
            BlockKind::Handoff => "handoff",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "message" => Some(BlockKind::Message),
            "task" => Some(BlockKind::Task),
            "tool" => Some(BlockKind::Tool),
            "diff" => Some(BlockKind::Diff),
            "test" => Some(BlockKind::Test),
            "evidence" => Some(BlockKind::Evidence),
            "decision" => Some(BlockKind::Decision),
            "handoff" => Some(BlockKind::Handoff),
            _ => None,
        }
    }
}

/// Metadata descriptor for one public block, stored separately from its body text (CR-028 §1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockDescriptor {
    pub block_id: String,
    pub kind: BlockKind,
    /// Run scope of this block (`None` for project-level blocks without a Run).
    pub run_id: Option<String>,
    /// Project-wide committed event sequence number that orders this block and acts as its
    /// monotonic version barrier for [`BlockAction::UpsertBlock`].
    pub seq: u64,
}

/// Availability state of a block's plain-text body, stored separately from [`BlockDescriptor`]
/// and [`Anchor`] (CR-028 §1).
///
/// Only [`BlockBody::Loaded`] carries inspectable plain text that may clamp an anchor or be
/// searched locally. [`BlockBody::NotLoaded`] and [`BlockBody::Evicted`] preserve anchor
/// offsets untouched so cache eviction never mimics a body shrinking to empty.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BlockBody {
    /// Body has not been fetched into local state yet.
    #[default]
    NotLoaded,
    /// Body was previously loaded and then evicted by a bounded cache.
    Evicted,
    /// Plain text is currently loaded (no borders, ANSI escapes, or hidden fields).
    Loaded(String),
}

impl BlockBody {
    pub fn as_loaded(&self) -> Option<&str> {
        match self {
            BlockBody::Loaded(text) => Some(text.as_str()),
            BlockBody::NotLoaded | BlockBody::Evicted => None,
        }
    }

    pub fn is_loaded(&self) -> bool {
        matches!(self, BlockBody::Loaded(_))
    }

    pub fn is_evicted(&self) -> bool {
        matches!(self, BlockBody::Evicted)
    }
}

/// Stable scroll/selection anchor `(block_id, grapheme_offset)` (CR-028 §1, AC-012-04).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub block_id: String,
    /// 0-based extended Unicode grapheme cluster index inside the block's plain text.
    pub grapheme_offset: usize,
}

/// Viewport dimensions for pure resize invariance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub cols: u16,
    pub rows: u16,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            cols: 120,
            rows: 40,
        }
    }
}

/// Filter over visible blocks; hiding an anchored block preserves it as a hidden anchor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockFilter {
    pub kinds: Option<Vec<BlockKind>>,
    pub run_id: Option<String>,
    pub text_contains: Option<String>,
}

impl BlockFilter {
    pub fn is_empty(&self) -> bool {
        self.kinds.is_none() && self.run_id.is_none() && self.text_contains.is_none()
    }

    pub fn matches(&self, descriptor: &BlockDescriptor, body: &BlockBody) -> bool {
        if let Some(kinds) = &self.kinds
            && !kinds.contains(&descriptor.kind)
        {
            return false;
        }
        if let Some(run_id) = &self.run_id
            && descriptor.run_id.as_deref() != Some(run_id.as_str())
        {
            return false;
        }
        if let Some(text) = &self.text_contains
            && !body
                .as_loaded()
                .is_some_and(|loaded| loaded.contains(text.as_str()))
        {
            return false;
        }
        true
    }
}

/// One literal UTF-8 match within a block's loaded plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub byte_offset: usize,
    pub byte_len: usize,
    /// Extended grapheme cluster index containing `byte_offset`.
    pub grapheme_offset: usize,
    /// Byte offset of the match start inside its grapheme cluster (`0` unless the match starts on
    /// a combining mark or ZWJ continuation). With `grapheme_offset` it is the match's stable text
    /// position.
    pub byte_in_grapheme: usize,
}

impl SearchMatch {
    /// Stable text position `(grapheme_offset, byte_in_grapheme)`; within one text its order is
    /// the full-text (byte) order of matches.
    fn position(&self) -> (usize, usize) {
        (self.grapheme_offset, self.byte_in_grapheme)
    }
}

/// Continuation cursor for resuming a bounded plain-text search over loaded text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchContinuation {
    /// Next UTF-8 byte offset (on a char boundary) from which to continue scanning.
    pub next_byte_offset: usize,
}

/// One bounded page of literal UTF-8 matches over loaded plain text (CR-028 §1/§2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage {
    pub matches: Vec<SearchMatch>,
    pub next_cursor: Option<SearchContinuation>,
}

/// Active bounded search state over a block's loaded plain text (CR-028 §1/§2); see the module
/// docs for the window and navigation rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchState {
    block_id: String,
    /// Descriptor version (`seq`) of the loaded body the window was computed over.
    seq: u64,
    query: String,
    /// Authoritative current match; `None` only when the loaded text has no match.
    current: Option<SearchMatch>,
    /// Bounded window: at most [`MAX_SEARCH_MATCHES`] consecutive matches in full-text order,
    /// containing `current`.
    matches: Vec<SearchMatch>,
    /// First match after the window; `None` means no match follows the window.
    next_cursor: Option<SearchContinuation>,
}

impl SearchState {
    pub fn block_id(&self) -> &str {
        &self.block_id
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn current_match(&self) -> Option<&SearchMatch> {
        self.current.as_ref()
    }

    /// Index of the current match inside [`SearchState::window`] (a view, not search state).
    pub fn current_index(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        self.matches
            .binary_search_by_key(&current.byte_offset, |m| m.byte_offset)
            .ok()
    }

    /// The bounded window of consecutive matches containing the current match.
    pub fn window(&self) -> &[SearchMatch] {
        &self.matches
    }

    pub fn next_cursor(&self) -> Option<SearchContinuation> {
        self.next_cursor
    }

    fn open(block_id: String, seq: u64, query: String, body: &str) -> Self {
        let mut search = Self {
            block_id,
            seq,
            query,
            current: None,
            matches: Vec::new(),
            next_cursor: None,
        };
        search.relocate(body, None);
        search
    }

    /// Rebuilds the window at `position` (`None` = start of text): the match starting there, else
    /// the nearest following match, else the nearest preceding match, else no match.
    fn relocate(&mut self, body: &str, position: Option<(usize, usize)>) {
        let start = position.map_or(0, |pos| byte_for_position(body, pos));
        let page = find_plain_text_matches_page(body, &self.query, start, MAX_SEARCH_MATCHES);
        if page.matches.is_empty() {
            let before =
                find_plain_text_matches_before(body, &self.query, start, MAX_SEARCH_MATCHES);
            self.set_window(before, None, false);
        } else {
            self.set_window(page.matches, page.next_cursor, true);
        }
    }

    /// Replaces the window and selects its first (`first`) or last match.
    fn set_window(
        &mut self,
        matches: Vec<SearchMatch>,
        next_cursor: Option<SearchContinuation>,
        first: bool,
    ) {
        self.current = if first {
            matches.first().cloned()
        } else {
            matches.last().cloned()
        };
        self.matches = matches;
        self.next_cursor = next_cursor;
    }

    /// Selects the first match of the next window, if a match follows the current window.
    fn continue_to_next_window(&mut self, body: &str) {
        let Some(cursor) = self.next_cursor else {
            return;
        };
        let page = find_plain_text_matches_page(
            body,
            &self.query,
            cursor.next_byte_offset,
            MAX_SEARCH_MATCHES,
        );
        if !page.matches.is_empty() {
            self.set_window(page.matches, page.next_cursor, true);
        }
    }

    /// Moves to the adjacent match in full-text order, fetching the next or previous bounded
    /// window when the current one is exhausted and wrapping only at a confirmed end of the text.
    fn step(&mut self, body: &str, forward: bool) {
        // Every constructor keeps the current match inside the window (asserted by the tests).
        let Some(idx) = self.current_index() else {
            return;
        };
        let adjacent = if forward {
            self.matches.get(idx + 1)
        } else {
            idx.checked_sub(1).and_then(|i| self.matches.get(i))
        };
        if let Some(adjacent) = adjacent.cloned() {
            self.current = Some(adjacent);
            return;
        }
        if forward {
            // Last match of the window: continue after it, or wrap when none follows.
            let mut page = match self.next_cursor {
                Some(cursor) => find_plain_text_matches_page(
                    body,
                    &self.query,
                    cursor.next_byte_offset,
                    MAX_SEARCH_MATCHES,
                ),
                None => SearchPage {
                    matches: Vec::new(),
                    next_cursor: None,
                },
            };
            if page.matches.is_empty() {
                page = find_plain_text_matches_page(body, &self.query, 0, MAX_SEARCH_MATCHES);
            }
            self.set_window(page.matches, page.next_cursor, true);
        } else {
            // First match of the window: the window before it, or wrap when none precedes.
            let window_start = self.matches.first().map_or(0, |m| m.byte_offset);
            let before =
                find_plain_text_matches_before(body, &self.query, window_start, MAX_SEARCH_MATCHES);
            if before.is_empty() {
                let last = find_plain_text_matches_before(
                    body,
                    &self.query,
                    body.len(),
                    MAX_SEARCH_MATCHES,
                );
                self.set_window(last, None, false);
            } else {
                let next = Some(SearchContinuation {
                    next_byte_offset: window_start,
                });
                self.set_window(before, next, false);
            }
        }
    }
}

/// Grapheme range within a block's plain text requested for export/copy (CR-028 §1 & §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphemeRange {
    /// Inclusive 0-based start grapheme index.
    pub start: usize,
    /// Exclusive end grapheme index (`None` means through the end of the full block body,
    /// e.g. when the body is not loaded or evicted and the reader will stream it).
    pub end: Option<usize>,
}

/// Pure copy request emitted by [`BlockAction::Copy`].
/// Carries block identity and grapheme range rather than cloning the full body text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRequest {
    pub block_id: String,
    pub kind: BlockKind,
    pub grapheme_range: GraphemeRange,
}

/// Pure diagnostic notices emitted when clamping or falling back an anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    AnchorClamped {
        block_id: String,
        requested: usize,
        clamped: usize,
    },
    AnchorUnrecoverable {
        lost_block_id: String,
        lost_run_id: Option<String>,
        fallback_block_id: Option<String>,
    },
}

/// Pure effect emitted by a block action (never executes tools, tests, or I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockEffect {
    None,
    RequestCopy(CopyRequest),
}

/// Outcome of applying one [`BlockAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOutcome {
    pub effect: BlockEffect,
    pub notices: Vec<Notice>,
}

/// Actions handled uniformly across all eight public block kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockAction {
    Select(String),
    SelectNext,
    SelectPrev,
    Expand,
    Collapse,
    ToggleExpand,
    Fullscreen,
    Return,
    Search(String),
    ContinueSearch,
    NextMatch,
    PrevMatch,
    Copy,
    SetGraphemeOffset(usize),
    ScrollGraphemes(isize),
    SetFilter(BlockFilter),
    ClearFilter,
    Resize(Viewport),
    UpsertBlock {
        descriptor: BlockDescriptor,
        body: BlockBody,
    },
    LoadBody {
        block_id: String,
        seq: u64,
        text: String,
    },
    EvictBody(String),
    MarkUnrecoverable(String),
}

/// Ordered local action layers on the currently anchored block so `Return`/Esc leaves
/// exactly one layer, the last one entered (CR-028 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionLayer {
    Expand,
    Search,
    Fullscreen,
}

/// Saved parent anchor restored when leaving fullscreen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReturnPoint {
    anchor: Anchor,
    run_id: Option<String>,
    seq: u64,
}

/// Pure state machine for public block actions, anchors, search, and filtering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockState {
    descriptors: Vec<BlockDescriptor>,
    bodies: BTreeMap<String, BlockBody>,
    anchor: Option<Anchor>,
    expanded: BTreeSet<String>,
    fullscreen: Option<String>,
    return_point: Option<ReturnPoint>,
    filter: BlockFilter,
    viewport: Viewport,
    search: Option<SearchState>,
    layer_stack: Vec<ActionLayer>,
}

impl BlockState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, action: BlockAction) -> StepOutcome {
        let mut notices = Vec::new();
        let mut effect = BlockEffect::None;

        match action {
            BlockAction::Select(block_id) => {
                self.select_id(&block_id);
            }
            BlockAction::SelectNext => {
                self.select_adjacent(true);
            }
            BlockAction::SelectPrev => {
                self.select_adjacent(false);
            }
            BlockAction::Expand => {
                if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone())
                    && self.expanded.insert(id)
                {
                    self.push_layer(ActionLayer::Expand);
                }
            }
            BlockAction::Collapse => {
                if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone()) {
                    self.collapse_id(&id);
                }
            }
            BlockAction::ToggleExpand => {
                if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone()) {
                    if self.expanded.contains(&id) {
                        self.collapse_id(&id);
                    } else {
                        self.expanded.insert(id);
                        self.push_layer(ActionLayer::Expand);
                    }
                }
            }
            BlockAction::Fullscreen => {
                if self.fullscreen.is_none()
                    && let Some(anchor) = self.visible_anchor().cloned()
                    && let Some(desc) = self.descriptor(&anchor.block_id)
                {
                    let run_id = desc.run_id.clone();
                    let seq = desc.seq;
                    self.fullscreen = Some(anchor.block_id.clone());
                    self.return_point = Some(ReturnPoint {
                        anchor,
                        run_id,
                        seq,
                    });
                    self.push_layer(ActionLayer::Fullscreen);
                }
            }
            BlockAction::Return => {
                let pop_idx = self.layer_stack.iter().rposition(|layer| match layer {
                    ActionLayer::Fullscreen | ActionLayer::Search => true,
                    ActionLayer::Expand => self.visible_anchor().is_some(),
                });
                if let Some(idx) = pop_idx {
                    match self.layer_stack.remove(idx) {
                        ActionLayer::Fullscreen => {
                            self.fullscreen = None;
                            if let Some(rp) = self.return_point.take() {
                                if self.descriptor(&rp.anchor.block_id).is_some() {
                                    self.anchor = Some(rp.anchor);
                                    self.clamp_anchor(&mut notices);
                                } else {
                                    self.fallback_unrecoverable(
                                        &rp.anchor.block_id,
                                        rp.run_id,
                                        rp.seq,
                                        &mut notices,
                                    );
                                }
                            }
                        }
                        ActionLayer::Search => {
                            self.search = None;
                        }
                        ActionLayer::Expand => {
                            if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone()) {
                                self.expanded.remove(&id);
                            }
                        }
                    }
                }
            }
            BlockAction::Search(query) => {
                if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone())
                    && let Some(seq) = self.descriptor(&id).map(|d| d.seq)
                    && let Some(body) = self.loaded_body(&id)
                {
                    let search = SearchState::open(id, seq, query, body);
                    self.search = Some(search);
                    self.raise_layer(ActionLayer::Search);
                }
            }
            BlockAction::ContinueSearch => {
                self.with_active_search(SearchState::continue_to_next_window);
            }
            BlockAction::NextMatch => {
                self.with_active_search(|search, body| search.step(body, true));
            }
            BlockAction::PrevMatch => {
                self.with_active_search(|search, body| search.step(body, false));
            }
            BlockAction::Copy => {
                if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone())
                    && let Some(desc) = self.descriptor(&id)
                {
                    let end = self.loaded_body(&id).map(grapheme_count);
                    effect = BlockEffect::RequestCopy(CopyRequest {
                        block_id: desc.block_id.clone(),
                        kind: desc.kind,
                        grapheme_range: GraphemeRange { start: 0, end },
                    });
                }
            }
            BlockAction::SetGraphemeOffset(requested) => {
                if let Some(anchor) = self.anchor.as_mut() {
                    anchor.grapheme_offset = requested;
                    self.clamp_anchor(&mut notices);
                }
            }
            BlockAction::ScrollGraphemes(delta) => {
                if let Some(anchor) = self.anchor.as_mut() {
                    anchor.grapheme_offset = if delta >= 0 {
                        anchor.grapheme_offset.saturating_add(delta as usize)
                    } else {
                        anchor.grapheme_offset.saturating_sub(delta.unsigned_abs())
                    };
                    self.clamp_anchor(&mut notices);
                }
            }
            BlockAction::SetFilter(filter) => {
                self.filter = filter;
            }
            BlockAction::ClearFilter => {
                self.filter = BlockFilter::default();
            }
            BlockAction::Resize(viewport) => {
                self.viewport = viewport;
            }
            BlockAction::UpsertBlock { descriptor, body } => {
                self.upsert_block(descriptor, body, &mut notices);
            }
            BlockAction::LoadBody {
                block_id,
                seq,
                text,
            } => {
                self.load_body(&block_id, seq, text, &mut notices);
            }
            BlockAction::EvictBody(block_id) => {
                self.evict_body(&block_id);
            }
            BlockAction::MarkUnrecoverable(block_id) => {
                self.mark_unrecoverable(&block_id, &mut notices);
            }
        }

        StepOutcome { effect, notices }
    }

    pub fn anchor(&self) -> Option<&Anchor> {
        self.anchor.as_ref()
    }

    pub fn visible_anchor(&self) -> Option<&Anchor> {
        let anchor = self.anchor.as_ref()?;
        let desc = self.descriptor(&anchor.block_id)?;
        let body = self.body(&anchor.block_id)?;
        self.filter.matches(desc, body).then_some(anchor)
    }

    pub fn is_anchor_hidden(&self) -> bool {
        match self.anchor.as_ref() {
            Some(anchor) => self
                .descriptor(&anchor.block_id)
                .zip(self.body(&anchor.block_id))
                .is_some_and(|(desc, body)| !self.filter.matches(desc, body)),
            None => false,
        }
    }

    pub fn is_expanded(&self, block_id: &str) -> bool {
        self.expanded.contains(block_id)
    }

    pub fn fullscreen_block(&self) -> Option<&str> {
        self.fullscreen.as_deref()
    }

    pub fn search(&self) -> Option<&SearchState> {
        self.search.as_ref()
    }

    pub fn action_layers(&self) -> &[ActionLayer] {
        &self.layer_stack
    }

    pub fn filter(&self) -> &BlockFilter {
        &self.filter
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    pub fn descriptors(&self) -> &[BlockDescriptor] {
        &self.descriptors
    }

    pub fn visible_descriptors(&self) -> Vec<&BlockDescriptor> {
        self.descriptors
            .iter()
            .filter(|desc| {
                self.bodies
                    .get(&desc.block_id)
                    .is_some_and(|body| self.filter.matches(desc, body))
            })
            .collect()
    }

    pub fn descriptor(&self, block_id: &str) -> Option<&BlockDescriptor> {
        self.descriptors.iter().find(|d| d.block_id == block_id)
    }

    pub fn body(&self, block_id: &str) -> Option<&BlockBody> {
        self.bodies.get(block_id)
    }

    pub fn loaded_body(&self, block_id: &str) -> Option<&str> {
        self.bodies.get(block_id).and_then(BlockBody::as_loaded)
    }

    fn push_layer(&mut self, layer: ActionLayer) {
        if !self.layer_stack.contains(&layer) {
            self.layer_stack.push(layer);
        }
    }

    fn raise_layer(&mut self, layer: ActionLayer) {
        self.layer_stack.retain(|existing| *existing != layer);
        self.layer_stack.push(layer);
    }

    fn remove_layer(&mut self, layer: ActionLayer) {
        self.layer_stack.retain(|existing| *existing != layer);
    }

    fn sync_layers_for_anchor(&mut self) {
        self.layer_stack.clear();
        if let Some(anchor) = &self.anchor
            && self.expanded.contains(&anchor.block_id)
        {
            self.layer_stack.push(ActionLayer::Expand);
        }
        if self.search.is_some() {
            self.layer_stack.push(ActionLayer::Search);
        }
        if self.fullscreen.is_some() {
            self.layer_stack.push(ActionLayer::Fullscreen);
        }
    }

    fn select_id(&mut self, block_id: &str) {
        if self.descriptor(block_id).is_none() {
            return;
        }
        if self.anchor.as_ref().is_some_and(|a| a.block_id == block_id) {
            return;
        }
        self.anchor = Some(Anchor {
            block_id: block_id.to_owned(),
            grapheme_offset: 0,
        });
        self.fullscreen = None;
        self.return_point = None;
        if self.search.as_ref().is_some_and(|s| s.block_id != block_id) {
            self.search = None;
        }
        self.sync_layers_for_anchor();
    }

    fn select_adjacent(&mut self, forward: bool) {
        let visible = self.visible_descriptors();
        if visible.is_empty() {
            return;
        }
        let target_id = match &self.anchor {
            None => {
                if forward {
                    visible[0].block_id.clone()
                } else {
                    visible[visible.len() - 1].block_id.clone()
                }
            }
            Some(anchor) => {
                if let Some(pos) = visible.iter().position(|d| d.block_id == anchor.block_id) {
                    let next_pos = if forward {
                        (pos + 1).min(visible.len() - 1)
                    } else {
                        pos.saturating_sub(1)
                    };
                    visible[next_pos].block_id.clone()
                } else if let Some(hidden) = self.descriptor(&anchor.block_id) {
                    let key = (hidden.seq, hidden.block_id.as_str());
                    if forward {
                        visible
                            .iter()
                            .find(|d| (d.seq, d.block_id.as_str()) > key)
                            .unwrap_or(&visible[0])
                            .block_id
                            .clone()
                    } else {
                        visible
                            .iter()
                            .rev()
                            .find(|d| (d.seq, d.block_id.as_str()) < key)
                            .unwrap_or(&visible[visible.len() - 1])
                            .block_id
                            .clone()
                    }
                } else {
                    return;
                }
            }
        };
        self.select_id(&target_id);
    }

    fn collapse_id(&mut self, block_id: &str) {
        self.expanded.remove(block_id);
        if self.anchor.as_ref().is_some_and(|a| a.block_id == block_id) {
            self.remove_layer(ActionLayer::Expand);
        }
        if self.fullscreen.as_deref() == Some(block_id) {
            self.fullscreen = None;
            self.return_point = None;
            self.remove_layer(ActionLayer::Fullscreen);
        }
    }

    /// Runs `f` on the active search and its loaded body when the search is on the visible
    /// anchor at the body's current version.
    fn with_active_search(&mut self, f: impl FnOnce(&mut SearchState, &str)) {
        let visible_id = self.visible_anchor().map(|a| a.block_id.clone());
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if visible_id.as_deref() != Some(search.block_id.as_str()) {
            return;
        }
        let current_seq = self
            .descriptors
            .iter()
            .find(|d| d.block_id == search.block_id)
            .map(|d| d.seq);
        if current_seq != Some(search.seq) {
            return;
        }
        let Some(body) = self
            .bodies
            .get(&search.block_id)
            .and_then(BlockBody::as_loaded)
        else {
            return;
        };
        f(search, body);
    }

    /// Rebuilds the searched block's window after its body changed, keeping the current match's
    /// stable position (module docs); drops the search when the body is no longer loaded.
    fn refresh_search_for_block(&mut self, block_id: &str) {
        if !self.search.as_ref().is_some_and(|s| s.block_id == block_id) {
            return;
        }
        let loaded_seq = self
            .descriptor(block_id)
            .map(|d| d.seq)
            .filter(|_| self.loaded_body(block_id).is_some());
        let Some(seq) = loaded_seq else {
            self.search = None;
            self.remove_layer(ActionLayer::Search);
            return;
        };
        let (Some(search), Some(body)) = (
            self.search.as_mut(),
            self.bodies.get(block_id).and_then(BlockBody::as_loaded),
        ) else {
            return;
        };
        search.seq = seq;
        let position = search.current.as_ref().map(SearchMatch::position);
        search.relocate(body, position);
    }

    fn upsert_block(
        &mut self,
        descriptor: BlockDescriptor,
        body: BlockBody,
        notices: &mut Vec<Notice>,
    ) {
        if let Some(idx) = self
            .descriptors
            .iter()
            .position(|d| d.block_id == descriptor.block_id)
        {
            // Monotonic version barrier (M4T05S0-004): ignore older or equal event seq so
            // replaying historical committed events never rewinds body text or clamps the anchor.
            if descriptor.seq <= self.descriptors[idx].seq {
                return;
            }
            let block_id = descriptor.block_id.clone();
            self.descriptors[idx] = descriptor;
            self.bodies.insert(block_id.clone(), body);
            self.descriptors
                .sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.block_id.cmp(&b.block_id)));
            if let Some(rp) = self.return_point.as_mut()
                && rp.anchor.block_id == block_id
                && let Some(updated) = self.descriptors.iter().find(|d| d.block_id == block_id)
            {
                rp.run_id = updated.run_id.clone();
                rp.seq = updated.seq;
            }
            if self.anchor.as_ref().is_some_and(|a| a.block_id == block_id) {
                self.clamp_anchor(notices);
            }
            self.refresh_search_for_block(&block_id);
            return;
        }
        let block_id = descriptor.block_id.clone();
        let pos = self.descriptors.partition_point(|d| {
            (d.seq, d.block_id.as_str()) < (descriptor.seq, descriptor.block_id.as_str())
        });
        self.descriptors.insert(pos, descriptor);
        self.bodies.insert(block_id, body);
    }

    fn load_body(&mut self, block_id: &str, seq: u64, text: String, notices: &mut Vec<Notice>) {
        let Some(desc) = self.descriptor(block_id) else {
            return;
        };
        if desc.seq != seq {
            return;
        }
        self.bodies
            .insert(block_id.to_owned(), BlockBody::Loaded(text));
        if self.anchor.as_ref().is_some_and(|a| a.block_id == block_id) {
            self.clamp_anchor(notices);
        }
        self.refresh_search_for_block(block_id);
    }

    fn evict_body(&mut self, block_id: &str) {
        if self.descriptor(block_id).is_none() {
            return;
        }
        self.bodies.insert(block_id.to_owned(), BlockBody::Evicted);
        // Never clamp the anchor on eviction; only drop local search over evicted text.
        if self.search.as_ref().is_some_and(|s| s.block_id == block_id) {
            self.search = None;
            self.remove_layer(ActionLayer::Search);
        }
    }

    fn mark_unrecoverable(&mut self, block_id: &str, notices: &mut Vec<Notice>) {
        let Some(idx) = self.descriptors.iter().position(|d| d.block_id == block_id) else {
            return;
        };
        let lost = self.descriptors.remove(idx);
        self.bodies.remove(&lost.block_id);
        self.expanded.remove(&lost.block_id);
        if self
            .search
            .as_ref()
            .is_some_and(|s| s.block_id == lost.block_id)
        {
            self.search = None;
            self.remove_layer(ActionLayer::Search);
        }
        if self.fullscreen.as_deref() == Some(lost.block_id.as_str()) {
            self.fullscreen = None;
            self.return_point = None;
            self.remove_layer(ActionLayer::Fullscreen);
        }
        if self
            .anchor
            .as_ref()
            .is_some_and(|a| a.block_id == lost.block_id)
        {
            self.fallback_unrecoverable(&lost.block_id, lost.run_id, lost.seq, notices);
        }
    }

    /// Single invariant gate for clamping `self.anchor.grapheme_offset` to the block's last
    /// grapheme when and only when its body is [`BlockBody::Loaded`].
    fn clamp_anchor(&mut self, notices: &mut Vec<Notice>) {
        let Some(anchor) = self.anchor.as_ref() else {
            return;
        };
        let Some(body) = self.loaded_body(&anchor.block_id) else {
            return;
        };
        let requested = anchor.grapheme_offset;
        let (clamped, was_clamped) = clamp_grapheme_offset(body, requested);
        if was_clamped {
            let block_id = anchor.block_id.clone();
            if let Some(a) = self.anchor.as_mut() {
                a.grapheme_offset = clamped;
            }
            notices.push(Notice::AnchorClamped {
                block_id,
                requested,
                clamped,
            });
        }
    }

    /// Single invariant gate for resolving an unrecoverable anchored block:
    /// closest previous block by sequence in the full same-Run set, else closest next in the
    /// full same-Run set, never a block of another Run. Any active filter only determines
    /// whether the restored anchor is hidden, never which block is chosen.
    fn fallback_unrecoverable(
        &mut self,
        lost_block_id: &str,
        lost_run_id: Option<String>,
        lost_seq: u64,
        notices: &mut Vec<Notice>,
    ) {
        let same_run: Vec<&BlockDescriptor> = self
            .descriptors
            .iter()
            .filter(|d| d.run_id == lost_run_id)
            .collect();
        let lost_key = (lost_seq, lost_block_id);
        let chosen = same_run
            .iter()
            .copied()
            .filter(|d| (d.seq, d.block_id.as_str()) < lost_key)
            .max_by_key(|d| (d.seq, d.block_id.as_str()))
            .or_else(|| {
                same_run
                    .iter()
                    .copied()
                    .filter(|d| (d.seq, d.block_id.as_str()) > lost_key)
                    .min_by_key(|d| (d.seq, d.block_id.as_str()))
            })
            .map(|d| d.block_id.clone());

        self.anchor = chosen.as_ref().map(|id| Anchor {
            block_id: id.clone(),
            grapheme_offset: 0,
        });
        if let Some(search) = &self.search
            && self
                .anchor
                .as_ref()
                .is_none_or(|a| a.block_id != search.block_id)
        {
            self.search = None;
        }
        self.sync_layers_for_anchor();
        notices.push(Notice::AnchorUnrecoverable {
            lost_block_id: lost_block_id.to_owned(),
            lost_run_id,
            fallback_block_id: chosen,
        });
    }
}

/// Number of extended Unicode grapheme clusters in `text`.
pub fn grapheme_count(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Last valid 0-based grapheme offset in `text` (`0` when empty).
pub fn last_grapheme_offset(text: &str) -> usize {
    grapheme_count(text).saturating_sub(1)
}

/// Byte offset of the `grapheme_offset`-th extended grapheme cluster in `text`
/// (clamped to the last grapheme boundary, or `0` when empty).
pub fn byte_offset_for_grapheme(text: &str, grapheme_offset: usize) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.grapheme_indices(true)
        .nth(grapheme_offset)
        .or_else(|| text.grapheme_indices(true).next_back())
        .map_or(0, |(idx, _)| idx)
}

/// Clamp `requested` to the last grapheme offset of `text`, returning `(clamped, was_clamped)`.
pub fn clamp_grapheme_offset(text: &str, requested: usize) -> (usize, bool) {
    let max = last_grapheme_offset(text);
    if requested > max {
        (max, true)
    } else {
        (requested, false)
    }
}

/// Forward scanner over every literal match start (overlaps kept) at or after a byte offset,
/// tracking each match's grapheme cluster with O(1) extra memory.
struct MatchScanner<'a> {
    body: &'a str,
    query: &'a str,
    pos: usize,
    done: bool,
    graphemes: Peekable<GraphemeIndices<'a>>,
    grapheme_offset: usize,
    cluster_start: Option<usize>,
}

impl<'a> MatchScanner<'a> {
    fn new(body: &'a str, query: &'a str, start_byte_offset: usize) -> Self {
        Self {
            body,
            query,
            pos: start_byte_offset,
            done: query.is_empty() || !body.is_char_boundary(start_byte_offset),
            graphemes: body.grapheme_indices(true).peekable(),
            grapheme_offset: 0,
            cluster_start: None,
        }
    }
}

impl Iterator for MatchScanner<'_> {
    type Item = SearchMatch;

    fn next(&mut self) -> Option<SearchMatch> {
        if self.done {
            return None;
        }
        let Some(rel) = self
            .body
            .get(self.pos..)
            .and_then(|rest| rest.find(self.query))
        else {
            self.done = true;
            return None;
        };
        let byte_offset = self.pos + rel;
        while let Some(&(g_start, _)) = self.graphemes.peek() {
            if g_start > byte_offset {
                break;
            }
            self.graphemes.next();
            if self.cluster_start.is_some() {
                self.grapheme_offset += 1;
            }
            self.cluster_start = Some(g_start);
        }
        let cluster_start = self.cluster_start.unwrap_or(0);
        // Resume one character later so overlapping matches are kept.
        let ch_len = self.body[byte_offset..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        self.pos = byte_offset + ch_len;
        Some(SearchMatch {
            byte_offset,
            byte_len: self.query.len(),
            grapheme_offset: self.grapheme_offset,
            byte_in_grapheme: byte_offset - cluster_start,
        })
    }
}

/// Literal UTF-8 search (no regex) over loaded plain text, returning at most
/// `limit.min(MAX_SEARCH_MATCHES)` matches starting at or after `start_byte_offset`, preserving
/// overlapping matches in strictly increasing `byte_offset` order, snapping each match's
/// `grapheme_offset` to its cluster start, and returning a [`SearchContinuation`] whenever
/// additional matches remain.
pub fn find_plain_text_matches_page(
    body: &str,
    query: &str,
    start_byte_offset: usize,
    limit: usize,
) -> SearchPage {
    let cap = limit.min(MAX_SEARCH_MATCHES);
    let mut matches = Vec::new();
    if cap == 0 {
        return SearchPage {
            matches,
            next_cursor: None,
        };
    }
    for found in MatchScanner::new(body, query, start_byte_offset) {
        if matches.len() == cap {
            return SearchPage {
                matches,
                next_cursor: Some(SearchContinuation {
                    next_byte_offset: found.byte_offset,
                }),
            };
        }
        matches.push(found);
    }
    SearchPage {
        matches,
        next_cursor: None,
    }
}

/// The last at most `limit.min(MAX_SEARCH_MATCHES)` matches starting strictly before
/// `end_byte_offset`, in increasing `byte_offset` order (a bounded ring buffer over one forward
/// scan; never an unbounded match list).
fn find_plain_text_matches_before(
    body: &str,
    query: &str,
    end_byte_offset: usize,
    limit: usize,
) -> Vec<SearchMatch> {
    let cap = limit.min(MAX_SEARCH_MATCHES);
    if cap == 0 {
        return Vec::new();
    }
    let mut window = VecDeque::with_capacity(cap);
    for found in MatchScanner::new(body, query, 0).take_while(|m| m.byte_offset < end_byte_offset) {
        if window.len() == cap {
            window.pop_front();
        }
        window.push_back(found);
    }
    window.into()
}

/// First byte offset in `body` at or after the stable position
/// `(grapheme_offset, byte_in_grapheme)`: `body.len()` when the grapheme no longer exists.
fn byte_for_position(body: &str, (grapheme_offset, byte_in_grapheme): (usize, usize)) -> usize {
    let Some((start, cluster)) = body.grapheme_indices(true).nth(grapheme_offset) else {
        return body.len();
    };
    let mut byte = start + byte_in_grapheme.min(cluster.len());
    while !body.is_char_boundary(byte) {
        byte += 1;
    }
    byte
}

#[cfg(test)]
mod tests;

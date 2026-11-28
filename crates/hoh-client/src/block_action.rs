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

use std::collections::{BTreeMap, BTreeSet};
use unicode_segmentation::UnicodeSegmentation;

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

/// Active bounded search state over a block's loaded plain text (CR-028 §1/§2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchState {
    pub block_id: String,
    pub query: String,
    /// At most [`MAX_SEARCH_MATCHES`] matches for the current page.
    pub matches: Vec<SearchMatch>,
    pub current: Option<usize>,
    /// Continuation cursor when additional matches remain in the loaded text.
    pub next_cursor: Option<SearchContinuation>,
}

impl SearchState {
    pub fn current_match(&self) -> Option<&SearchMatch> {
        self.current.and_then(|i| self.matches.get(i))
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
                    && let Some(body) = self.loaded_body(&id)
                {
                    let page = find_plain_text_matches_page(body, &query, 0, MAX_SEARCH_MATCHES);
                    let current = (!page.matches.is_empty()).then_some(0);
                    self.search = Some(SearchState {
                        block_id: id,
                        query,
                        matches: page.matches,
                        current,
                        next_cursor: page.next_cursor,
                    });
                    self.raise_layer(ActionLayer::Search);
                }
            }
            BlockAction::ContinueSearch => {
                self.continue_search();
            }
            BlockAction::NextMatch => {
                self.step_search(true);
            }
            BlockAction::PrevMatch => {
                self.step_search(false);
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

    fn continue_search(&mut self) {
        let visible_id = self.visible_anchor().map(|a| a.block_id.clone());
        let Some((block_id, query, cursor)) = self.search.as_ref().and_then(|s| {
            let cursor = s.next_cursor?;
            (visible_id.as_deref() == Some(s.block_id.as_str()))
                .then(|| (s.block_id.clone(), s.query.clone(), cursor))
        }) else {
            return;
        };
        let Some(body) = self.loaded_body(&block_id) else {
            return;
        };
        let page =
            find_plain_text_matches_page(body, &query, cursor.next_byte_offset, MAX_SEARCH_MATCHES);
        let current = (!page.matches.is_empty()).then_some(0);
        if let Some(search) = self.search.as_mut() {
            search.matches = page.matches;
            search.current = current;
            search.next_cursor = page.next_cursor;
        }
    }

    fn step_search(&mut self, forward: bool) {
        let visible_id = self.visible_anchor().map(|a| a.block_id.clone());
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.matches.is_empty() || visible_id.as_deref() != Some(search.block_id.as_str()) {
            return;
        }
        let len = search.matches.len();
        search.current = Some(match search.current {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None => 0,
        });
    }

    fn refresh_search_for_block(&mut self, block_id: &str) {
        if !self.search.as_ref().is_some_and(|s| s.block_id == block_id) {
            return;
        }
        let Some(updated_body) = self.loaded_body(block_id).map(str::to_owned) else {
            self.search = None;
            self.remove_layer(ActionLayer::Search);
            return;
        };
        if let Some(search) = self.search.as_mut() {
            let prev_offset = search.current_match().map(|m| m.byte_offset);
            let page =
                find_plain_text_matches_page(&updated_body, &search.query, 0, MAX_SEARCH_MATCHES);
            search.matches = page.matches;
            search.next_cursor = page.next_cursor;
            search.current = if search.matches.is_empty() {
                None
            } else if let Some(offset) = prev_offset {
                search
                    .matches
                    .iter()
                    .position(|m| m.byte_offset == offset)
                    .or_else(|| search.current.map(|i| i.min(search.matches.len() - 1)))
                    .or(Some(0))
            } else {
                Some(0)
            };
        }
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
    if query.is_empty()
        || cap == 0
        || start_byte_offset >= body.len()
        || !body.is_char_boundary(start_byte_offset)
        || body.len() - start_byte_offset < query.len()
    {
        return SearchPage {
            matches: Vec::new(),
            next_cursor: None,
        };
    }

    let mut graphemes = body.grapheme_indices(true).peekable();
    let mut current_grapheme: usize = 0;
    let mut seen_any_grapheme = false;

    let mut matches = Vec::new();
    let mut pos = start_byte_offset;
    while pos + query.len() <= body.len() {
        let Some(rel) = body[pos..].find(query) else {
            break;
        };
        let byte_offset = pos + rel;
        if matches.len() == cap {
            return SearchPage {
                matches,
                next_cursor: Some(SearchContinuation {
                    next_byte_offset: byte_offset,
                }),
            };
        }
        while let Some(&(g_start, _)) = graphemes.peek() {
            if g_start <= byte_offset {
                graphemes.next();
                if seen_any_grapheme {
                    current_grapheme += 1;
                } else {
                    seen_any_grapheme = true;
                }
            } else {
                break;
            }
        }
        matches.push(SearchMatch {
            byte_offset,
            byte_len: query.len(),
            grapheme_offset: current_grapheme,
        });
        let Some(ch) = body[byte_offset..].chars().next() else {
            break;
        };
        pos = byte_offset + ch.len_utf8();
    }

    SearchPage {
        matches,
        next_cursor: None,
    }
}

#[cfg(test)]
mod tests;

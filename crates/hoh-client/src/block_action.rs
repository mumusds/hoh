//! Pure state machine for the eight public content block kinds and their local UI actions
//! (REQ-012, CR-028 §1 & §4, docs/03-ux.md).
//!
//! No TUI, terminal, host, or filesystem I/O lives here: later slices wire this state machine
//! into the TUI shell and on-demand artifact reader.

use std::collections::BTreeSet;
use unicode_segmentation::UnicodeSegmentation;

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

/// One public block tracked by the pure state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub block_id: String,
    pub kind: BlockKind,
    /// Run scope of this block (`None` for project-level blocks without a Run).
    pub run_id: Option<String>,
    /// Project-wide committed event sequence number.
    pub seq: u64,
    /// Plain text of the block (no borders, ANSI escapes, or hidden fields).
    pub body: String,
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

    pub fn matches(&self, block: &Block) -> bool {
        if let Some(kinds) = &self.kinds
            && !kinds.contains(&block.kind)
        {
            return false;
        }
        if let Some(run_id) = &self.run_id
            && block.run_id.as_deref() != Some(run_id.as_str())
        {
            return false;
        }
        if let Some(text) = &self.text_contains
            && !block.body.contains(text.as_str())
        {
            return false;
        }
        true
    }
}

/// One literal UTF-8 match within a block's plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub byte_offset: usize,
    pub byte_len: usize,
    /// Extended grapheme cluster index containing `byte_offset`.
    pub grapheme_offset: usize,
}

/// Active search state over a block's plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchState {
    pub block_id: String,
    pub query: String,
    pub matches: Vec<SearchMatch>,
    pub current: Option<usize>,
}

impl SearchState {
    pub fn current_match(&self) -> Option<&SearchMatch> {
        self.current.and_then(|i| self.matches.get(i))
    }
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
    CopyPlainText {
        block_id: String,
        kind: BlockKind,
        text: String,
    },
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
    NextMatch,
    PrevMatch,
    Copy,
    SetGraphemeOffset(usize),
    ScrollGraphemes(isize),
    SetFilter(BlockFilter),
    ClearFilter,
    Resize(Viewport),
    UpsertBlock(Block),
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
    blocks: Vec<Block>,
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
                    && let Some(block) = self.block(&anchor.block_id)
                {
                    let run_id = block.run_id.clone();
                    let seq = block.seq;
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
                                if self.block(&rp.anchor.block_id).is_some() {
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
                    && let Some(block) = self.block(&id)
                {
                    let matches = find_plain_text_matches(&block.body, &query);
                    let current = (!matches.is_empty()).then_some(0);
                    self.search = Some(SearchState {
                        block_id: id,
                        query,
                        matches,
                        current,
                    });
                    self.raise_layer(ActionLayer::Search);
                }
            }
            BlockAction::NextMatch => {
                self.step_search(true);
            }
            BlockAction::PrevMatch => {
                self.step_search(false);
            }
            BlockAction::Copy => {
                if let Some(id) = self.visible_anchor().map(|a| a.block_id.clone())
                    && let Some(block) = self.block(&id)
                {
                    effect = BlockEffect::CopyPlainText {
                        block_id: block.block_id.clone(),
                        kind: block.kind,
                        text: block.body.clone(),
                    };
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
            BlockAction::UpsertBlock(block) => {
                self.upsert_block(block, &mut notices);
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
        let block = self.block(&anchor.block_id)?;
        self.filter.matches(block).then_some(anchor)
    }

    pub fn is_anchor_hidden(&self) -> bool {
        match self.anchor.as_ref() {
            Some(anchor) => self
                .block(&anchor.block_id)
                .is_some_and(|block| !self.filter.matches(block)),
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

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn visible_blocks(&self) -> Vec<&Block> {
        self.blocks
            .iter()
            .filter(|b| self.filter.matches(b))
            .collect()
    }

    pub fn block(&self, block_id: &str) -> Option<&Block> {
        self.blocks.iter().find(|b| b.block_id == block_id)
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
        if self.block(block_id).is_none() {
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
        let visible = self.visible_blocks();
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
                if let Some(pos) = visible.iter().position(|b| b.block_id == anchor.block_id) {
                    let next_pos = if forward {
                        (pos + 1).min(visible.len() - 1)
                    } else {
                        pos.saturating_sub(1)
                    };
                    visible[next_pos].block_id.clone()
                } else if let Some(hidden) = self.block(&anchor.block_id) {
                    let key = (hidden.seq, hidden.block_id.as_str());
                    if forward {
                        visible
                            .iter()
                            .find(|b| (b.seq, b.block_id.as_str()) > key)
                            .unwrap_or(&visible[0])
                            .block_id
                            .clone()
                    } else {
                        visible
                            .iter()
                            .rev()
                            .find(|b| (b.seq, b.block_id.as_str()) < key)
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

    fn upsert_block(&mut self, block: Block, notices: &mut Vec<Notice>) {
        if let Some(idx) = self
            .blocks
            .iter()
            .position(|b| b.block_id == block.block_id)
        {
            if self.blocks[idx] == block {
                return;
            }
            let block_id = block.block_id.clone();
            let seq_changed = self.blocks[idx].seq != block.seq;
            self.blocks[idx] = block;
            if seq_changed {
                self.blocks
                    .sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.block_id.cmp(&b.block_id)));
            }
            if let Some(rp) = self.return_point.as_mut()
                && rp.anchor.block_id == block_id
                && let Some(updated) = self.blocks.iter().find(|b| b.block_id == block_id)
            {
                rp.run_id = updated.run_id.clone();
                rp.seq = updated.seq;
            }
            if self.anchor.as_ref().is_some_and(|a| a.block_id == block_id) {
                self.clamp_anchor(notices);
            }
            if self.search.as_ref().is_some_and(|s| s.block_id == block_id)
                && let Some(updated_body) = self
                    .blocks
                    .iter()
                    .find(|b| b.block_id == block_id)
                    .map(|b| b.body.clone())
                && let Some(search) = self.search.as_mut()
            {
                let prev_offset = search.current_match().map(|m| m.byte_offset);
                search.matches = find_plain_text_matches(&updated_body, &search.query);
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
            return;
        }
        let pos = self.blocks.partition_point(|b| {
            (b.seq, b.block_id.as_str()) < (block.seq, block.block_id.as_str())
        });
        self.blocks.insert(pos, block);
    }

    fn mark_unrecoverable(&mut self, block_id: &str, notices: &mut Vec<Notice>) {
        let Some(idx) = self.blocks.iter().position(|b| b.block_id == block_id) else {
            return;
        };
        let lost = self.blocks.remove(idx);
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

    /// Single invariant gate for clamping `self.anchor.grapheme_offset` to the block's last grapheme.
    fn clamp_anchor(&mut self, notices: &mut Vec<Notice>) {
        let Some(anchor) = self.anchor.as_ref() else {
            return;
        };
        let Some(body) = self
            .blocks
            .iter()
            .find(|b| b.block_id == anchor.block_id)
            .map(|b| b.body.as_str())
        else {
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
        let same_run: Vec<&Block> = self
            .blocks
            .iter()
            .filter(|b| b.run_id == lost_run_id)
            .collect();
        let lost_key = (lost_seq, lost_block_id);
        let chosen = same_run
            .iter()
            .copied()
            .filter(|b| (b.seq, b.block_id.as_str()) < lost_key)
            .max_by_key(|b| (b.seq, b.block_id.as_str()))
            .or_else(|| {
                same_run
                    .iter()
                    .copied()
                    .filter(|b| (b.seq, b.block_id.as_str()) > lost_key)
                    .min_by_key(|b| (b.seq, b.block_id.as_str()))
            })
            .map(|b| b.block_id.clone());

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

/// Literal UTF-8 search (no regex) over plain text, preserving overlapping matches in strictly
/// increasing `byte_offset` order and snapping each match's `grapheme_offset` to the cluster start.
pub fn find_plain_text_matches(body: &str, query: &str) -> Vec<SearchMatch> {
    if query.is_empty() || body.len() < query.len() {
        return Vec::new();
    }
    let grapheme_starts: Vec<usize> = body.grapheme_indices(true).map(|(i, _)| i).collect();
    let mut matches = Vec::new();
    let mut pos = 0;
    while pos + query.len() <= body.len() {
        let Some(rel) = body[pos..].find(query) else {
            break;
        };
        let byte_offset = pos + rel;
        let grapheme_offset = match grapheme_starts.binary_search(&byte_offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        matches.push(SearchMatch {
            byte_offset,
            byte_len: query.len(),
            grapheme_offset,
        });
        let Some(ch) = body[byte_offset..].chars().next() else {
            break;
        };
        pos = byte_offset + ch.len_utf8();
    }
    matches
}

#[cfg(test)]
mod tests;

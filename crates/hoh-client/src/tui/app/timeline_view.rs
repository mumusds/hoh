//! Timeline selection and presentation on the shared App body layout (REQ-013).
use super::*;
use crate::block_action::{BlockAction, BlockBody, BlockDescriptor, BlockKind, BlockState};
use crate::timeline::detail::{self, DetailQuery, DetailSources, Facts};
use crate::timeline::{TimelineFold, TimelineQuery, TimelineRange};
use hoh_core::kinds::Layer as Level;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

/// What the next frame with body room does with the list window and the anchor (DC-T08ANC-2 D1). Events only
/// set it; [`App::reconcile_timeline`] acts on it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Intent {
    /// The tail, the newest block selected. Only with an AUTO selection.
    #[default]
    Follow,
    /// The anchor's marker row is inside the window.
    Pin,
    /// A page placed the window; the anchor is re-derived from it, then pinned. `derived`: a page read already put
    /// the anchor into its fold (D3); otherwise a page key moved the window and only its frame can.
    Paged { derived: bool },
}

#[derive(Debug, Default)]
pub(super) struct State {
    query: TimelineQuery,
    /// Only a successful answer replaces the visible filter and page. Asked for until the host answers it.
    requested_range: Option<TimelineRange>,
    /// Why the host refused the last range: until the next step in the view.
    range_error: Option<String>,
    fold: TimelineFold,
    blocks: RefCell<BlockState>,
    pending: bool,
    reading: Option<TimelineQuery>,
    choose: bool,
    intent: Cell<Intent>,
    /// The list window a selection or a detail started from: rows above the tail, and the document length they were
    /// counted on. `None`: `body_scroll` places the list, as paging and the follow view set it.
    window: Option<(usize, usize)>,
    /// Rows the frame moved a page down to show the oldest block, and the list size those rows belong to
    /// (DC-T08ANC-2 D7). A selection or a return to following the tail clears the difference.
    page_above: Cell<Option<(usize, blocks::Room)>>,
    /// S3BF1-Q2 (a): the anchor is the user's (Up/Down/Home/End, a click, a page's re-selection, a detail read).
    /// A load's is AUTO (`false`), and the next reload follows the tail.
    user_selection: Cell<bool>,
    error: Option<String>,
    iterations: Vec<String>,
    attempts: Vec<String>,
    stale: bool,
    replaying: bool,
    replay_watermark: Option<i64>,
    /// Committed issue/decision/candidate.frozen events from the S4 reader: detail sources, never list rows.
    facts: Facts,
    continuation: Option<(String, String, detail::Frontier)>,
    /// Only the open Run's detail sources from the latest worker read.
    sources: std::collections::BTreeMap<String, DetailSources>,
    detail_pending: Option<DetailQuery>,
    detail_reading: Option<DetailQuery>,
    detail_error: Option<String>,
    #[cfg(debug_assertions)]
    reads_settled: u64,
    /// Test builds: how often the Timeline's frames did each [`FrameStep`] (ADR-041 decision 13, T08ANC-R-301).
    #[cfg(test)]
    frame_steps: Cell<[usize; 3]>,
}

/// What one draw of the Timeline does, each exactly once and in this order (DC-T08ANC-2 D2a).
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(super) enum FrameStep {
    /// Row heights, block starts and the owner index for the frame's size.
    Measure,
    Reconcile,
    /// The rows of the window and their hit table.
    LayOut,
}

/// Why the history search row does nothing here (T06S5-R-102).
pub(super) const NO_HISTORY_SEARCH: &str = "Timeline 只读：历史搜索不可用，Esc 返回工作区后使用";

/// Layers that may sit above the Timeline's Body: each takes its own text or none, never the editor's.
pub(super) fn over_timeline(layer: Layer) -> bool {
    matches!(
        layer,
        Layer::Body
            | Layer::Palette
            | Layer::Detach
            | Layer::Status
            | Layer::Baseline
            | Layer::Drawer
            | Layer::ListSearch
            | Layer::TimelineRange
            | Layer::Keybindings
            | Layer::Settings
            | Layer::Diagnosis
            | Layer::RunPicker
    )
}

impl App {
    pub(super) fn enter_timeline(&mut self) {
        // Choosing the Timeline again keeps its Body the base below the overlays (DC-T06S5-RO I3).
        let again = self.timeline_active() && self.stack.contains(&Layer::Body);
        self.view = View::Timeline;
        self.split = false;
        self.pop_layer(Layer::Team);
        self.pop_layer(Layer::Focus);
        self.pop_layer(Layer::Question);
        if !again {
            self.push_layer(Layer::Body);
            self.timeline.range_error = None;
        }
        if self.timeline.query.run_id.is_none() {
            self.timeline.query.run_id = self.run.as_ref().map(|run| run.run_id.clone());
        }
        self.timeline.pending = true;
    }

    pub(super) fn bind_timeline(&mut self, run_id: &str, again: bool) {
        let ranged = self.timeline.query.range != TimelineRange::default()
            || self.timeline.requested_range.is_some();
        if !again {
            self.close_range();
            self.timeline.requested_range = None;
            self.timeline.range_error = None;
            self.timeline.query.range = TimelineRange::default();
        }
        if self.timeline_active() || (!again && ranged) {
            self.timeline_attach(run_id);
        }
    }

    pub(super) fn timeline_attach(&mut self, run_id: &str) {
        // Another Run is a new view, so the former one's detail closes here; no read closes one (DC-T08ANC-2 D5).
        if self.timeline.query.run_id.as_deref() != Some(run_id) {
            self.close_detail();
        }
        self.timeline.query.seek = None;
        self.timeline.query.run_id = Some(run_id.to_owned());
        self.timeline.query.iteration_id = None;
        self.timeline.query.attempt_id = None;
        self.timeline.iterations.clear();
        self.timeline.attempts.clear();
        self.timeline.choose = true;
        self.timeline.pending = true;
    }

    pub fn timeline_active(&self) -> bool {
        self.view == View::Timeline
    }

    /// Matches the list and detail work queued or in flight at this draw.
    /// Discovery can finish one read and queue the next without becoming idle.
    #[cfg(debug_assertions)]
    pub(crate) fn timeline_load_debug(&self) -> (bool, u64) {
        let state = &self.timeline;
        let pending = state.pending
            || state.reading.is_some()
            || state.detail_pending.is_some()
            || state.detail_reading.is_some()
            || state.replaying;
        (pending, state.reads_settled)
    }

    /// Test builds: the Timeline's block selection, expansion and detail state (M4-T07 S3c).
    #[cfg(test)]
    pub(super) fn timeline_block_state(&self) -> Blocks<'_> {
        Blocks(self.timeline.blocks.borrow())
    }

    /// Test builds: the list keeps the user's selection in its window, not the tail.
    #[cfg(test)]
    pub(super) fn timeline_pins_window(&self) -> bool {
        self.timeline.intent.get() == Intent::Pin && !self.timeline_detail_open()
    }

    #[cfg(test)]
    pub(super) fn note_frame_step(&self, step: FrameStep) {
        let mut steps = self.timeline.frame_steps.get();
        steps[step as usize] += 1;
        self.timeline.frame_steps.set(steps);
    }

    fn timeline_detail_open(&self) -> bool {
        self.timeline.blocks.borrow().fullscreen_block().is_some()
    }

    /// The selected Timeline block, when the list has one.
    fn timeline_anchor(&self) -> Option<String> {
        let blocks = self.timeline.blocks.borrow();
        blocks.anchor().map(|anchor| anchor.block_id.clone())
    }

    /// Whether the loaded page holds block `id`.
    fn timeline_holds(&self, id: &str) -> bool {
        self.timeline
            .fold
            .blocks()
            .any(|block| block.block_id == id)
    }

    /// Router gate (DC-T06S5-RO I1, I3), at the input entry: while the Timeline is the view its Body owns every input
    /// no Timeline overlay above it takes. An empty stack or a layer of the editor on top (one a stack-clearing or an
    /// asynchronous path left there) gets the Body put back on top, so the input reaches the Timeline, never the
    /// editor.
    pub(super) fn seat_timeline_body(&mut self) {
        if self.timeline_active() && !self.stack.last().copied().is_some_and(over_timeline) {
            self.push_layer(Layer::Body);
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn timeline_owners(&self) -> [usize; 7] {
        let t = &self.timeline;
        [
            t.facts.count(),
            t.sources.len(),
            t.iterations.len(),
            t.attempts.len(),
            t.fold.len(),
            t.sources.values().map(|s| s.evidence.len()).sum(),
            t.sources.values().map(|s| s.issues.len()).sum(),
        ]
    }
    pub(super) fn timeline_descriptors(&self) -> usize {
        self.timeline.blocks.borrow().descriptors().len()
    }

    pub fn timeline_changed(&mut self) {
        if self.timeline_active() && self.timeline.query.seek.is_none() {
            self.timeline.pending = true;
        }
    }

    pub fn timeline_disconnected(&mut self) {
        self.timeline.stale = true;
        self.timeline.replaying = true;
        self.timeline.replay_watermark = None;
        self.timeline.pending = true;
    }

    pub fn timeline_caught_up(&mut self, upto: i64) {
        self.timeline.replaying = false;
        self.timeline.replay_watermark = Some(upto);
        self.timeline_changed();
    }

    /// Keep a committed event the reader delivered when it is a detail source.
    pub fn timeline_fact(&mut self, event: &serde_json::Value) {
        self.timeline.facts.record(event);
    }

    /// Open the anchored block's detail on T05's Fullscreen layer; its sources are read on
    /// the worker. The Timeline query is untouched. Reading it makes the anchor the user's (DC-T08ANC-2 D5).
    fn open_detail(&mut self) {
        // An empty page still holds the previous block id. Enter must not open a detail
        // for a block the list does not have (T08ANC-R-105, T06S5-R-004).
        if self
            .timeline_anchor()
            .is_some_and(|id| !self.timeline_holds(&id))
        {
            return;
        }
        let window = self.drawn_window();
        let blocks = self.timeline.blocks.get_mut();
        blocks.apply(BlockAction::Fullscreen);
        let Some(id) = blocks.fullscreen_block().map(str::to_owned) else {
            return;
        };
        self.timeline.window = Some(window);
        self.timeline.user_selection.set(true);
        self.timeline.intent.set(Intent::Pin);
        self.timeline.detail_error = None;
        self.timeline.sources.clear();
        self.timeline.continuation = None;
        if let Some(run_id) = self
            .timeline
            .fold
            .blocks()
            .find(|block| block.block_id == id)
            .and_then(|block| block.run_id.clone())
        {
            self.timeline.detail_pending = Some(DetailQuery { run_id });
        }
    }

    /// A click on the list row of block `id` (M4-T07 S3c, lead ruling Q2 = b): the Select Up/Down make; a double
    /// click then opens that block's detail as Enter does (one read-only GET on the worker; no Request, no layer
    /// opened or closed). Inside a detail, or for a block the list no longer has, nothing happens.
    pub(super) fn timeline_click(&mut self, id: &str, double: bool) {
        if self.timeline_detail_open() || !self.timeline_holds(id) {
            return;
        }
        self.select_by_user(id.to_owned());
        if double {
            self.open_detail();
        }
    }

    /// Up/Down/Home/End and a click: the user's selection, pinned into the window the last frame showed.
    fn select_by_user(&mut self, id: String) {
        self.timeline.window = Some(self.drawn_window());
        self.timeline
            .blocks
            .get_mut()
            .apply(BlockAction::Select(id));
        self.timeline.user_selection.set(true);
        self.timeline.intent.set(Intent::Pin);
        self.timeline.page_above.set(None);
    }

    /// S3BF1-Q2 (b) and (d): the newest block, AUTO, and the tail.
    fn follow_newest(&mut self) {
        if let Some(newest) = self.timeline.fold.blocks().last() {
            self.timeline
                .blocks
                .get_mut()
                .apply(BlockAction::Select(newest.block_id.clone()));
        }
        self.timeline.user_selection.set(false);
        self.timeline.intent.set(Intent::Follow);
        self.place_list(0);
    }

    /// The list window ends `from_end` rows above the tail (clamped to the document's top).
    pub(super) fn place_list(&mut self, from_end: usize) {
        self.timeline.window = None;
        self.timeline.page_above.set(None);
        if !self.timeline_active() {
            // The scroll is the Workspace's while its page is on the screen (T04PRE-R-102).
            self.timeline.window = Some((from_end, 0));
            return;
        }
        // The transcript's pane shares this place.
        if self.body_scroll != from_end {
            self.end_opening();
        }
        self.go_to_end();
        self.body_scroll = from_end;
    }

    /// The offset and document length `pane_lines` lays the Timeline out with: the list's window, or the detail's
    /// own scroll.
    pub(super) fn timeline_window(&self) -> (usize, usize) {
        let own = (self.body_scroll, self.scroll_doc);
        if self.timeline_detail_open() {
            return own;
        }
        self.timeline.window.unwrap_or(own)
    }

    /// The list window the last frame showed, where the next event starts: the reconcile step may have moved it.
    /// A page no frame has shown yet is the stored window; a frame without block rows (no body room, or a detail)
    /// showed no list.
    fn drawn_window(&self) -> (usize, usize) {
        let frame = self.frame_body.borrow();
        match self.timeline.intent.get() {
            Intent::Follow => (0, 0),
            Intent::Pin if !frame.hits.is_empty() => (frame.reveal.from_end, frame.doc_len),
            Intent::Pin | Intent::Paged { .. } => self.timeline_window(),
        }
    }

    /// Where paging stands in the list (DC-T08ANC-2 D7): the window a page key asked for, which the frame may have
    /// drawn lower to show the anchor. Check the size here so a temporary resize and return without a
    /// page key preserves the difference. At another size PageUp and its top test use the drawn window.
    fn page_position(&self) -> (usize, usize) {
        let (from_end, doc) = self.drawn_window();
        let frame = self.frame_body.borrow();
        let size = blocks::Room {
            width: usize::from(frame.main.width),
            rows: frame.reveal.room,
        };
        let above = match self.timeline.page_above.get() {
            Some((rows, room)) if room == size => rows,
            _ => 0,
        };
        (from_end.saturating_add(above), doc)
    }

    /// The one step that agrees the list window with the anchor (DC-T08ANC-2 D2, D2a): `layout_body` runs it once for
    /// every frame, on that frame's own measure (`reveal`: where each block sits in the `doc_len` rows and the window
    /// asked for) and before any row is laid out. It returns how many rows above the tail the window ends, and the
    /// window's row that carries `>` when no block starts in it (D4). Nothing else moves the window to the anchor or
    /// derives the anchor from the window. A frame that shows a detail decides nothing; one without body room never
    /// gets here.
    pub(super) fn reconcile_timeline(
        &self,
        reveal: &Reveal,
        doc_len: usize,
        blocks: &mut [BodyBlock],
    ) -> (usize, Option<usize>) {
        #[cfg(test)]
        self.note_frame_step(FrameStep::Reconcile);
        let state = &self.timeline;
        let asked = reveal.from_end;
        let Some(oldest) = state.fold.blocks().next() else {
            return (asked, None);
        };
        if self.timeline_detail_open() {
            return (asked, None);
        }
        let mut anchor = self.timeline_anchor();
        let mut from_end = asked;
        let intent = state.intent.get();
        if intent == Intent::Follow {
            from_end = 0;
        } else {
            let paged = matches!(intent, Intent::Paged { .. });
            let found = reveal
                .marker(doc_len, asked, anchor.as_deref())
                .map(|(id, ..)| id.to_owned());
            if found != anchor {
                // S3BF1-Q2 (e): a page whose window left the anchor takes the newest block that starts in it, or the
                // one the whole window lies in; a page above every block takes the nearest one, the oldest.
                let shown = paged && found.is_some();
                if paged {
                    let id = found.unwrap_or_else(|| oldest.block_id.clone());
                    anchor = Some(id.clone());
                    state.blocks.borrow_mut().apply(BlockAction::Select(id));
                    state.user_selection.set(true);
                    self.name_anchor(blocks);
                }
                // Otherwise the window moves: the block's last row goes on its last line, or, for a block taller than
                // the window, its first row on the first; near the document's top it stops there.
                if !shown
                    && let Some((first, last)) =
                        anchor.as_deref().and_then(|id| reveal.owners.bounds(id))
                {
                    from_end = doc_len
                        .saturating_sub((last + 1).min(first + reveal.room))
                        .min(doc_len.saturating_sub(reveal.room));
                }
            }
            if paged && let Some((_, width, _)) = self.pane.get() {
                // pane_lines has set this frame's width. Only the measured room excludes pinned rows.
                let size = blocks::Room {
                    width,
                    rows: reveal.room,
                };
                let above = asked.saturating_sub(from_end);
                state.page_above.set((above > 0).then_some((above, size)));
            }
            state.intent.set(Intent::Pin);
        }
        // D4: no block starts in a window inside one block, so that window's first block row carries its marker.
        let inside = match reveal.marker(doc_len, from_end, anchor.as_deref()) {
            Some((id, at, false)) if Some(id) == anchor.as_deref() => Some(at),
            _ => None,
        };
        (from_end, inside)
    }

    /// Name the block the reconcile step just selected in the rows measured before it: the anchor line and the `>` of
    /// the list. Neither changes how many rows it takes, so the frame's measure stays.
    fn name_anchor(&self, blocks: &mut [BodyBlock]) {
        let selection = self.timeline.blocks.borrow();
        let Some(anchor) = selection.anchor() else {
            return;
        };
        let held = self
            .timeline
            .fold
            .blocks()
            .any(|block| block.block_id == anchor.block_id);
        if held
            && let Some(line @ BodyBlock::Prefix(_)) =
                blocks.get_mut(anchor_row(self.timeline.query.level))
        {
            *line = anchor_line(anchor);
        }
        for block in blocks {
            if let BodyBlock::Descriptor { id, marked, .. } = block {
                *marked = id.as_deref() == Some(anchor.block_id.as_str());
            }
        }
    }

    /// D4: the marker on a row that starts no block, in the row's gutter (DC-PK5A-ROWS W3). The ellipsis says the row
    /// continues the marked block (PK5A-R-100). What follows the marker is cut to the list's width, the marker never
    /// (PK5A-R-201).
    pub(super) fn mark_inside(&self, laid: &mut Laid, at: usize, width: usize) {
        if let Some(line) = laid.lines.get_mut(at) {
            let icons = self.look.icons;
            let text = line.to_string();
            let row = format!(" {} {}", Icon::Ellipsis.glyph(icons), text.trim_start());
            *line = Line::from(format!(
                ">{}",
                cut(&row, width.saturating_sub(text_width(">")), icons)
            ));
        }
    }

    /// Leave the detail through T05's Return: the saved `(block_id, grapheme_offset)` comes back, pinned. When its
    /// block left the fold meanwhile, the newest is followed (S3BF1-Q2 (d)).
    fn close_detail(&mut self) {
        if !self.timeline_detail_open() {
            return;
        }
        self.timeline.blocks.get_mut().apply(BlockAction::Return);
        self.timeline.continuation = None;
        self.timeline.sources.clear();
        if !self
            .timeline_anchor()
            .is_some_and(|id| self.timeline_holds(&id))
        {
            self.follow_newest();
        }
    }

    pub fn take_pending_timeline_detail(&mut self) -> Option<DetailQuery> {
        if !self.timeline_active() || self.timeline.detail_reading.is_some() {
            return None;
        }
        let query = self.timeline.detail_pending.take()?;
        self.timeline.detail_reading = Some(query.clone());
        Some(query)
    }

    pub fn apply_timeline_detail(
        &mut self,
        query: &DetailQuery,
        result: Result<DetailSources, String>,
    ) {
        if self.timeline.detail_reading.as_ref() != Some(query) {
            return;
        }
        self.timeline.detail_reading = None;
        #[cfg(debug_assertions)]
        {
            self.timeline.reads_settled += 1;
        }
        if self
            .detail_identity()
            .is_none_or(|(_, id)| id != query.run_id)
        {
            return;
        }
        match result {
            Ok(sources) => {
                self.timeline.detail_error = None;
                self.timeline.sources.clear();
                self.timeline.sources.insert(query.run_id.clone(), sources);
            }
            Err(error) => self.timeline.detail_error = Some(error),
        }
    }

    fn detail_identity(&self) -> Option<(&str, &str)> {
        let blocks = self.timeline.blocks.borrow();
        let id = blocks.fullscreen_block()?;
        let b = self.timeline.fold.blocks().find(|b| b.block_id == id)?;
        Some((&b.block_id, b.run_id.as_deref()?))
    }

    pub(in crate::tui) fn detail_next(&mut self) -> Option<(String, String, detail::Frontier)> {
        self.timeline.continuation.take()
    }

    pub(in crate::tui) fn detail_arrived(
        &mut self,
        id: &str,
        run: &str,
        edge: &detail::Frontier,
        result: Result<DetailSources, String>,
    ) {
        if self.detail_identity() != Some((id, run)) {
            return;
        }
        let Some(old) = self
            .timeline
            .sources
            .get_mut(run)
            .filter(|s| &s.frontier == edge)
        else {
            return;
        };
        match result {
            Ok(mut source) => {
                source.run = std::mem::take(&mut old.run);
                *old = source;
                self.timeline.detail_error = None;
            }
            Err(e) => self.timeline.detail_error = Some(e),
        }
    }

    fn scroll_timeline(&mut self, older: bool) {
        // PageUp starts from the logical position (D7). PageDown starts from the window on screen: from a position
        // above every block it would show the oldest one again, a key without an effect. Detail paging keeps the
        // stored offset and leaves the list's selection alone.
        let list = !self.timeline_detail_open();
        let before = (self.body_scroll, self.scroll_doc);
        if list {
            (self.body_scroll, self.scroll_doc) = if older {
                self.page_position()
            } else {
                self.drawn_window()
            };
            self.timeline.window = None;
            self.timeline.page_above.set(None);
        }
        let (room, max) = {
            let frame = self.frame_body.borrow();
            (frame.reveal.room, frame.scroll_max)
        };
        let at_edge = if older {
            self.body_scroll >= max
        } else {
            self.body_scroll.min(max) == 0
        };
        // A frame without body room has no page to move the list by.
        if !list || room > 0 {
            self.page_step(older, max);
        }
        // The whole step moved the place that the panes share, or it did not (T07S5B-R-581). The end is one place.
        let after = (self.body_scroll, self.scroll_doc);
        if before != after && (before.0, after.0) != (0, 0) {
            self.end_opening();
        }
        if list && room > 0 {
            self.timeline.intent.set(Intent::Paged { derived: false });
        }
        if !at_edge {
            return;
        }
        if let Some((id, run)) = self.detail_identity() {
            if older
                && let Some(source) = self.timeline.sources.get(run).filter(|s| s.frontier.more())
            {
                self.timeline.continuation =
                    Some((id.to_owned(), run.to_owned(), source.frontier.clone()));
            } else if !older {
                self.timeline.detail_pending = Some(DetailQuery {
                    run_id: run.to_owned(),
                });
            }
        } else if let Some(seek) = self.timeline.fold.seek(older) {
            self.timeline.query.seek = Some(seek);
            self.timeline.pending = true;
        }
    }

    pub(super) fn request_range(&mut self, range: TimelineRange) {
        self.timeline.requested_range = Some(range);
        self.timeline.range_error = None;
        self.timeline.pending = true;
    }

    fn next_timeline_query(&self) -> TimelineQuery {
        let mut query = self.timeline.query.clone();
        if let Some(range) = self.timeline.requested_range {
            query.range = range;
            query.seek = None;
        }
        query
    }

    pub fn take_pending_timeline_read(&mut self) -> Option<TimelineQuery> {
        if !self.timeline_active()
            || self.timeline.replaying
            || !self.timeline.pending
            || self.timeline.reading.is_some()
        {
            return None;
        }
        self.timeline.pending = false;
        if self.timeline.choose {
            self.timeline.query.seek = None;
        }
        let query = self.next_timeline_query();
        self.timeline.reading = Some(query.clone());
        Some(query)
    }

    pub fn apply_timeline_read(
        &mut self,
        query: &TimelineQuery,
        result: Result<TimelineFold, String>,
    ) {
        if self.timeline.reading.as_ref() != Some(query) {
            return;
        }
        self.timeline.reading = None;
        #[cfg(debug_assertions)]
        {
            self.timeline.reads_settled += 1;
        }
        if &self.next_timeline_query() != query {
            self.timeline.pending = true;
            return;
        }
        // A lost connection, a busy host or one with another token refused nothing: the next read asks for the range again.
        let refused = |error: &String| error.starts_with("HTTP 400 ");
        let answered = result.as_ref().err().is_none_or(refused);
        let range_change = answered && self.timeline.requested_range.take().is_some();
        let fold = match result {
            Ok(fold) => fold,
            Err(error) if range_change => {
                self.timeline.range_error = Some(super::super::fold::visible(&error));
                // What went along with the range is still to be read: a level chosen meanwhile, a refresh.
                self.timeline.pending = true;
                return;
            }
            Err(error) => {
                self.timeline.error = Some(error);
                return;
            }
        };
        self.timeline.error = None;
        if range_change {
            self.timeline.query = query.clone();
            self.timeline.choose = true;
        }
        // An unselected level first discovers its actual committed identities. Subsequent
        // refreshes keep the user's exact filter, even when it becomes an empty set.
        match query.level {
            Level::Iteration if query.iteration_id.is_none() => {
                self.timeline.iterations =
                    unique(fold.blocks().filter_map(|b| b.iteration_id.clone()));
                if let Some(first) = self.timeline.iterations.first() {
                    self.timeline.query.iteration_id = Some(first.clone());
                    self.timeline.pending = true;
                    return;
                }
            }
            Level::Agent if query.attempt_id.is_none() => {
                self.timeline.attempts = unique(fold.blocks().filter_map(|b| b.attempt_id.clone()));
                if let Some(first) = self.timeline.attempts.first() {
                    self.timeline.query.attempt_id = Some(first.clone());
                    self.timeline.pending = true;
                    return;
                }
            }
            _ => {}
        }
        // A replaced page cannot accumulate hidden BlockState bodies. Preserve
        // the selected identity and offset even across a level/filter change: its room is what is there once it is in.
        let blocks = self.timeline.blocks.get_mut();
        let kept = blocks.anchor().map(|a| &a.block_id);
        let mut there: BTreeSet<_> = fold.blocks().map(|b| &b.block_id).collect();
        there.extend(kept.filter(|id| blocks.descriptor(id).is_some()));
        let more = there.len().saturating_sub(blocks.descriptors().len());
        self.reserve_descriptors(more);
        let blocks = self.timeline.blocks.get_mut();
        let obsolete = blocks
            .descriptors()
            .iter()
            .filter(|d| blocks.anchor().is_none_or(|a| a.block_id != d.block_id))
            .filter(|d| !fold.blocks().any(|b| b.block_id == d.block_id))
            .map(|d| d.block_id.clone())
            .collect::<Vec<_>>();
        for id in obsolete {
            blocks.apply(BlockAction::EvictDescriptor(id));
        }
        for block in fold.blocks() {
            blocks.apply(BlockAction::UpsertBlock {
                descriptor: BlockDescriptor {
                    block_id: block.block_id.clone(),
                    seq: block.seq as u64,
                    run_id: block.run_id.clone(),
                    kind: BlockKind::Message,
                },
                body: BlockBody::Loaded(block.summary.clone()),
            });
        }
        self.page_heights.get_mut().reset();
        self.timeline.fold = fold;
        let choose = std::mem::take(&mut self.timeline.choose);
        self.anchor_in_new_fold(query.seek.as_ref().map(|edge| edge.older), choose);
        // A historical watermark is complete at H, even after replay
        // caught up to a later committed event on the live stream.
        let behind = query.range.watermark.is_none()
            && self
                .timeline
                .replay_watermark
                .is_some_and(|upto| self.timeline.fold.watermark() < upto);
        if behind && query.seek.is_none() {
            self.timeline.pending = true;
        }
        self.timeline.stale = self.timeline.stale && (self.timeline.replaying || behind);
    }

    /// The anchor is a block of the fold a read just put in place, before any frame (DC-T08ANC-2 D3); the next frame
    /// settles the window. `page`: the read was a page seek, toward older rows when `true`. `choose`: a filter, level
    /// or Run change, a new view that follows whatever the former selection was (S3BF1-Q2's clarification).
    fn anchor_in_new_fold(&mut self, page: Option<bool>, choose: bool) {
        // A detail is being read: only Esc gives up its block, its return point and the rows on screen (D5).
        if self.timeline_detail_open() {
            return;
        }
        // S3BF1-Q2 (c): the user's block, still loaded, stays. So does the window of a page key whose frame a reload
        // came before: that frame derives the anchor.
        let undrawn =
            page.is_none() && self.timeline.intent.get() == Intent::Paged { derived: false };
        let kept = !choose
            && (undrawn || self.timeline.user_selection.get())
            && self
                .timeline_anchor()
                .is_some_and(|id| self.timeline_holds(&id));
        if kept {
            if !undrawn {
                self.timeline.intent.set(Intent::Pin);
            }
            return;
        }
        let Some(older) = page else {
            self.follow_newest();
            return;
        };
        // The block nearest the boundary the page crossed, and the window's end there.
        let nearest = {
            let mut blocks = self.timeline.fold.blocks();
            let block = if older { blocks.last() } else { blocks.next() };
            block.map(|block| block.block_id.clone())
        };
        if let Some(id) = nearest {
            let blocks = self.timeline.blocks.get_mut();
            blocks.apply(BlockAction::Select(id));
        }
        self.timeline.user_selection.set(true);
        self.timeline.intent.set(Intent::Paged { derived: true });
        self.place_list(if older { 0 } else { usize::MAX });
    }

    pub(super) fn timeline_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl {
            if key.code == KeyCode::Char('c') {
                self.ctrl_c();
            }
            return;
        }
        if self.timeline_detail_open() {
            match key.code {
                KeyCode::Esc => self.close_detail(),
                KeyCode::PageUp => self.scroll_timeline(true),
                KeyCode::PageDown => self.scroll_timeline(false),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Enter => self.open_detail(),
            KeyCode::Char('R') => {
                self.timeline.query.seek = None;
                self.timeline.pending = true;
                self.timeline.range_error = None;
            }
            KeyCode::Char('g') => self.open_range(self.timeline.query.range),
            KeyCode::Char('G') => self.request_range(TimelineRange::default()),
            KeyCode::Char('p') => self.timeline_level(Level::Project),
            KeyCode::Char('i') => self.timeline_level(Level::Iteration),
            KeyCode::Char('a') => self.timeline_level(Level::Agent),
            KeyCode::Char('r') => {
                let runs: Vec<String> = self.runs.iter().map(|run| run.run_id.clone()).collect();
                self.timeline.query.run_id =
                    next(&runs, self.timeline.query.run_id.as_deref(), true);
                self.timeline.query.iteration_id = None;
                self.timeline.query.attempt_id = None;
                self.timeline.iterations.clear();
                self.timeline.attempts.clear();
                self.timeline.choose = true;
                self.timeline.pending = true;
                self.timeline.range_error = None;
            }
            KeyCode::Char('[' | ']') => {
                let forward = key.code == KeyCode::Char(']');
                match self.timeline.query.level {
                    Level::Iteration => {
                        self.timeline.query.iteration_id = next(
                            &self.timeline.iterations,
                            self.timeline.query.iteration_id.as_deref(),
                            forward,
                        )
                    }
                    Level::Agent => {
                        self.timeline.query.attempt_id = next(
                            &self.timeline.attempts,
                            self.timeline.query.attempt_id.as_deref(),
                            forward,
                        )
                    }
                    Level::Project => {}
                }
                self.timeline.choose = true;
                self.timeline.pending = true;
                self.timeline.range_error = None;
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                let ids: Vec<String> = self
                    .timeline
                    .fold
                    .blocks()
                    .map(|b| b.block_id.clone())
                    .collect();
                let anchor = self.timeline_anchor();
                let selected = match key.code {
                    KeyCode::Home => ids.first().cloned(),
                    KeyCode::End => ids.last().cloned(),
                    _ => next(&ids, anchor.as_deref(), key.code == KeyCode::Down),
                };
                if let Some(id) = selected {
                    self.select_by_user(id);
                }
            }
            KeyCode::Char('h' | 'l') => {
                self.timeline
                    .blocks
                    .get_mut()
                    .apply(BlockAction::ScrollGraphemes(
                        if key.code == KeyCode::Char('l') {
                            1
                        } else {
                            -1
                        },
                    ));
            }
            KeyCode::PageUp => self.scroll_timeline(true),
            KeyCode::PageDown => self.scroll_timeline(false),
            KeyCode::Esc => self.apply_action(Action::Workspace),
            _ => {}
        }
    }

    pub(super) fn timeline_level(&mut self, level: Level) {
        if self.timeline.query.level == level {
            return;
        }
        self.timeline.query.level = level;
        self.timeline.choose = true;
        self.timeline.pending = true;
        self.timeline.error = None;
        self.timeline.range_error = None;
        self.return_to_end();
    }

    pub(super) fn timeline_row(&self, seq: i64) -> Option<&hoh_core::persistence::BlockDescriptor> {
        self.timeline.fold.get(seq)
    }

    /// The range stays above the scrolling document, including on a
    /// window long enough to push the ordinary Timeline title out of view.
    pub(super) fn range_heading(
        &self,
        width: usize,
        blocks: &mut Vec<BodyBlock>,
    ) -> Option<String> {
        let state = &self.timeline;
        let r = state.query.range;
        if r == TimelineRange::default() {
            if let Some(reason) = &state.range_error {
                blocks.push(BodyBlock::Pinned(reason.clone()));
            }
            return None;
        }
        let [a, b, h] = [r.after_seq, r.before_seq, r.watermark]
            .map(|n| n.map_or_else(|| "-".into(), |v| v.to_string()));
        let mut line = format!("范围 >{a} <{b} H={h}  G 清除");
        if text_width(&line) > width {
            line = format!("G清除 >{a} <{b} H{h}");
        }
        if let Some(error) = state.range_error.as_deref() {
            // Keep the host's full reason. Put longer refusals in the
            // wrapping notice area instead of clipping either endpoint.
            let reason = error
                .strip_prefix("HTTP 400 QUERY_INVALID: ")
                .unwrap_or(error);
            if text_width(&line) + 2 + text_width(reason) <= width {
                line.push_str("  ");
                line.push_str(reason);
            } else {
                blocks.push(BodyBlock::Pinned(error.to_owned()));
            }
        }
        Some(line)
    }

    pub(super) fn timeline_blocks(&self) -> Vec<BodyBlock> {
        let state = &self.timeline;
        let selection = state.blocks.borrow();
        let level = match state.query.level {
            Level::Project => "Project",
            Level::Iteration => "Iteration",
            Level::Agent => "Agent",
        };
        // S2: Prefix is a line, and the chrome's dot is the icon set. Auto still draws `·`, which
        // is the character main's Timeline tests pin.
        let dot = self.look.icon(Icon::Dot);
        let detail_of = selection.fullscreen_block();
        let stale = if state.stale {
            format!(" {dot} stale")
        } else {
            String::new()
        };
        let mut blocks = vec![
            BodyBlock::Prefix(Line::from(format!(
                "Timeline {level} {dot} #{}{stale}",
                state.fold.last_applied_seq().unwrap_or(0),
            ))),
            BodyBlock::Prefix(Line::from(if detail_of.is_some() {
                format!("详情 {dot} Esc 返回列表")
            } else {
                format!(
                    "p Project {dot} i Iteration {dot} a Agent {dot} r Run {dot} g 范围 G 清除 {dot} [ ] 选择 {dot} Enter 详情 {dot} h/l 锚点 {dot} R Retry"
                )
            })),
        ];
        if state.query.level != Level::Project {
            blocks.push(BodyBlock::Prefix(Line::from(format!(
                "Run {}",
                state.query.run_id.as_deref().unwrap_or("无")
            ))));
        }
        match state.query.level {
            Level::Iteration => blocks.push(BodyBlock::Prefix(Line::from(format!(
                "Iteration {}",
                state.query.iteration_id.as_deref().unwrap_or("无")
            )))),
            Level::Agent => blocks.push(BodyBlock::Prefix(Line::from(format!(
                "Agent {}",
                state.query.attempt_id.as_deref().unwrap_or("无")
            )))),
            Level::Project => {}
        }
        debug_assert_eq!(blocks.len(), anchor_row(state.query.level));
        if let Some(anchor) = selection.anchor()
            && state
                .fold
                .blocks()
                .any(|block| block.block_id == anchor.block_id)
        {
            blocks.push(anchor_line(anchor));
        }
        if let Some(id) = detail_of {
            self.timeline_detail_blocks(id, &mut blocks);
        } else {
            if let Some(error) = &state.error {
                blocks.push(BodyBlock::Prefix(Line::from(super::super::fold::visible(
                    error,
                ))));
            } else if state.fold.is_empty() {
                blocks.push(BodyBlock::Prefix(Line::from(
                    if state.reading.is_some() || state.pending {
                        "读取中"
                    } else if state.fold.seek(true).is_some() || state.fold.seek(false).is_some() {
                        "本页无匹配 · 尚有未载入的历史"
                    } else if state.query.range != TimelineRange::default() {
                        "范围内无匹配"
                    } else {
                        "无匹配"
                    }
                    .to_owned(),
                )));
            }
            for block in state.fold.blocks() {
                blocks.push(BodyBlock::Descriptor {
                    source: viewport::Descriptor::Timeline(block.seq),
                    marked: selection
                        .anchor()
                        .is_some_and(|a| a.block_id == block.block_id),
                    id: Some(block.block_id.clone()),
                    prefix: false,
                });
            }
        }
        if let Some(hint) = &self.input_hint {
            blocks.push(BodyBlock::Pinned(hint.clone()));
        }
        blocks
    }
}

impl App {
    /// The open detail: each typed ref's source fields, one row each (cut, never wrapped).
    fn timeline_detail_blocks(&self, id: &str, blocks: &mut Vec<BodyBlock>) {
        let state = &self.timeline;
        let visible = super::super::fold::visible;
        let dot = self.look.icon(Icon::Dot);
        let Some(block) = state.fold.blocks().find(|block| block.block_id == id) else {
            blocks.push(BodyBlock::Prefix(Line::from(
                "详情的块不在当前列表中".to_owned(),
            )));
            return;
        };
        blocks.push(BodyBlock::Prefix(Line::from(format!(
            "详情 #{} {} {dot} Esc 返回",
            block.seq,
            visible(&block.kind)
        ))));
        let sources = block.run_id.as_ref().and_then(|run| state.sources.get(run));
        let entries = detail::entries(block, sources, &state.facts);
        if entries.is_empty() {
            blocks.push(BodyBlock::Prefix(Line::from("没有引用".to_owned())));
        }
        for line in detail::lines(&entries) {
            blocks.push(BodyBlock::Prefix(Line::from(visible(&line))));
        }
        let artifacts = block
            .refs
            .iter()
            .filter(|r| r.ref_type == "artifact")
            .count();
        if artifacts > 0 {
            blocks.push(BodyBlock::Prefix(Line::from(format!(
                "artifact 引用 {artifacts} 个"
            ))));
        }
        if let Some(error) = &state.detail_error {
            blocks.push(BodyBlock::Prefix(Line::from(visible(error))));
        }
    }
}

/// The borrowed block state, compared with a kept copy as the state itself is.
#[cfg(test)]
#[derive(Debug)]
pub(super) struct Blocks<'a>(std::cell::Ref<'a, BlockState>);

#[cfg(test)]
impl PartialEq for Blocks<'_> {
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

#[cfg(test)]
impl std::ops::Deref for Blocks<'_> {
    type Target = BlockState;
    fn deref(&self) -> &BlockState {
        &self.0
    }
}

#[cfg(test)]
impl PartialEq<&BlockState> for Blocks<'_> {
    fn eq(&self, other: &&BlockState) -> bool {
        *self.0 == **other
    }
}

/// Where the anchor line sits in the Timeline's rows: under its title, its keys and, below Project, the Run and the
/// Iteration or Agent.
fn anchor_row(level: Level) -> usize {
    if level == Level::Project { 2 } else { 4 }
}

fn anchor_line(anchor: &crate::block_action::Anchor) -> BodyBlock {
    BodyBlock::Prefix(Line::from(format!(
        "锚 {}/{}",
        super::super::fold::visible(&anchor.block_id),
        anchor.grapheme_offset
    )))
}

impl Reveal {
    /// The block that carries `>` in the window that ends `from_end` rows above the tail of a document of `doc_len`
    /// rows, the window's row it is on, and whether that is the block's first row ([`viewport::Owners::marker`]).
    fn marker(
        &self,
        doc_len: usize,
        from_end: usize,
        wanted: Option<&str>,
    ) -> Option<(&str, usize, bool)> {
        let end = doc_len.saturating_sub(from_end);
        let start = end.saturating_sub(self.room);
        let (id, row, first) = self.owners.marker(start..end, wanted)?;
        Some((id, row.saturating_sub(start), first))
    }
}

fn unique(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    values.filter(|value| seen.insert(value.clone())).collect()
}

fn next(values: &[String], current: Option<&str>, forward: bool) -> Option<String> {
    if values.is_empty() {
        return None;
    }
    let at = current.and_then(|value| values.iter().position(|v| v == value));
    let at = match at {
        None => 0,
        Some(at) if forward => (at + 1) % values.len(),
        Some(at) => (at + values.len() - 1) % values.len(),
    };
    values.get(at).cloned()
}

impl App {
    pub(super) fn timeline_fact_count(&self) -> usize {
        self.timeline.facts.count()
    }
}

#[cfg(test)]
pub(super) mod tests {
    pub(in crate::tui::app) mod anchor;
    mod range;
    use super::*;
    use crate::timeline::TimelineFold;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    const EPOCH: u64 = 1_800_000_000;
    const BLOCKS: usize = 40;

    fn press(app: &mut App, code: KeyCode) {
        assert_eq!(app.key(KeyEvent::new(code, KeyModifiers::NONE)), None);
    }

    fn draw(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| app.draw_at(frame, EPOCH))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < width {
                    let symbol = buffer[(x, y)].symbol();
                    row.push_str(symbol);
                    x += crate::tui::tests::observed_span(&buffer[(x, y)]);
                }
                row
            })
            .collect()
    }

    fn event_seq(row: &str) -> Option<u64> {
        let row = row.trim_end();
        let rest = row
            .strip_prefix("> #")
            .or_else(|| row.strip_prefix("  #"))?;
        rest.split_whitespace().next()?.parse().ok()
    }

    fn events(rows: &[String]) -> Vec<u64> {
        rows.iter().filter_map(|row| event_seq(row)).collect()
    }

    fn markers(rows: &[String]) -> Vec<u64> {
        rows.iter()
            .filter_map(|row| {
                let rest = row.trim_end().strip_prefix("> #")?;
                rest.split_whitespace().next()?.parse().ok()
            })
            .collect()
    }

    fn anchor_id(app: &App) -> Option<String> {
        app.timeline_block_state()
            .anchor()
            .map(|anchor| anchor.block_id.clone())
    }

    /// `n` one-row Project blocks, ids `id-1`..`id-n`, seq 1..n.
    fn fold(n: usize) -> TimelineFold {
        let items: Vec<serde_json::Value> = (1..=n)
            .map(|k| {
                serde_json::json!({
                    "block_id": format!("id-{k}"),
                    "seq": k,
                    "kind": "note",
                    "run_id": "R",
                    "iteration_id": null,
                    "role": null,
                    "attempt_id": null,
                    "session_id": null,
                    "spec_id": null,
                    "candidate_id": null,
                    "role_epoch": null,
                    "summary": "word",
                    "refs": []
                })
            })
            .collect();
        let page: hoh_core::persistence::TimelinePage = serde_json::from_value(serde_json::json!({
            "watermark": n,
            "next_cursor": null,
            "items": items
        }))
        .expect("timeline page");
        TimelineFold::from_snapshot(&[page]).expect("fold")
    }

    fn load(n: usize) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
        app.attach("R", "RUNNING");
        app.enter_timeline();
        let query = app
            .take_pending_timeline_read()
            .expect("the Timeline reads on entry");
        app.apply_timeline_read(&query, Ok(fold(n)));
        (dir, app)
    }

    fn assert_marker_on(rows: &[String], seq: u64, what: &str) {
        let shown = events(rows);
        let marked = markers(rows);
        assert_eq!(
            marked,
            vec![seq],
            "{what}: want exactly one '>' row on #{seq}, visible {shown:?}, markers {marked:?}"
        );
        assert!(
            shown.contains(&seq),
            "{what}: #{seq} is not inside the window {shown:?}"
        );
    }

    /// S3BF1-D-001: after every load, reload, resize and page, the selected Timeline row
    /// is inside the list window, so exactly one `>` marker is on screen. A load selects
    /// the newest loaded event. A reload that keeps an explicit selection scrolls to it.
    #[test]
    fn s3bf1_d001_the_selected_timeline_row_stays_inside_the_window() {
        let (_dir, mut app) = load(BLOCKS);
        let newest = u64::try_from(BLOCKS).expect("block count");
        let newest_id = format!("id-{BLOCKS}");
        let loaded = draw(&app, 100, 16);
        let shown = events(&loaded);
        let marked = markers(&loaded);
        let anchor = anchor_id(&app);
        assert!(
            shown.first().is_some_and(|seq| *seq > 1),
            "S3BF1-D-001 setup: 100x16 must show the tail past event 1; visible {shown:?} anchor {anchor:?}"
        );
        assert!(
            marked.as_slice() == [newest]
                && marked.len() == 1
                && shown.last() == Some(&newest)
                && anchor.as_deref() == Some(newest_id.as_str()),
            "S3BF1-D-001: a tail-first load shows {shown:?} with '>' rows {marked:?} and anchor {anchor:?}; the selection must be the newest event #{newest} inside the window"
        );
        for (width, height) in [(100, 24), (120, 20), (79, 18)] {
            let rows = draw(&app, width, height);
            let visible = events(&rows);
            assert!(
                visible.first().is_some_and(|seq| *seq > 1),
                "resize {width}x{height} left the tail: {visible:?}"
            );
            assert_marker_on(&rows, newest, &format!("resize {width}x{height}"));
            assert_eq!(anchor_id(&app).as_deref(), Some(newest_id.as_str()));
        }
        let before = events(&draw(&app, 100, 16));
        press(&mut app, KeyCode::PageUp);
        let older = draw(&app, 100, 16);
        let older_events = events(&older);
        assert!(
            matches!(
                (
                    before.first(),
                    before.last(),
                    older_events.first(),
                    older_events.last()
                ),
                (Some(a), Some(b), Some(c), Some(d)) if c < a && d < b
            ),
            "PageUp did not move the window toward older events: {before:?} -> {older_events:?}"
        );
        assert_marker_on(
            &older,
            *older_events.last().expect("page"),
            "PageUp keeps one '>' on the last visible event",
        );
        press(&mut app, KeyCode::PageDown);
        let newer = draw(&app, 100, 16);
        let newer_events = events(&newer);
        assert!(
            matches!(
                (
                    older_events.first(),
                    older_events.last(),
                    newer_events.first(),
                    newer_events.last()
                ),
                (Some(a), Some(b), Some(c), Some(d)) if c > a && d > b
            ),
            "PageDown did not move the window toward newer events: {older_events:?} -> {newer_events:?}"
        );
        assert_marker_on(
            &newer,
            *newer_events.last().expect("page"),
            "PageDown keeps one '>' on the last visible event",
        );
        press(&mut app, KeyCode::Home);
        let at_home = draw(&app, 100, 16);
        assert_eq!(
            anchor_id(&app).as_deref(),
            Some("id-1"),
            "Home selects event 1"
        );
        assert_marker_on(&at_home, 1, "Home scrolls the window to event 1");
        press(&mut app, KeyCode::Char('R'));
        let query = app.take_pending_timeline_read().expect("R queues a reload");
        app.apply_timeline_read(&query, Ok(fold(BLOCKS)));
        let reloaded = draw(&app, 100, 16);
        assert_eq!(
            anchor_id(&app).as_deref(),
            Some("id-1"),
            "a reload keeps the explicit selection"
        );
        assert_marker_on(&reloaded, 1, "the reload scrolls to the kept selection");
        for (width, height) in [(100, 24), (79, 18)] {
            let rows = draw(&app, width, height);
            assert_eq!(anchor_id(&app).as_deref(), Some("id-1"));
            assert_marker_on(&rows, 1, &format!("resize {width}x{height} keeps event 1"));
        }
    }

    /// Blocks `lo..=hi` with one shared summary. Ids are `id-{seq}`.
    fn fold_span(lo: u64, hi: u64, summary: &str) -> TimelineFold {
        let items: Vec<serde_json::Value> = (lo..=hi)
            .map(|k| {
                serde_json::json!({
                    "block_id": format!("id-{k}"),
                    "seq": k,
                    "kind": "note",
                    "run_id": "R",
                    "iteration_id": null,
                    "role": null,
                    "attempt_id": null,
                    "session_id": null,
                    "spec_id": null,
                    "candidate_id": null,
                    "role_epoch": null,
                    "summary": summary,
                    "refs": []
                })
            })
            .collect();
        let page: hoh_core::persistence::TimelinePage = serde_json::from_value(serde_json::json!({
            "watermark": hi,
            "next_cursor": null,
            "items": items
        }))
        .expect("timeline page");
        TimelineFold::from_snapshot(&[page]).expect("fold")
    }

    fn deliver(app: &mut App, page: TimelineFold) {
        let query = app
            .take_pending_timeline_read()
            .expect("a Timeline read is waiting");
        app.apply_timeline_read(&query, Ok(page));
    }

    fn anchor_line_names(rows: &[String], id: &str) -> bool {
        let needle = format!("锚 {id}/");
        rows.iter().any(|row| row.contains(&needle))
    }

    /// T08ANC-R-100. A load is AUTO: live events keep the window on the new tail with '>'
    /// on the newest, and the window is not pinned. After Up/Down/Home/End, the selection
    /// is USER: later events keep it and leave it visible.
    #[test]
    fn t08anc_r100_live_follow_stays_on_the_tail_until_the_user_selects() {
        let (_dir, mut app) = load(40);
        let opened = draw(&app, 100, 16);
        assert_marker_on(&opened, 40, "open follows the tail");
        assert!(
            !app.timeline_pins_window(),
            "open with no user selection must follow, not pin"
        );
        app.timeline_changed();
        deliver(&mut app, fold(60));
        let followed = draw(&app, 100, 16);
        let shown = events(&followed);
        assert_eq!(
            shown.last(),
            Some(&60),
            "T08ANC-R-100: 20 new events left the window on {shown:?}, want the new tail\n{}",
            followed.join("\n")
        );
        assert!(
            shown.first().is_some_and(|seq| *seq > 40),
            "T08ANC-R-100: the window stayed on the old tail {shown:?}\n{}",
            followed.join("\n")
        );
        assert_marker_on(&followed, 60, "live follow puts '>' on the newest");
        assert!(
            !app.timeline_pins_window(),
            "T08ANC-R-100: an AUTO reload pinned the selection; the follow view must not pin"
        );
        press(&mut app, KeyCode::Up);
        assert_eq!(
            anchor_id(&app).as_deref(),
            Some("id-59"),
            "Up selects the previous event"
        );
        app.timeline_changed();
        deliver(&mut app, fold(80));
        let kept = draw(&app, 100, 16);
        assert_eq!(
            anchor_id(&app).as_deref(),
            Some("id-59"),
            "a USER selection survives the live reload"
        );
        assert_marker_on(&kept, 59, "the kept USER selection stays visible");
        assert!(
            app.timeline_pins_window(),
            "a USER selection that is still loaded pins the window"
        );
    }

    /// T08ANC-R-101. PageUp then PageDown over wrapped rows. One block is taller than a
    /// page, then one short newest event. The tail shows the short event (so a load still
    /// has one '>'). PageUp lands inside the tall block; PageDown shows that block's
    /// continuation above its first row. Exactly one '>' afterwards, at 40x8 and at the
    /// s3a fixture size 80x32.
    #[test]
    fn t08anc_r101_page_up_then_page_down_over_wrapped_rows_keeps_one_marker() {
        // Wider than two pages at 80x32 (body is under 30 rows) and at 40x8 (body is 5).
        let tall = "word ".repeat(1600);
        let items: Vec<serde_json::Value> = (1..=8u64)
            .map(|k| {
                let summary = if k == 7 { tall.as_str() } else { "word" };
                serde_json::json!({
                    "block_id": format!("id-{k}"),
                    "seq": k,
                    "kind": "note",
                    "run_id": "R",
                    "iteration_id": null,
                    "role": null,
                    "attempt_id": null,
                    "session_id": null,
                    "spec_id": null,
                    "candidate_id": null,
                    "role_epoch": null,
                    "summary": summary,
                    "refs": []
                })
            })
            .collect();
        let page: hoh_core::persistence::TimelinePage = serde_json::from_value(serde_json::json!({
            "watermark": 8u64,
            "next_cursor": null,
            "items": items
        }))
        .expect("timeline page");
        let fold = TimelineFold::from_snapshot(&[page]).expect("fold");
        let mut failures = Vec::new();
        for (width, height) in [(40u16, 8u16), (80, 32)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut app =
                App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
            app.attach("R", "RUNNING");
            app.enter_timeline();
            let query = app.take_pending_timeline_read().expect("entry read");
            app.apply_timeline_read(&query, Ok(fold.clone()));
            let opened = draw(&app, width, height);
            assert_marker_on(
                &opened,
                8,
                &format!("wrapped load at {width}x{height} still marks the short newest"),
            );
            press(&mut app, KeyCode::PageUp);
            press(&mut app, KeyCode::PageDown);
            let rows = draw(&app, width, height);
            let marked = markers(&rows);
            if marked.len() != 1 {
                failures.push(format!(
                    "T08ANC-R-101: PageUp then PageDown at {width}x{height} shows '>' rows {marked:?}, visible {:?}\n{}",
                    events(&rows),
                    rows.join("\n")
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n---\n"));
    }

    /// T08ANC-R-102. Home selects an event, R reloads a fold that no longer holds it:
    /// the newest loaded event is selected and the anchor line names it.
    #[test]
    fn t08anc_r102_a_dropped_selection_and_an_older_page_seek_name_the_event_in_the_window() {
        let (_dir, mut app) = load(40);
        // The loaded fold is 1..=40. Home makes a USER selection of id-1.
        press(&mut app, KeyCode::Home);
        let _ = draw(&app, 100, 16);
        assert_eq!(anchor_id(&app).as_deref(), Some("id-1"));
        press(&mut app, KeyCode::Char('R'));
        deliver(&mut app, fold_span(21, 60, "word"));
        let dropped = draw(&app, 100, 16);
        assert_eq!(
            anchor_id(&app).as_deref(),
            Some("id-60"),
            "T08ANC-R-102: a reload that dropped id-1 left anchor {:?}, visible {:?}\n{}",
            anchor_id(&app),
            events(&dropped),
            dropped.join("\n")
        );
        assert_marker_on(
            &dropped,
            60,
            "the dropped selection is replaced by the newest",
        );
        assert!(
            anchor_line_names(&dropped, "id-60"),
            "T08ANC-R-102: the anchor line does not name id-60\n{}",
            dropped.join("\n")
        );
    }

    /// T08ANC-R-102. An older-page seek (`choose` false) selects the newest event whose
    /// first row is inside the window, and the anchor line names that event.
    #[test]
    fn t08anc_r102_an_older_page_seek_selects_the_in_window_newest() {
        let (_dir, mut app) = load(0);
        // Replace the empty entry with the newest page 61..=100, as a tail load.
        app.timeline_changed();
        deliver(&mut app, fold_span(61, 100, "word"));
        let tail = draw(&app, 100, 16);
        assert_marker_on(&tail, 100, "the newer page loads on its newest event");
        // The gesture PageUp uses at the top of a page that still has older rows:
        // scroll_timeline stores this seek and waits for the read. from_snapshot does
        // not carry edges (load_timeline does), so the test queues that same seek.
        let cursor = hoh_core::persistence::TimelinePage {
            items: Vec::new(),
            next_cursor: Some("c-older".to_owned()),
            watermark: 100,
        };
        let seek = crate::focus::Edges::from_page(&cursor, None)
            .get(true)
            .expect("older cursor");
        assert!(seek.older, "the queued read seeks older rows");
        app.timeline.query.seek = Some(seek);
        app.timeline.pending = true;
        app.timeline.choose = false;
        deliver(&mut app, fold_span(21, 60, "word"));
        let older = draw(&app, 100, 16);
        let shown = events(&older);
        let marked = markers(&older);
        assert_eq!(
            marked.len(),
            1,
            "T08ANC-R-102: older page has '>' rows {marked:?}, visible {shown:?}, anchor {:?}\n{}",
            anchor_id(&app),
            older.join("\n")
        );
        let selected = marked[0];
        assert_eq!(
            shown.last(),
            Some(&selected),
            "T08ANC-R-102: the in-window newest is {shown:?}, '>' is on {selected}"
        );
        let selected_id = format!("id-{selected}");
        assert_eq!(anchor_id(&app).as_deref(), Some(selected_id.as_str()));
        assert!(
            anchor_line_names(&older, &selected_id),
            "T08ANC-R-102: the anchor line does not name {selected_id}\n{}",
            older.join("\n")
        );
        assert_ne!(
            anchor_id(&app).as_deref(),
            Some("id-100"),
            "the seek kept the event that left the page"
        );
    }

    /// T08ANC-R-103. Home pins the window. PageDown and PageUp each move it and leave
    /// exactly one '>'. The same holds after R, which keeps the pinned selection.
    #[test]
    fn t08anc_r103_paging_from_a_pinned_window_moves_and_keeps_one_marker() {
        let (_dir, mut app) = load(40);
        let page_from = |app: &mut App, older: bool, before: &[u64], what: &str| -> Vec<u64> {
            press(
                app,
                if older {
                    KeyCode::PageUp
                } else {
                    KeyCode::PageDown
                },
            );
            let rows = draw(app, 100, 16);
            let shown = events(&rows);
            let marked = markers(&rows);
            assert_eq!(
                marked.len(),
                1,
                "{what}: '>' rows {marked:?}, visible {shown:?}\n{}",
                rows.join("\n")
            );
            if older {
                assert!(
                    shown.first() < before.first(),
                    "{what}: PageUp did not move the window {before:?} -> {shown:?}"
                );
            } else {
                assert!(
                    shown.first() > before.first(),
                    "{what}: PageDown did not move the window {before:?} -> {shown:?}"
                );
            }
            shown
        };
        press(&mut app, KeyCode::Home);
        let home = events(&draw(&app, 100, 16));
        assert_marker_on(&draw(&app, 100, 16), 1, "Home");
        let down = page_from(&mut app, false, &home, "PageDown from Home");
        let _up = page_from(&mut app, true, &down, "PageUp from that page");
        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::Char('R'));
        deliver(&mut app, fold(40));
        let pinned = draw(&app, 100, 16);
        assert_marker_on(&pinned, 1, "R keeps the Home selection");
        let after_r = events(&pinned);
        let down = page_from(&mut app, false, &after_r, "PageDown after R");
        let _up = page_from(&mut app, true, &down, "PageUp after R");
    }
}

//! Timeline selection and presentation on the shared App body layout (REQ-013).
use super::*;
use crate::block_action::{BlockAction, BlockBody, BlockDescriptor, BlockKind, BlockState};
use crate::timeline::detail::{self, DetailQuery, DetailSources, Facts};
use crate::timeline::{TimelineFold, TimelineQuery};
use hoh_core::kinds::Layer as Level;

#[derive(Debug, Default)]
pub(super) struct State {
    query: TimelineQuery,
    fold: TimelineFold,
    blocks: BlockState,
    pending: bool,
    reading: Option<TimelineQuery>,
    choose: bool,
    /// The next layout keeps the selected block's first row inside the list window.
    pin_window: bool,
    /// S3BF1-Q2: Up/Down/Home/End, a click, or a page re-selection. A load's
    /// selection is AUTO (`false`) and the next reload follows the tail.
    user_selection: bool,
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
        }
        if self.timeline.query.run_id.is_none() {
            self.timeline.query.run_id = self.run.as_ref().map(|run| run.run_id.clone());
        }
        self.timeline.pending = true;
    }

    pub(super) fn timeline_attach(&mut self, run_id: &str) {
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
    pub(super) fn timeline_block_state(&self) -> &BlockState {
        &self.timeline.blocks
    }

    /// Layout scrolls so the selected block's first row stays inside the list window.
    pub(super) fn timeline_pins_window(&self) -> bool {
        self.timeline.pin_window && self.timeline.blocks.fullscreen_block().is_none()
    }

    /// The selected Timeline block, when the list has one.
    pub(super) fn timeline_selected_id(&self) -> Option<&str> {
        self.timeline
            .blocks
            .anchor()
            .map(|anchor| anchor.block_id.as_str())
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
        self.timeline.blocks.descriptors().len()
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
    /// the worker. The Timeline query is untouched.
    fn open_detail(&mut self) {
        self.timeline.blocks.apply(BlockAction::Fullscreen);
        let Some(id) = self.timeline.blocks.fullscreen_block() else {
            return;
        };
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
        if self.timeline.blocks.fullscreen_block().is_some()
            || !self
                .timeline
                .fold
                .blocks()
                .any(|block| block.block_id == id)
        {
            return;
        }
        self.timeline
            .blocks
            .apply(BlockAction::Select(id.to_owned()));
        self.timeline.pin_window = true;
        self.timeline.user_selection = true;
        if double {
            self.open_detail();
        }
    }

    /// The block's first row sits in the window `[start, end)`. `Owners::bounds` is
    /// that row in document coordinates, the same row `owner_first_row` names.
    fn first_row_in_window(owners: &viewport::Owners, id: &str, start: usize, end: usize) -> bool {
        owners
            .bounds(id)
            .is_some_and(|(first, _)| first >= start && first < end)
    }

    /// After a list page, `>` stays on a first row the new window actually shows.
    /// A selection whose first row is already inside is left alone, so its grapheme
    /// offset survives. Otherwise the newest in-window event is selected (S3BF1-Q2 (e),
    /// source USER). A window that sits inside one block taller than the screen has no
    /// first row, and the selection is left where it was.
    fn keep_timeline_selection_visible(&mut self) {
        let (width, height) = {
            let frame = self.frame_body.borrow();
            (
                usize::from(frame.main.width),
                usize::from(frame.main.height),
            )
        };
        if width == 0 || height == 0 {
            return;
        }
        let laid = self.pane_lines(true, width, height);
        let room = laid.reveal.room;
        let end = laid.doc_len.saturating_sub(laid.reveal.from_end);
        let start = end.saturating_sub(room);
        // Same test as layout_body's pin: the block's first row (owner_first_row,
        // where '>' is drawn) in document coordinates, inside [start, end).
        // Owners::bounds is that row after viewport::bands places the dialogue.
        let selected = self
            .timeline
            .blocks
            .anchor()
            .map(|anchor| anchor.block_id.clone());
        if selected
            .as_deref()
            .is_some_and(|id| Self::first_row_in_window(&laid.reveal.owners, id, start, end))
        {
            return;
        }
        let mut pick = None;
        for block in self.timeline.fold.blocks() {
            if Self::first_row_in_window(&laid.reveal.owners, &block.block_id, start, end) {
                pick = Some(block.block_id.clone());
            }
        }
        if let Some(id) = pick {
            self.timeline.blocks.apply(BlockAction::Select(id));
            self.timeline.user_selection = true;
        }
    }

    /// Leave the detail through T05's Return: the saved `(block_id, grapheme_offset)` comes back.
    fn close_detail(&mut self) {
        self.timeline.blocks.apply(BlockAction::Return);
        self.timeline.continuation = None;
        self.timeline.sources.clear();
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
        if !self.timeline_active()
            || self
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
        let id = self.timeline.blocks.fullscreen_block()?;
        let b = self.timeline.fold.blocks().find(|b| b.block_id == id)?;
        Some((id, b.run_id.as_deref()?))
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
        if !self.timeline_active() || self.detail_identity() != Some((id, run)) {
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
        // A pinned window can sit at the top while `body_scroll` is still the tail's 0.
        // Page from the window the last frame painted, then put the selection in the new window.
        // Detail paging keeps the stored offset and does not move the list selection.
        if self.timeline.blocks.fullscreen_block().is_none() {
            let frame = self.frame_body.borrow();
            let from_end = frame.reveal.from_end;
            let doc = frame.doc_len;
            drop(frame);
            self.body_scroll = from_end;
            self.scroll_doc = doc;
            self.timeline.pin_window = false;
        }
        let at_edge = if older {
            self.body_scroll >= self.frame_body.borrow().scroll_max
        } else {
            self.body_scroll == 0
        };
        self.scroll_body(older);
        if !at_edge {
            if self.timeline.blocks.fullscreen_block().is_none() {
                self.keep_timeline_selection_visible();
            }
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
        let query = self.timeline.query.clone();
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
        if &self.timeline.query != query {
            self.timeline.pending = true;
            return;
        }
        let fold = match result {
            Ok(fold) => fold,
            Err(error) => {
                self.timeline.error = Some(error);
                return;
            }
        };
        self.timeline.error = None;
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
        // the selected identity and offset even across a level/filter change.
        self.reserve_descriptors(
            fold.blocks()
                .count()
                .saturating_sub(self.timeline.fold.blocks().count()),
        );
        let obsolete = self
            .timeline
            .blocks
            .descriptors()
            .iter()
            .filter(|d| {
                self.timeline
                    .blocks
                    .anchor()
                    .is_none_or(|a| a.block_id != d.block_id)
            })
            .filter(|d| !fold.blocks().any(|b| b.block_id == d.block_id))
            .map(|d| d.block_id.clone())
            .collect::<Vec<_>>();
        for id in obsolete {
            self.timeline.blocks.apply(BlockAction::EvictDescriptor(id));
        }
        for block in fold.blocks() {
            self.timeline.blocks.apply(BlockAction::UpsertBlock {
                descriptor: BlockDescriptor {
                    block_id: block.block_id.clone(),
                    seq: block.seq as u64,
                    run_id: block.run_id.clone(),
                    kind: BlockKind::Message,
                },
                body: BlockBody::Loaded(block.summary.clone()),
            });
        }
        // S3BF1-Q2. AUTO (a load, or no selection) follows the newest row and does not
        // pin. USER (Up/Down/Home/End, a click, a page re-selection) stays put and pins
        // when that event is still loaded. A page seek moves the window, then keeps a
        // first row inside it. choose (filter, level, run) still selects the newest:
        // the ruling is silent for a filter after a USER selection, and the key
        // traversal has to leave a Home pin.
        let anchor_id = self
            .timeline
            .blocks
            .anchor()
            .map(|anchor| anchor.block_id.clone());
        let kept_in_fold = anchor_id
            .as_ref()
            .is_some_and(|id| fold.blocks().any(|block| &block.block_id == id));
        let page_seek = query.seek.is_some();
        let follow = !page_seek
            && (self.timeline.choose
                || !self.timeline.user_selection
                || anchor_id.is_none()
                || !kept_in_fold);
        if page_seek {
            self.timeline.pin_window = false;
        } else if follow {
            if let Some(newest) = fold.blocks().last() {
                self.timeline
                    .blocks
                    .apply(BlockAction::Select(newest.block_id.clone()));
            }
            self.timeline.user_selection = false;
            self.timeline.pin_window = false;
            self.body_scroll = 0;
            self.scroll_doc = 0;
        } else {
            self.timeline.pin_window = true;
        }
        self.timeline.choose = false;
        if let Some(edge) = &query.seek {
            self.body_scroll = if edge.older { 0 } else { usize::MAX };
            self.scroll_doc = 0;
        }
        self.page_heights.get_mut().reset();
        self.timeline.fold = fold;
        if page_seek {
            self.keep_timeline_selection_visible();
        }
        let behind = self
            .timeline
            .replay_watermark
            .is_some_and(|upto| self.timeline.fold.watermark() < upto);
        if behind && query.seek.is_none() {
            self.timeline.pending = true;
        }
        self.timeline.stale = self.timeline.stale && (self.timeline.replaying || behind);
    }

    pub(super) fn timeline_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl {
            if key.code == KeyCode::Char('c') {
                self.ctrl_c();
            }
            return;
        }
        if self.timeline.blocks.fullscreen_block().is_some() {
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
            }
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
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                let ids: Vec<String> = self
                    .timeline
                    .fold
                    .blocks()
                    .map(|b| b.block_id.clone())
                    .collect();
                let anchor = self.timeline.blocks.anchor().map(|a| a.block_id.as_str());
                let selected = match key.code {
                    KeyCode::Home => ids.first().cloned(),
                    KeyCode::End => ids.last().cloned(),
                    _ => next(&ids, anchor, key.code == KeyCode::Down),
                };
                if let Some(id) = selected {
                    self.timeline.blocks.apply(BlockAction::Select(id));
                    self.timeline.pin_window = true;
                    self.timeline.user_selection = true;
                }
            }
            KeyCode::Char('h' | 'l') => {
                self.timeline.blocks.apply(BlockAction::ScrollGraphemes(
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

    fn timeline_level(&mut self, level: Level) {
        if self.timeline.query.level == level {
            return;
        }
        self.timeline.query.level = level;
        self.timeline.choose = true;
        self.timeline.pending = true;
        self.timeline.error = None;
        self.body_scroll = 0;
        self.scroll_doc = 0;
    }

    pub(super) fn timeline_row(&self, seq: i64) -> Option<&hoh_core::persistence::BlockDescriptor> {
        self.timeline.fold.get(seq)
    }

    pub(super) fn timeline_blocks(&self) -> Vec<BodyBlock> {
        let state = &self.timeline;
        let level = match state.query.level {
            Level::Project => "Project",
            Level::Iteration => "Iteration",
            Level::Agent => "Agent",
        };
        // S2: Prefix is a line, and the chrome's dot is the icon set. Auto still draws `·`, which
        // is the character main's Timeline tests pin.
        let dot = self.look.icon(Icon::Dot);
        let detail_of = state.blocks.fullscreen_block();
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
                    "p Project {dot} i Iteration {dot} a Agent {dot} r Run {dot} [ ] 选择 {dot} Enter 详情 {dot} h/l 锚点 {dot} R Retry"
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
        if let Some(anchor) = state.blocks.anchor() {
            blocks.push(BodyBlock::Prefix(Line::from(format!(
                "锚 {}/{}",
                super::super::fold::visible(&anchor.block_id),
                anchor.grapheme_offset
            ))));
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
                    } else {
                        "无匹配"
                    }
                    .to_owned(),
                )));
            }
            for block in state.fold.blocks() {
                blocks.push(BodyBlock::Descriptor {
                    source: viewport::Descriptor::Timeline(block.seq),
                    marked: state
                        .blocks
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
mod tests {
    mod anchor;
    use super::*;
    use crate::timeline::TimelineFold;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use unicode_width::UnicodeWidthStr;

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
                    x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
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

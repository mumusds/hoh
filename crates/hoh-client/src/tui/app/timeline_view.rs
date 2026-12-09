//! Timeline selection and presentation on the shared App body layout (REQ-013).
use super::*;
use crate::block_action::{BlockAction, BlockBody, BlockDescriptor, BlockKind, BlockState};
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
    error: Option<String>,
    iterations: Vec<String>,
    attempts: Vec<String>,
    stale: bool,
    replaying: bool,
    replay_watermark: Option<i64>,
}

impl App {
    pub(super) fn enter_timeline(&mut self) {
        self.view = View::Timeline;
        self.split = false;
        self.pop_layer(Layer::Team);
        self.pop_layer(Layer::Focus);
        self.pop_layer(Layer::Question);
        self.push_layer(Layer::Body);
        if self.timeline.query.run_id.is_none() {
            self.timeline.query.run_id = self.run.as_ref().map(|run| run.run_id.clone());
        }
        self.timeline.pending = true;
    }

    pub(super) fn timeline_attach(&mut self, run_id: &str) {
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

    pub fn timeline_changed(&mut self) {
        if self.timeline_active() {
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

    pub fn take_pending_timeline_read(&mut self) -> Option<TimelineQuery> {
        if !self.timeline_active()
            || self.timeline.replaying
            || !self.timeline.pending
            || self.timeline.reading.is_some()
        {
            return None;
        }
        self.timeline.pending = false;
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
        if (self.timeline.choose || self.timeline.blocks.anchor().is_none())
            && let Some(first) = fold.blocks().next()
        {
            self.timeline
                .blocks
                .apply(BlockAction::Select(first.block_id.clone()));
        }
        self.timeline.choose = false;
        self.timeline.fold = fold;
        let behind = self
            .timeline
            .replay_watermark
            .is_some_and(|upto| self.timeline.fold.watermark() < upto);
        if behind {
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
        match key.code {
            KeyCode::Char('R') => self.timeline.pending = true,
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
            KeyCode::PageUp => self.scroll_body(true),
            KeyCode::PageDown => self.scroll_body(false),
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

    pub(super) fn timeline_blocks(&self) -> Vec<BodyBlock> {
        let state = &self.timeline;
        let level = match state.query.level {
            Level::Project => "Project",
            Level::Iteration => "Iteration",
            Level::Agent => "Agent",
        };
        let mut blocks = vec![
            BodyBlock::Prefix(format!(
                "Timeline {level} · #{}{}",
                state.fold.last_applied_seq().unwrap_or(0),
                if state.stale { " · stale" } else { "" }
            )),
            BodyBlock::Prefix(
                "p Project · i Iteration · a Agent · r Run · [ ] 选择 · h/l 锚点 · R Retry"
                    .to_owned(),
            ),
        ];
        if state.query.level != Level::Project {
            blocks.push(BodyBlock::Prefix(format!(
                "Run {}",
                state.query.run_id.as_deref().unwrap_or("无")
            )));
        }
        match state.query.level {
            Level::Iteration => blocks.push(BodyBlock::Prefix(format!(
                "Iteration {}",
                state.query.iteration_id.as_deref().unwrap_or("无")
            ))),
            Level::Agent => blocks.push(BodyBlock::Prefix(format!(
                "Agent {}",
                state.query.attempt_id.as_deref().unwrap_or("无")
            ))),
            Level::Project => {}
        }
        if let Some(anchor) = state.blocks.anchor() {
            blocks.push(BodyBlock::Prefix(format!(
                "锚 {}/{}",
                super::super::fold::visible(&anchor.block_id),
                anchor.grapheme_offset
            )));
        }
        if let Some(error) = &state.error {
            blocks.push(BodyBlock::Prefix(super::super::fold::visible(error)));
        } else if state.fold.is_empty() {
            blocks.push(BodyBlock::Prefix(
                if state.reading.is_some() || state.pending {
                    "读取中"
                } else {
                    "无匹配"
                }
                .to_owned(),
            ));
        }
        for block in state.fold.blocks() {
            let marker = if state
                .blocks
                .anchor()
                .is_some_and(|a| a.block_id == block.block_id)
            {
                ">"
            } else {
                " "
            };
            blocks.push(BodyBlock::Notice(format!(
                "{marker} #{} {} {}",
                block.seq,
                super::super::fold::visible(&block.kind),
                super::super::fold::visible(&block.summary)
            )));
        }
        blocks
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

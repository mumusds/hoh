//! CR-062. One record per committed Run seq, separate from the Run's current
//! facts. Ordinals count delivered Run events, independent of project seq gaps.
//! A page is disposable, its exclusive seq boundary is sufficient to seek again.
use super::*;
use crate::block_action::{Anchor, MAX_CACHED_BODY_BYTES, MAX_CACHED_DESCRIPTORS};
use crate::tui::fold::{self, SeqView};
use std::{collections::BTreeMap, ops::Range};

const METADATA: usize = 8 * 1024 * 1024;

#[derive(Debug)]
struct Entry {
    rows: Range<u64>,
    ordinal: i64,
    bodies: usize,
    metadata: usize,
    touched: u64,
}

#[derive(Debug, Clone)]
pub(in crate::tui) struct Bookmark {
    pub(in crate::tui) run: String,
    pub(in crate::tui) anchor: Anchor,
    pub(in crate::tui) version: u64,
    pub(in crate::tui) expanded: bool,
}

#[derive(Debug, Clone)]
pub(in crate::tui) struct HistoryRead {
    pub(in crate::tui) run: String,
    pub(in crate::tui) h: i64,
    pub(in crate::tui) boundary: i64,
    pub(in crate::tui) older: bool,
    pub(in crate::tui) limit: usize,
    ordinal: i64,
    gap: bool,
}

/// The first visible event row and its distance to the document tail.
/// The protected seq range includes partially visible events at both ends.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    first: i64,
    last: i64,
    row: u64,
    distance: usize,
    scroll: usize,
}

#[derive(Clone, Copy)]
enum Admission {
    Live(Option<Reading>),
    Older { through: i64 },
    Newer { from: i64 },
    Unordered,
}

#[derive(Debug, Default)]
pub(super) struct Transcript {
    entries: BTreeMap<i64, Entry>,
    cap: Option<usize>,
    clock: u64,
    tail: i64,
    bodies: usize,
    metadata: usize,
    pub(super) synced: Option<i64>,
    pub(super) h: i64,
    pub(super) older: bool,
    pub(super) demand: Option<bool>,
    pub(super) bookmark: Option<Bookmark>,
    // Descriptor count, body and metadata capacity, resident part references.
    high: [usize; 4],
    #[cfg(test)]
    pub(super) reserved_text: usize,
}

impl Transcript {
    pub(super) fn reset(&mut self, h: i64, older: bool) {
        *self = Self {
            h,
            older,
            cap: self.cap,
            bookmark: self.bookmark.take(),
            high: self.high,
            ..Self::default()
        };
    }

    /// Before a window is installed the stream count advances only on a
    /// strictly newer Run seq (ADR-031 d13). Historical facts can still
    /// supply decision rows. A paged view names its resident set explicitly.
    pub(super) fn status_count(&self) -> (&'static str, usize) {
        if self.h > 0 || self.synced.is_some() {
            ("已载入", self.entries.len())
        } else {
            ("", self.tail as usize)
        }
    }

    pub(super) fn gaps(&self) -> BTreeMap<u64, usize> {
        let mut gaps = BTreeMap::new();
        let mut last: Option<i64> = None;
        for e in self.entries.values() {
            if let Some(prev) = last
                && e.ordinal > prev + 1
            {
                gaps.insert(e.rows.start, (e.ordinal - prev - 1) as usize);
            }
            last = Some(e.ordinal);
        }
        gaps
    }

    pub(super) fn has_gap(&self) -> bool {
        self.entries
            .first_key_value()
            .zip(self.entries.last_key_value())
            .is_some_and(|((_, a), (_, b))| b.ordinal - a.ordinal + 1 > self.entries.len() as i64)
    }

    fn victim(&self, admission: Admission) -> Option<i64> {
        let first = *self.entries.first_key_value()?.0;
        let last = *self.entries.last_key_value()?.0;
        match admission {
            // The page grows outwards from its boundary. Only the far
            // side of the current viewport can pay for the next row.
            Admission::Older { through } => (last > through).then_some(last),
            Admission::Newer { from } => (first < from).then_some(first),
            Admission::Live(Some(view)) if first == view.first && last > view.last => Some(last),
            Admission::Live(_) => Some(first),
            Admission::Unordered => self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.touched)
                .map(|(s, _)| *s),
        }
    }
}

impl Attached {
    pub(super) fn track(
        &mut self,
        id: &str,
        seq: i64,
        role: Option<String>,
        epoch: Option<i64>,
        session_id: Option<String>,
        state: Option<&str>,
    ) {
        if self.attempts.len() >= MAX_CACHED_DESCRIPTORS && !self.attempts.contains_key(id) {
            let victim = self
                .attempts
                .values()
                .filter(|a| !matches!(a.state.as_str(), "PREPARED" | "STARTING" | "RUNNING"))
                .min_by_key(|a| a.last_seq)
                .map(|a| a.attempt_id.clone());
            if let Some(v) = victim {
                self.attempts.remove(&v);
            } else {
                // No history may displace a live binding.
                return;
            }
        }
        let entry = self
            .attempts
            .entry(id.to_owned())
            .or_insert_with(|| AttemptTrack {
                attempt_id: id.into(),
                role: None,
                epoch: None,
                session_id: None,
                state: String::new(),
                last_seq: seq,
            });
        // An older lifecycle event may supply the exact binding for a
        // public row already in the tail. Never move recency backwards.
        entry.last_seq = entry.last_seq.max(seq);
        if role.is_some() {
            entry.role = role;
        }
        if epoch.is_some() {
            entry.epoch = epoch;
        }
        if session_id.is_some() {
            entry.session_id = session_id;
        }
        if let Some(s) = state {
            s.clone_into(&mut entry.state);
        }
    }
}

/// Per logical entry: 2 KiB for mapping nodes, SeqView, row, block descriptor,
/// cached references and indexes, plus capacities of variable strings and
/// the full nested decision payload. Count text separately in the body budget.
fn metadata(view: &SeqView) -> usize {
    let strings = [
        &view.mode_to,
        &view.pending_to,
        &view.input_id,
        &view.input_state,
        &view.role,
        &view.boundary,
        &view.reason,
    ];
    2048 + view.kind.capacity()
        + view.block_id.capacity() * 6
        + strings
            .into_iter()
            .flatten()
            .map(String::capacity)
            .sum::<usize>()
        + view.decision.as_ref().map_or(0, |d| {
            d.kind.capacity() + d.event_id.capacity() + crate::tui::feed::size(&d.payload)
        })
}

impl App {
    #[cfg(test)]
    pub(super) fn set_transcript_capacity(&mut self, n: usize) {
        self.transcript.cap = Some(n);
    }

    #[cfg(test)]
    pub(super) fn transcript_high_water(&self) -> (usize, usize, usize, usize) {
        let [a, b, c, d] = self.transcript.high;
        (a, b, c, d)
    }

    pub(in crate::tui) fn input_lookup(&self) -> Option<(String, String, i64)> {
        let run = self.run.as_ref()?;
        let id = run.folded.missing_base()?;
        Some((
            run.run_id.clone(),
            id.into(),
            run.last.max(self.transcript.h),
        ))
    }

    pub(in crate::tui) fn input_answer(
        &mut self,
        id: &str,
        h: i64,
        page: &hoh_core::persistence::InputsPage,
    ) -> bool {
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        if page.watermark != h
            || page.items.len() != 1
            || page.items[0].input_id != id
            || page.items[0].last_seq > h
        {
            return false;
        }
        if run.folded.needs_base(id) {
            run.folded.merge_input_page(h, &page.items);
        }
        true
    }

    pub(super) fn remember_anchor(&mut self) {
        let Some(run) = self.run.as_ref() else { return };
        if let Some(anchor) = self.blocks.anchor().cloned()
            && let Some(version) = self.blocks.version(&anchor.block_id)
        {
            self.transcript.bookmark = Some(Bookmark {
                run: run.run_id.clone(),
                version,
                expanded: self.blocks.is_expanded(&anchor.block_id),
                anchor,
            });
        }
    }

    pub(in crate::tui) fn restore_anchor(&mut self, bookmark: &Bookmark, event: Option<&Value>) {
        if self.attached_run_id() != Some(&bookmark.run) {
            return;
        }
        let id = &bookmark.anchor.block_id;
        if let Some(event) = event {
            if event["seq"].as_u64() != Some(bookmark.version) || event["run_id"] != bookmark.run {
                return;
            }
            let kind = event["kind"].as_str().unwrap_or_default();
            let p = &event["payload"];
            let project = event["project_id"].as_str().unwrap_or_default();
            if kind == "plan.imported" {
                self.blocks.observe_plan(
                    project,
                    Some(&bookmark.run),
                    bookmark.version as i64,
                    p,
                    self.look.icons,
                );
            } else {
                self.blocks.observe_event(
                    project,
                    Some(&bookmark.run),
                    Some(&bookmark.run),
                    bookmark.version as i64,
                    kind,
                    p,
                );
            }
        }
        if self.blocks.version(id) == Some(bookmark.version) {
            if event.is_some() {
                self.reserve_descriptors(1);
            }
            self.blocks.restore(&bookmark.anchor, bookmark.expanded);
            if let Some(ev) = event
                && !self.messages.iter().any(|r| r.block.as_ref() == Some(id))
            {
                // The anchored block is a separate view. Its seq is not an
                // adjacent transcript range and cannot increase the loaded count.
                let view = fold::view_of(ev);
                self.transcript_preview = Some(Row {
                    summary_seq: None,
                    breaks: Default::default(),
                    id: self.next_row,
                    text: format!("锚点 #{} {}", bookmark.version, view.text),
                    block: Some(id.clone()),
                });
                self.next_row += 1;
            }
        } else {
            self.say(format!("锚点 {id} #{} 暂不可用", bookmark.version));
        }
    }

    pub(in crate::tui) fn take_anchor(&mut self) -> Option<Bookmark> {
        if self.transcript.h == 0 {
            return None;
        }
        let bookmark = self.transcript.bookmark.take()?;
        if self.blocks.version(&bookmark.anchor.block_id) == Some(bookmark.version) {
            self.restore_anchor(&bookmark, None);
            return None;
        }
        Some(bookmark)
    }

    pub(super) fn evict_transcript_seq(&mut self, seq: i64) {
        let Some(entry) = self.transcript.entries.remove(&seq) else {
            return;
        };
        self.transcript.bodies = self.transcript.bodies.saturating_sub(entry.bodies);
        self.transcript.metadata = self.transcript.metadata.saturating_sub(entry.metadata);
        if let Some(run) = self.run.as_mut() {
            run.folded.seqs.remove(&seq);
            if self
                .transcript
                .entries
                .first_key_value()
                .is_none_or(|(first, _)| seq < *first)
            {
                self.transcript.older = true;
            }
        }
        self.messages.retain(|r| !entry.rows.contains(&r.id));
        self.unlinked.retain(|r| !entry.rows.contains(&r.row));
        self.blocks.forget_event(seq);
        self.blocks.set_external(self.transcript.bodies);
    }

    fn other_descriptors(&self) -> usize {
        let focus = self
            .focus_view
            .as_ref()
            .and_then(|(_, value)| value.as_ref().ok())
            .map_or(0, |v| v.blocks.len());
        focus + self.timeline_descriptors() + usize::from(self.transcript_preview.is_some())
    }

    // The views and routing projections survive individual Event evictions.
    // Charge their mapping nodes, keys and short values separately: 2 KiB
    // per input (all three owners), 512 B per binding or part locator, 256 B
    // per role/tracking key, 1 KiB per reduced source and 2 KiB per row
    // outside the transcript. Include variable rejection text in addition.
    pub(super) fn auxiliary_metadata(&self) -> usize {
        let routing = self.run.as_ref().map_or(0, |run| {
            2048 * run.folded.inputs.len()
                + run
                    .folded
                    .inputs
                    .values()
                    .filter_map(|v| v.reason.as_ref())
                    .map(|s| s.capacity() * 3)
                    .sum::<usize>()
                + 512 * run.attempts.len()
                + 256 * (run.task_roles.len() + run.degraded.len() + run.held.len())
        });
        routing
            + 512 * self.blocks.part_count()
            + 1024 * self.timeline_fact_count()
            + 2048 * self.other_descriptors()
    }

    pub(super) fn reserve_descriptors(&mut self, incoming: usize) {
        let reserved = self.other_descriptors() + incoming;
        while self.transcript.entries.len() + reserved > MAX_CACHED_DESCRIPTORS {
            let Some(s) = self.transcript.victim(Admission::Live(None)) else {
                break;
            };
            self.evict_transcript_seq(s);
        }
    }

    fn capacity(&self) -> usize {
        self.transcript
            .cap
            .unwrap_or(MAX_CACHED_DESCRIPTORS)
            .saturating_sub(self.other_descriptors())
    }

    fn history_layout(&self) -> Option<Laid> {
        let (single, width, height) = self.pane.get()?;
        (width > 0 && height > 0 && !self.timeline_active())
            .then(|| self.pane_lines(single, width, height))
    }

    fn reading(&self) -> Option<Reading> {
        let pane = self.history_layout()?;
        let view = &pane.reveal;
        let end = pane.doc_len.saturating_sub(view.from_end);
        let start = end.saturating_sub(view.room);
        let mut visible = view
            .owners
            .events()
            .filter(|(_, rows)| rows.start < end && rows.end > start);
        let (i, _) = visible.next()?;
        let j = visible.last().map_or(i, |(j, _)| j);
        let seq = |row| {
            self.transcript
                .entries
                .iter()
                .find_map(|(&s, e)| e.rows.contains(&row).then_some(s))
        };
        let row = self.messages[i].id;
        let top = view.owners.events().find(|(at, _)| *at == i)?.1.start;
        Some(Reading {
            first: seq(row)?,
            last: seq(self.messages[j].id)?,
            row,
            distance: pane.doc_len - top,
            scroll: view.from_end + view.question_overflow.min(self.body_scroll),
        })
    }

    pub(super) fn reanchor(&mut self, reading: Option<Reading>) {
        let Some(old) = reading else { return };
        let Some(pane) = self.history_layout() else {
            return;
        };
        let Some((_, rows)) = pane
            .reveal
            .owners
            .events()
            .find(|(i, _)| self.messages[*i].id == old.row)
        else {
            return;
        };
        // The request seam can disappear while a page is in flight.
        // Measure the reader's own line, including growth since the last paint.
        let distance = pane.doc_len - rows.start;
        self.body_scroll = (old.scroll + distance).saturating_sub(old.distance);
        self.scroll_doc = pane.doc_len;
    }

    // Evict before the row, block and normalized view become resident. The
    // worker's decoded page is never retained as a second transcript.
    fn reserve_event(&mut self, event: &Value, view: &SeqView, admission: Admission) -> bool {
        let text = view.text.capacity();
        let preview = if view.code.is_some() {
            0
        } else {
            event["payload"]["text"].as_str().map_or(0, str::len)
        };
        // Only message rows duplicate the normalized text. Summaries
        // displayed through summary_seq borrow the single stored copy.
        let row_text = if view.kind == "public.message" {
            text
        } else {
            0
        };
        let rows = text + (row_text + view.kind.len() + 256).next_power_of_two();
        #[cfg(test)]
        {
            self.transcript.reserved_text = rows;
        }
        // An oversize inline body has only a locator in Blocks.
        let total = rows + preview.min(MAX_CACHED_BODY_BYTES.saturating_sub(rows));
        let meta = metadata(view)
            + self.auxiliary_metadata()
            + if view.input_id.is_some() {
                2048 + view.reason.as_ref().map_or(0, |s| 3 * s.capacity())
            } else {
                0
            }
            + 512;
        let cap = self.capacity();
        // Cold block bodies yield before transcript rows. The block cache
        // keeps the descriptor even when the anchor's own body cannot fit.
        self.blocks.set_external(self.transcript.bodies + total);
        if total + self.blocks.resident_bytes() > MAX_CACHED_BODY_BYTES {
            self.blocks.yield_bodies();
        }
        loop {
            let tx = &self.transcript;
            let need = tx.bodies + total;
            if tx.entries.len() < cap
                && tx.metadata + meta <= METADATA
                && need + self.blocks.resident_bytes() <= MAX_CACHED_BODY_BYTES
            {
                break;
            }
            let Some(seq) = tx.victim(admission) else {
                if matches!(admission, Admission::Older { .. } | Admission::Newer { .. }) {
                    self.blocks.set_external(tx.bodies);
                    return false;
                }
                break;
            };
            self.evict_transcript_seq(seq);
        }
        let tx = &mut self.transcript;
        self.blocks.set_external(tx.bodies + total);
        // The high water includes the replacement's reservation, not only
        // the smaller size left after formatting and cache trimming.
        tx.high[1] = tx.high[1].max(tx.bodies + total + self.blocks.resident_bytes());
        tx.high[2] = tx.high[2].max(tx.metadata + meta);
        true
    }

    pub(super) fn finish_event(&mut self, seq: i64, ordinal: i64, start: u64) {
        let extra = self.other_descriptors();
        let auxiliary = self.auxiliary_metadata();
        let Some(run) = self.run.as_ref() else {
            return;
        };
        let Some(view) = run.folded.seqs.get(&seq) else {
            return;
        };
        let rows = start..self.next_row;
        let bodies = view.text.capacity()
            + self
                .messages
                .iter()
                .rev()
                .take_while(|row| rows.contains(&row.id))
                .map(|r| r.text.capacity())
                .sum::<usize>();
        let metadata = metadata(view);
        let tx = &mut self.transcript;
        tx.clock += 1;
        tx.entries.insert(
            seq,
            Entry {
                rows,
                ordinal,
                bodies,
                metadata,
                touched: tx.clock,
            },
        );
        tx.bodies += bodies;
        tx.metadata += metadata;
        self.blocks.set_external(tx.bodies);
        let used = [
            tx.entries.len() + extra,
            tx.bodies + self.blocks.resident_bytes(),
            tx.metadata + auxiliary,
            self.blocks.part_count(),
        ];
        for (high, current) in tx.high.iter_mut().zip(used) {
            *high = (*high).max(current);
        }
    }

    pub(super) fn begin_event(
        &mut self,
        event: &Value,
    ) -> Option<(i64, i64, u64, Option<Reading>)> {
        let seq = event["seq"].as_i64()?;
        let run = self.run.as_ref()?;
        if seq <= run.last {
            if !run.folded.seqs.contains_key(&seq) {
                // A previously unseen older fact belongs in history, including
                // its decision sources, but never rolls back current state.
                if seq < run.last {
                    self.merge_history(std::slice::from_ref(event), Admission::Unordered, 0);
                }
                return None;
            }
            // The duplicate path in App::event can re-bind a reset block.
            return Some((seq, self.transcript.tail, self.next_row, None));
        }
        let view = fold::view_of(event);
        let start = self.next_row;
        self.transcript.tail += 1;
        let ordinal = self.transcript.tail;
        let reading = (self.body_scroll > 0 && self.transcript.h > 0)
            .then(|| self.reading())
            .flatten();
        self.reserve_event(event, &view, Admission::Live(reading));
        self.run.as_mut()?.folded.insert_view(seq, view, true);
        Some((seq, ordinal, start, reading))
    }

    #[cfg(test)]
    pub(super) fn history_page(&mut self, events: &[Value]) {
        self.merge_history(events, Admission::Unordered, 0);
    }

    fn merge_history(&mut self, events: &[Value], admission: Admission, first: i64) -> bool {
        // Consume the nearest rows first. A resize or scroll during the
        // read can leave less room than the advertised limit.
        for step in 0..events.len() {
            let i = if matches!(admission, Admission::Older { .. }) {
                events.len() - 1 - step
            } else {
                step
            };
            let event = &events[i];
            let Some(seq) = event["seq"].as_i64() else {
                continue;
            };
            if let Some(e) = self.transcript.entries.get_mut(&seq) {
                self.transcript.clock += 1;
                e.touched = self.transcript.clock;
                continue;
            }
            let ordinal = if !matches!(admission, Admission::Unordered) {
                first + i as i64
            } else {
                self.transcript
                    .entries
                    .range(..seq)
                    .next_back()
                    .map_or_else(
                        || {
                            self.transcript
                                .entries
                                .range(seq..)
                                .next()
                                .map_or(0, |(_, e)| e.ordinal - 1)
                        },
                        |(_, e)| e.ordinal + 1,
                    )
            };
            let view = fold::view_of(event);
            if !self.reserve_event(event, &view, admission) {
                return false;
            }
            let Some(run) = self.run.as_mut() else {
                return false;
            };
            let payload = &event["payload"];
            let kind = &view.kind;
            let summary = &view.text;
            let summary_seq = (view.code.is_some() || view.summary_truncated).then_some(seq);
            let line = if view.code.is_some() {
                format!("#{seq} {kind} UI_UNKNOWN_EVENT ")
            } else if view.summary_truncated {
                format!("#{seq} {kind} ")
            } else if kind == "public.message" && payload["speaker"] == "assistant" {
                let role = fold::visible(payload["role"].as_str().unwrap_or("无"));
                format!(
                    "助手 {role} {} #{seq} {kind} {summary}",
                    self.look.icon(Icon::Dot)
                )
            } else if kind == "public.message" {
                format!("#{seq} {kind} {summary}")
            } else if let Some(detail) = activity_detail(kind, payload, self.look.icons) {
                format!("#{seq} {kind} {detail}")
            } else {
                format!("#{seq} {kind}")
            };
            let project = event["project_id"]
                .as_str()
                .or(run.project_id.as_deref())
                .unwrap_or_default();
            let id = self.next_row;
            let tasks = if kind == "plan.imported" {
                self.blocks
                    .observe_plan(project, Some(&run.run_id), seq, payload, self.look.icons)
            } else {
                Vec::new()
            };
            let block = if kind == "plan.imported" {
                None
            } else {
                self.blocks.observe_event(
                    project,
                    Some(&run.run_id),
                    event["run_id"].as_str(),
                    seq,
                    kind,
                    payload,
                )
            };
            run.folded.insert_view(seq, view, false);
            let before = self
                .transcript
                .entries
                .range(seq..)
                .next()
                .map(|(_, e)| e.rows.start);
            let pos = before
                .and_then(|id| self.messages.iter().position(|r| r.id == id))
                .unwrap_or(self.messages.len());
            let old = self.messages.len();
            self.note_row(line);
            if let Some(row) = self.messages.last_mut() {
                row.block = block;
                row.summary_seq = summary_seq;
            }
            for (block, text) in tasks {
                self.note_row(text);
                if let Some(row) = self.messages.last_mut() {
                    row.block = Some(block);
                }
            }
            self.finish_event(seq, ordinal, id);
            let count = self.messages.len() - old;
            self.messages[pos..].rotate_right(count);
        }
        true
    }

    pub(in crate::tui) fn history_query(&mut self) -> Option<HistoryRead> {
        let older = self.transcript.demand.take()?;
        let run = self.run.as_ref()?;
        let tx = &self.transcript;
        if tx.h == 0 {
            return None;
        }
        let reading = self.reading();
        let mut gap = None;
        for (left, right) in tx.entries.iter().zip(tx.entries.iter().skip(1)) {
            let missing = right.1.ordinal - left.1.ordinal - 1;
            let ahead = reading.is_some_and(|v| {
                if older {
                    *right.0 <= v.first
                } else {
                    *left.0 >= v.last
                }
            });
            if missing > 0 && ahead {
                gap = Some((if older { right } else { left }, missing as usize));
                if !older {
                    break;
                }
            }
        }
        let ((&boundary, e), limit) = if let Some(gap) = gap {
            gap
        } else if older {
            if !tx.older {
                return None;
            }
            (tx.entries.first_key_value()?, 100)
        } else {
            let last = tx.entries.last_key_value()?;
            if *last.0 >= run.last {
                return None;
            }
            (last, 100)
        };
        let protected = reading.map_or(0, |v| {
            if older {
                tx.entries.range(..=v.last).count()
            } else {
                tx.entries.range(v.first..).count()
            }
        });
        let limit = limit
            .min(100)
            .min(self.capacity().saturating_sub(protected));
        if limit == 0 {
            return None;
        }
        Some(HistoryRead {
            run: run.run_id.clone(),
            h: if older && boundary <= tx.h {
                tx.h
            } else {
                tx.h.max(run.last)
            },
            boundary,
            limit,
            ordinal: e.ordinal,
            older,
            gap: gap.is_some(),
        })
    }

    pub(in crate::tui) fn install_history(&mut self, mut doc: Value, query: &HistoryRead) {
        let more = doc["next_cursor"].is_string();
        let Some(events) = doc["items"].as_array_mut() else {
            return;
        };
        let reading = self.reading();
        let older = query.older;
        if older {
            events.reverse();
        }
        let first = if older {
            query.ordinal - events.len() as i64
        } else {
            query.ordinal + 1
        };
        for e in events.iter() {
            crate::client::transport(&format!("paged {}", e["seq"]));
        }
        // The response is strictly on one side of the boundary. Protect
        // that entire side as well as the current (possibly moved) viewport.
        let admission = if older {
            Admission::Older {
                through: query
                    .boundary
                    .saturating_sub(1)
                    .max(reading.map_or(i64::MIN, |v| v.last)),
            }
        } else {
            Admission::Newer {
                from: query
                    .boundary
                    .saturating_add(1)
                    .min(reading.map_or(i64::MAX, |v| v.first)),
            }
        };
        let complete = self.merge_history(events, admission, first);
        if older && !query.gap {
            self.transcript.older = more || !complete;
        }
        self.reanchor(reading);
    }
}

#[cfg(debug_assertions)]
impl App {
    /// One record per paint boundary. No project strings, paths or event text.
    /// Use positional groups so an omitted owner changes the diagnostic shape.
    pub(in crate::tui) fn owner_sample(
        &self,
        queue: [usize; 4],
        pages: (usize, usize),
    ) -> Option<serde_json::Value> {
        let run = self.run.as_ref()?;
        let tx = &self.transcript;
        let blocks = self.blocks.owner_counts();
        let focus = self
            .focus_view
            .as_ref()
            .and_then(|(_, v)| v.as_ref().ok())
            .map_or(0, |v| v.blocks.len());
        let mut resident = vec![
            tx.entries.len() + self.other_descriptors(),
            tx.bodies + self.blocks.resident_bytes(),
            tx.metadata + self.auxiliary_metadata(),
            self.blocks.part_count(),
            run.folded.seqs.len(),
            self.messages.len(),
            run.folded.inputs.len(),
            run.folded.seeded_inputs.len(),
            run.attempts.len(),
            run.task_roles.len(),
            run.held.len(),
            run.degraded.len(),
            self.unlinked.len(),
            self.exchanges.len(),
            self.submissions.len(),
            focus,
            self.timeline_descriptors(),
            self.runs.len(),
            usize::from(self.transcript_preview.is_some()),
            tx.entries.len(),
            tx.bodies,
            crate::tui::feed::size(&run.snapshot),
        ];
        resident.extend(run.folded.input_counts());
        resident.extend(blocks);
        resident.extend(self.timeline_owners());
        let costs = self.paint_cost.get();
        let queue_slot = resident.len();
        resident.extend([
            queue[0],
            queue[1],
            pages.0,
            self.messages.capacity(),
            self.unlinked.capacity(),
            self.exchanges.capacity(),
            self.submissions.capacity(),
            self.runs.capacity(),
            self.frame_body.borrow().hits.len(),
        ]);
        let scratch_slot = resident.len() + 2;
        resident.extend(&costs[..3]);
        resident.push(costs[4]);
        resident.extend(self.history_index.borrow().owner_counts(self));
        resident.extend(run.folded.input_index_counts());
        resident.extend(self.page_heights.borrow().counts());
        resident.extend(
            self.focus_view
                .as_ref()
                .and_then(|(_, v)| v.as_ref().ok())
                .map_or([0; 6], |v| {
                    [
                        v.blocks.capacity(),
                        v.groups.len(),
                        v.groups.capacity(),
                        v.groups.iter().map(|g| g.blocks.len()).sum(),
                        v.handoffs.len(),
                        v.handoffs.capacity(),
                    ]
                }),
        );
        let mut peaks = self.owner_peaks.borrow_mut();
        peaks.resize(resident.len(), 0);
        for (high, value) in peaks.iter_mut().zip(&resident) {
            *high = (*high).max(*value);
        }
        for (high, value) in peaks.iter_mut().zip(tx.high) {
            *high = (*high).max(value);
        }
        peaks[scratch_slot] = peaks[scratch_slot].max(costs[3]);
        for (high, value) in peaks[queue_slot..]
            .iter_mut()
            .zip([queue[2], queue[3], pages.1])
        {
            *high = (*high).max(value);
        }
        Some(
            serde_json::json!({"resident":resident,"peak":&*peaks,"paint":costs,"h":tx.h,"applied":run.last}),
        )
    }
}

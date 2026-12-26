//! CR-062. One record per committed Run seq, separate from the Run's current
//! facts. Ordinals count delivered Run events, independent of project seq gaps.
//! A page is disposable, its exclusive seq boundary is sufficient to seek again.
use super::*;
use crate::block_action::{Anchor, MAX_CACHED_BODY_BYTES, MAX_CACHED_DESCRIPTORS};
use crate::tui::fold::{self, SeqView};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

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
    // When the screen cuts a gap, one boundary may be offscreen. Include
    // it in the directional seek, never in the set of protected rows.
    top_gap: Option<i64>,
    bottom_gap: Option<i64>,
}

#[derive(Clone, Copy)]
enum Admission {
    Live(Option<Reading>),
    Page {
        window: Option<Reading>,
        incoming: (i64, i64),
        older: bool,
    },
    Unordered,
}

#[derive(Debug, Default)]
pub(super) struct Transcript {
    entries: BTreeMap<i64, Entry>,
    /// The resident user messages, by input id: written and removed with their entry, whatever admitted it.
    pub(super) echoes: BTreeSet<(String, i64)>,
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
    #[cfg(test)]
    pub(super) evictions: Vec<(i64, i64)>,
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

    /// The resident echoes of the inputs `ids` name: each one's seq and rows.
    pub(super) fn echo<'a>(
        &'a self,
        ids: &'a [String],
    ) -> impl Iterator<Item = (i64, Range<u64>)> + 'a {
        let of = |id: &'a String| self.echoes.range((id.clone(), 0)..=(id.clone(), i64::MAX));
        let entries = ids.iter().flat_map(of);
        entries.filter_map(|(_, seq)| Some((*seq, self.entries.get(seq)?.rows.clone())))
    }

    pub(super) fn has(&self, seq: i64) -> bool {
        self.entries.contains_key(&seq)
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

    /// I1: neither the current reading window nor the incoming page is a
    /// victim. I2: evict before admission, keeping count <= cap and body
    /// bytes <= 4 MiB. I3: repeated PageUp and PageDown reach all committed
    /// events on their side in bounded steps. Visit each message index once
    /// at its first slot, including its expansion in its span. A viewport
    /// inside or straddling gap rows is at that gap in both directions.
    /// I4: distance is one plus intervening residents to the nearest window
    /// row, across gaps, excluding the whole incoming page. Evict farthest
    /// first, ties opposite the arrival. Equal distance can pay only opposite
    /// or beyond it. For pages (including late replies) and single live rows,
    /// stop at the first refusal and keep the dropped suffix seekable.
    fn victims(&self, admission: Admission) -> impl Iterator<Item = i64> + '_ {
        let (window, incoming, older) = match admission {
            Admission::Live(window) => (window, None, false),
            Admission::Page {
                window,
                incoming,
                older,
            } => (window, Some(incoming), older),
            Admission::Unordered => (None, None, false),
        };
        // Unordered replay has no paging direction and retains its LRU.
        let mut replay = Vec::new();
        if matches!(admission, Admission::Unordered) {
            replay.extend(self.entries.iter().map(|(&s, e)| (e.touched, s)));
            replay.sort_unstable_by(|a, b| b.cmp(a));
        }
        let resident = move |s: &i64| !incoming.is_some_and(|(lo, hi)| (lo..=hi).contains(s));
        let eligible =
            move |s: &i64| resident(s) && window.is_none_or(|v| *s < v.first || *s > v.last);
        let mut ends = self.entries.keys().copied().filter(eligible);
        let (mut l, mut r, mut distance) = (0usize, 0usize, 1usize);
        if let Some(v) = window {
            // Only the two extreme eligible entries can be farthest. Taking
            // one shortens that side by one. It never shortens the path to
            // the arrival since intervening entries cannot pay.
            for s in self.entries.keys().copied().filter(resident) {
                if s < v.first {
                    l += 1;
                    distance += usize::from(incoming.is_some_and(|(_, hi)| hi < s));
                } else if s > v.last {
                    r += 1;
                    // A live arrival is beyond every resident on the right.
                    distance += usize::from(incoming.is_none_or(|(lo, _)| s < lo));
                }
            }
        }
        std::iter::from_fn(move || {
            if matches!(admission, Admission::Unordered) {
                return replay.pop().map(|(_, s)| s);
            }
            if window.is_none() {
                // Follow mode advances with the stream. There is no fixed
                // reading window until the user browses.
                return ends.next();
            }
            if l.max(r) < distance {
                return None;
            }
            // A resident between the window and the arrival has distance
            // strictly below the cutoff, including on the last tie.
            if r > l || (l == r && older) {
                r -= 1;
                ends.next_back()
            } else {
                l -= 1;
                ends.next()
            }
        })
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

/// The input whose text `view` is the host's echo of.
fn echoed(view: &SeqView) -> Option<&str> {
    let input = view.input_id.as_deref()?;
    (view.kind == "public.message" && !input.is_empty()).then_some(input)
}

impl App {
    #[cfg(test)]
    pub(super) fn set_transcript_capacity(&mut self, n: usize) {
        self.transcript.cap = Some(n);
    }

    #[cfg(test)]
    pub(super) fn reading_bounds(&self) -> Option<(i64, i64)> {
        self.reading().map(|v| (v.first, v.last))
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
        self.transcript.bookmark = None;
        // What the user selected while the anchor was read stands.
        if self.blocks.anchor().is_some() {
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
                self.blocks
                    .observe_plan(project, Some(&bookmark.run), bookmark.version as i64, p);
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
            if let Some(ev) = event {
                // The anchored block is a separate view. Its seq is not an
                // adjacent transcript range and cannot increase the loaded count.
                // It is drawn only while no row of the block is ([`App::preview`]).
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
        // Kept until it is restored: a window installed before the read answers asks again.
        let bookmark = self.transcript.bookmark.clone()?;
        if self.blocks.version(&bookmark.anchor.block_id) == Some(bookmark.version) {
            self.restore_anchor(&bookmark, None);
            return None;
        }
        Some(bookmark)
    }

    /// The bookmark's event cannot be read.
    pub(in crate::tui) fn drop_anchor(&mut self) {
        self.transcript.bookmark = None;
    }

    pub(super) fn evict_transcript_seq(&mut self, seq: i64) {
        self.hold_texts();
        let Some(entry) = self.transcript.entries.remove(&seq) else {
            return;
        };
        self.transcript.bodies = self.transcript.bodies.saturating_sub(entry.bodies);
        self.transcript.metadata = self.transcript.metadata.saturating_sub(entry.metadata);
        let mut settled = 0..0;
        if let Some(run) = self.run.as_mut() {
            let view = run.folded.seqs.remove(&seq);
            // A settled text leaves with its event, as every other user's does (ADR-041 decision 45).
            if let Some(input) = view.as_ref().and_then(echoed)
                && self.transcript.echoes.remove(&(input.to_owned(), seq))
                && let Some(i) = self.exchange_index(input)
                && self
                    .transcript
                    .echo(&self.exchanges[i].aliases)
                    .next()
                    .is_none()
            {
                settled = std::mem::replace(&mut self.exchanges[i].rows, 0..0);
            }
            if self
                .transcript
                .entries
                .first_key_value()
                .is_none_or(|(first, _)| seq < *first)
            {
                self.transcript.older = true;
            }
        }
        self.messages
            .retain(|r| !entry.rows.contains(&r.id) && !settled.contains(&r.id));
        self.blocks.forget_event(seq);
        self.blocks.set_external(self.external());
    }

    /// The body bytes held beside the blocks': the rows' texts, and the latest text once its event left them.
    fn external(&self) -> usize {
        self.transcript.bodies + self.outliving_text()
    }

    fn other_descriptors(&self) -> usize {
        let focus = self
            .focus_view
            .as_ref()
            .and_then(|(_, value)| value.as_ref().ok())
            .map_or(0, |v| v.blocks.len());
        focus
            + self.timeline_descriptors()
            + usize::from(self.transcript_preview.is_some())
            + self.blocks.held_without(|seq| self.transcript.has(seq))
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
            let Some(s) = self.transcript.entries.keys().next().copied() else {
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
        // A known fullscreen block replaces the entire pane in frame_blocks. There are
        // no transcript rows to locate: reading uses its resident tail fallback and
        // reanchor has nothing to move. Do not lay out the block twice per live event.
        if self
            .blocks
            .fullscreen()
            .is_some_and(|id| self.blocks.knows(id))
        {
            return None;
        }
        (width > 0 && height > 0 && !self.timeline_active())
            .then(|| self.pane_lines(single, width, height))
    }

    /// Choose first, last and anchor only from transcript rows. In a
    /// notices-only viewport take the nearest resident transcript row on
    /// each side in document order (the sole neighbour at either end).
    /// With no laid-out row yet use the resident tail. Only an empty
    /// transcript has no reading window.
    fn reading(&self) -> Option<Reading> {
        let (&tail, entry) = self.transcript.entries.last_key_value()?;
        let fallback = Reading {
            first: tail,
            last: tail,
            row: entry.rows.start,
            distance: 0,
            scroll: 0,
            top_gap: None,
            bottom_gap: None,
        };
        let Some(pane) = self.history_layout() else {
            return Some(fallback);
        };
        let view = &pane.reveal;
        let end = pane.doc_len.saturating_sub(view.from_end);
        let start = end.saturating_sub(view.room);
        // Row ids follow insertion, not seq. Look up every task row of a
        // plan, and keep expansions associated with their owning event.
        let by_row: BTreeMap<_, _> = self
            .transcript
            .entries
            .iter()
            .filter(|(_, e)| !e.rows.is_empty())
            .map(|(&seq, e)| (e.rows.start, (seq, e.rows.end)))
            .collect();
        let mut before = None;
        let mut after = None;
        let mut first = None;
        let mut last = None;
        let gaps = self.transcript.gaps();
        let mut top_gap = None;
        let mut bottom_gap = None;
        let mut previous = 0;
        for (i, rows) in view.owners.events() {
            let row = self.messages[i].id;
            let gap = previous..rows.start;
            previous = rows.end;
            let Some((_, &(seq, until))) = by_row.range(..=row).next_back() else {
                continue;
            };
            if row >= until {
                continue;
            }
            if gap.start < end && start < gap.end && gaps.contains_key(&row) {
                if gap.start <= start {
                    top_gap = self
                        .transcript
                        .entries
                        .range(..seq)
                        .next_back()
                        .map(|(&s, _)| s);
                }
                if end <= gap.end {
                    bottom_gap = Some(seq);
                }
            }
            let at = (seq, row, rows.start);
            if rows.end <= start {
                before = Some(at);
            } else if rows.start >= end {
                after = Some(at);
                break;
            } else {
                first.get_or_insert(at);
                last = Some(at);
            }
        }
        let Some((seq, row, top)) = first.or(before).or(after) else {
            return Some(fallback);
        };
        Some(Reading {
            first: seq,
            last: last.or(after).map_or(seq, |v| v.0),
            row,
            distance: pane.doc_len - top,
            scroll: view.from_end + view.question_overflow.min(self.body_scroll),
            top_gap,
            bottom_gap,
        })
    }

    /// A key can scroll across an entire missing interval in one frame.
    /// Stop at its near edge until E supplies the next rows.
    pub(super) fn history_scroll(&self, older: bool, current: usize, next: usize) -> (usize, bool) {
        if !self.transcript.has_gap() {
            return (next, false);
        }
        let frame = self.frame_body.borrow();
        let end = frame.doc_len.saturating_sub(frame.reveal.from_end);
        let start = end.saturating_sub(frame.reveal.room);
        let gaps = self.transcript.gaps();
        let mut previous = 0;
        let mut movement = current.abs_diff(next);
        let mut stop = false;
        for (i, rows) in frame.reveal.owners.events() {
            // A live event may have changed the list since the last draw.
            if self
                .messages
                .get(i)
                .is_some_and(|r| gaps.contains_key(&r.id))
                && rows.start >= previous
            {
                let distance = if start < rows.start && previous < end {
                    // If only one island is visible, put the requested
                    // boundary on screen before an in-flight reply can
                    // evict it. A gap-only viewport already brackets both.
                    if older && end <= rows.start && start < previous {
                        return (current.saturating_sub(rows.start + 1 - end), true);
                    }
                    if !older && start >= previous && end > rows.start {
                        return ((current + start - previous + 1).min(frame.scroll_max), true);
                    }
                    Some(0)
                } else if older && rows.start < end {
                    Some(start.saturating_sub(rows.start))
                } else if !older && previous > start {
                    Some(previous.saturating_sub(end))
                } else {
                    None
                };
                if let Some(d) = distance
                    && d <= movement
                {
                    movement = d;
                    stop = true;
                }
            }
            previous = rows.end;
        }
        (
            if older {
                current + movement
            } else {
                current - movement
            },
            stop,
        )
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
    fn reserve_event(
        &mut self,
        event: &Value,
        view: &SeqView,
        prepared: &mut EventRows,
        admission: Admission,
    ) -> Option<usize> {
        let rows = prepared.charge(view);
        if rows > MAX_CACHED_BODY_BYTES {
            return None;
        }
        let preview = if view.code.is_some() {
            0
        } else {
            event["payload"]["text"].as_str().map_or(0, str::len)
        };
        // An oversize inline body has only a locator in Blocks.
        let total = if preview <= MAX_CACHED_BODY_BYTES.saturating_sub(rows) {
            rows + preview
        } else {
            rows
        };
        let meta = metadata(view)
            + self.auxiliary_metadata()
            + if view.input_id.is_some() {
                2048 + view.reason.as_ref().map_or(0, |s| 3 * s.capacity())
            } else {
                0
            }
            + 512;
        self.hold_texts();
        let mut cap = self.capacity();
        // Cold block bodies yield before transcript rows. The block cache
        // keeps the descriptor even when the anchor's own body cannot fit.
        let external = self.external();
        self.blocks.set_external(external + total);
        if total + self.blocks.resident_bytes() > MAX_CACHED_BODY_BYTES {
            self.blocks.yield_bodies();
        }
        // A large row may need several victims. Plan the entire reservation
        // first so that a refused row never consumes part of the cache.
        let tx = &self.transcript;
        let mut cost = external + total + self.blocks.resident_bytes();
        let mut metadata = tx.metadata + meta;
        let mut plan = Vec::new();
        if tx.entries.len() >= cap || cost > MAX_CACHED_BODY_BYTES || metadata > METADATA {
            let mut choices = tx.victims(admission);
            while tx.entries.len() - plan.len() >= cap
                || cost > MAX_CACHED_BODY_BYTES
                || metadata > METADATA
            {
                let Some(seq) = choices.next() else {
                    if matches!(admission, Admission::Page { .. } | Admission::Live(Some(_)))
                        || cost > MAX_CACHED_BODY_BYTES
                        || cap == 0
                    {
                        self.blocks.set_external(external);
                        return None;
                    }
                    break;
                };
                cost -= tx.entries[&seq].bodies;
                metadata -= tx.entries[&seq].metadata;
                // A held block stays when its event leaves, and counts for itself from then on.
                if self.blocks.holds(seq) {
                    cap = cap.saturating_sub(1);
                    let mut latest = self.pinned_exchange().into_iter();
                    cost += latest
                        .find(|e| tx.echo(&e.aliases).any(|(echo, _)| echo == seq))
                        .map_or(0, |e| e.user.len());
                }
                plan.push(seq);
            }
        }
        for seq in plan {
            #[cfg(test)]
            self.transcript
                .evictions
                .push((event["seq"].as_i64().unwrap(), seq));
            self.evict_transcript_seq(seq);
        }
        let external = self.external();
        let tx = &mut self.transcript;
        self.blocks.set_external(external + total);
        // The high water includes the replacement's reservation, not only
        // the smaller size left after formatting and cache trimming.
        tx.high[1] = tx.high[1].max(external + total + self.blocks.resident_bytes());
        tx.high[2] = tx.high[2].max(tx.metadata + meta);
        #[cfg(test)]
        {
            tx.reserved_text = rows;
        }
        Some(rows)
    }

    fn finish_event(&mut self, seq: i64, ordinal: i64, start: u64, reserved: usize) {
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
        debug_assert_eq!(
            bodies, reserved,
            "stored transcript text differs from reservation"
        );
        let metadata = metadata(view);
        let echo = echoed(view).map(str::to_owned);
        let tx = &mut self.transcript;
        tx.echoes.extend(echo.map(|input| (input, seq)));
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
        let external = self.external();
        self.blocks.set_external(external);
        let tx = &mut self.transcript;
        let used = [
            tx.entries.len() + extra,
            external + self.blocks.resident_bytes(),
            tx.metadata + auxiliary,
            self.blocks.part_count(),
        ];
        for (high, current) in tx.high.iter_mut().zip(used) {
            *high = (*high).max(current);
        }
    }

    pub(super) fn begin_event(&mut self, event: &Value) -> Option<(i64, i64, Option<Reading>)> {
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
            return Some((seq, self.transcript.tail, None));
        }
        self.transcript.tail += 1;
        let ordinal = self.transcript.tail;
        let reading = (self.body_scroll > 0 && self.transcript.h > 0)
            .then(|| self.reading())
            .flatten();
        Some((seq, ordinal, reading))
    }

    pub(super) fn store_live(
        &mut self,
        event: &Value,
        view: SeqView,
        rows: EventRows,
        ordinal: i64,
        reading: Option<Reading>,
    ) {
        self.store_event(event, view, rows, ordinal, Admission::Live(reading));
    }

    /// The only event-row insertion path. No formatting after reservation.
    fn store_event(
        &mut self,
        event: &Value,
        view: SeqView,
        mut rows: EventRows,
        ordinal: i64,
        admission: Admission,
    ) -> bool {
        let Some(seq) = event["seq"].as_i64() else {
            return false;
        };
        let live = matches!(admission, Admission::Live(_));
        let Some(reserved) = self.reserve_event(event, &view, &mut rows, admission) else {
            // A live event cannot take the last protected slot while the
            // user browses. Apply current facts and leave it seekable via E.
            if live && let Some(run) = self.run.as_mut() {
                run.folded.advance(seq, &view);
            }
            return false;
        };
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        let project = event["project_id"]
            .as_str()
            .filter(|p| !p.is_empty())
            .or(run.project_id.as_deref())
            .unwrap_or_default();
        let own_run = event["run_id"].as_str().filter(|id| !id.is_empty());
        let route = own_run.or(Some(&run.run_id));
        let payload = &event["payload"];
        let block = if view.kind == "plan.imported" {
            self.blocks.observe_plan(project, route, seq, payload);
            None
        } else {
            self.blocks
                .observe_event(project, route, own_run, seq, &view.kind, payload)
        };
        run.folded.insert_view(seq, view, live);
        let start = self.next_row;
        if let Some(line) = rows.pending {
            self.note_row(line);
        }
        if let Some(line) = rows.line {
            self.note_row(line);
            if let Some(row) = self.messages.last_mut() {
                row.block = block;
                row.summary_seq = rows.summary_seq;
            }
        }
        for (block, text) in rows.tasks {
            self.note_row(text);
            if let Some(row) = self.messages.last_mut() {
                row.block = Some(block);
            }
        }
        if let Some(text) = rows.outcome {
            self.note_row(text);
        }
        self.finish_event(seq, ordinal, start, reserved);
        true
    }

    #[cfg(test)]
    pub(super) fn history_page(&mut self, events: &[Value]) {
        self.merge_history(events, Admission::Unordered, 0);
    }

    fn merge_history(&mut self, events: &[Value], admission: Admission, first: i64) -> bool {
        // Consume the nearest rows first. A resize or scroll during the
        // read can leave less room than the advertised limit.
        for step in 0..events.len() {
            let i = if matches!(admission, Admission::Page { older: true, .. }) {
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
            let payload = &event["payload"];
            let own = self.own_text(payload);
            let rows = event_rows(seq, &view, payload, self.look.icons, own.is_some());
            if let Some(index) = own.filter(|_| view.kind == "public.message") {
                self.fold_user_public_message(index);
            }
            let start = self.next_row;
            if !self.store_event(event, view, rows, ordinal, admission) {
                return false;
            }
            if self.transcript.entries.keys().next_back() != Some(&seq) {
                // Insert before any notices attached to the following island.
                let pos = self
                    .transcript
                    .entries
                    .range(..seq)
                    .rev()
                    .find_map(|(_, e)| self.messages.iter().rposition(|r| e.rows.contains(&r.id)))
                    .map_or(0, |i| i + 1);
                self.messages[pos..].rotate_right((self.next_row - start) as usize);
            }
        }
        true
    }

    /// I1: neither window rows nor incoming entries are victims. I2:
    /// request at most cap - |window|, bounded by E, then check the 4 MiB
    /// ledger at admission. When all cap entries fit on screen, an explicit
    /// page gesture advances one end before the install, making room
    /// for one without removing the requested gap boundary. I3: in either direction take a visible
    /// gap first, then the nearest gap ahead, then the outer Run boundary.
    /// Repeated PageUp (PageDown) must visit all earlier (later) committed
    /// events in bounded steps. A gesture traverses resident rows or
    /// advances the seek by at least one Run event until reaching the end.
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
                    *right.0 <= v.last || v.bottom_gap == Some(*right.0)
                } else {
                    *left.0 >= v.first || v.top_gap == Some(*left.0)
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
        let protected = reading.map_or(0, |v| tx.entries.range(v.first..=v.last).count());
        let cap = self.capacity();
        if cap == 0 {
            return None;
        }
        let request = HistoryRead {
            run: run.run_id.clone(),
            h: if older && boundary <= tx.h {
                tx.h
            } else {
                tx.h.max(run.last)
            },
            boundary,
            limit: limit.min(100).min(cap.saturating_sub(protected).max(1)),
            ordinal: e.ordinal,
            older,
            gap: gap.is_some(),
        };
        if protected >= cap {
            // A gap can start at the very first resident or end at the
            // last. Keep the requested boundary as the scrolling anchor,
            // even if this means advancing the other end of a full screen.
            let first = *tx.entries.keys().next()?;
            let last = *tx.entries.keys().next_back()?;
            let evict_last = if request.gap && (first == boundary || last == boundary) {
                first == boundary
            } else {
                older
            };
            self.evict_transcript_seq(if evict_last { last } else { first });
        }
        Some(request)
    }

    pub(in crate::tui) fn install_history(&mut self, mut doc: Value, query: &HistoryRead) {
        let more = doc["next_cursor"].is_string();
        let Some(events) = doc["items"].as_array_mut() else {
            return;
        };
        let mut reading = self.reading();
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
        let Some(lo) = events.first().and_then(|e| e["seq"].as_i64()) else {
            if older
                && !query.gap
                && !more
                && self.transcript.entries.keys().next() == Some(&query.boundary)
            {
                self.transcript.older = false;
            }
            return;
        };
        let hi = events.last().and_then(|e| e["seq"].as_i64()).unwrap_or(lo);
        // A gesture can reverse, or a live tail turn an outer request
        // into a gap, while E is in flight. For PageUp into a straddled
        // gap, anchor the row below it so the next gesture cannot jump
        // across the rest of a multi-screen reply.
        let toward_older = self.transcript.demand.unwrap_or(older);
        if toward_older
            && let Some(view) = &mut reading
            && view.first < lo
            && hi < view.last
            && let Some((_, edge)) = self.transcript.entries.range(hi..).next()
            && let Some(pane) = self.history_layout()
            && let Some((i, rows)) = pane
                .reveal
                .owners
                .events()
                .find(|(i, _)| edge.rows.contains(&self.messages[*i].id))
        {
            view.row = self.messages[i].id;
            view.distance = pane.doc_len - rows.start;
        }
        let admission = Admission::Page {
            window: reading,
            incoming: (lo, hi),
            // If the reader crossed an outstanding gap, its other end
            // is now nearest. Inside the window use the gesture direction.
            older: reading.map_or(older, |v| hi < v.first || (lo <= v.last && older)),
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
            tx.echoes.len(),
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
            tx.echoes.len(),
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

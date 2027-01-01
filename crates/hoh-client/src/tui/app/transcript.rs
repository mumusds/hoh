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
    /// The descriptors it was admitted with ([`slots`]).
    slots: usize,
    touched: u64,
}

/// What a reservation makes room for.
#[derive(Clone, Copy, Default)]
struct Room {
    bodies: usize,
    metadata: usize,
    slots: usize,
}

/// One end of a hole in the stream: a Run event and its ordinal.
#[derive(Clone, Copy, Debug)]
struct Edge {
    seq: i64,
    ordinal: i64,
}

/// The selected block over a renewed attachment, until it is selected again, is known to be gone, the user selects
/// another, or another Run is attached (T04PRE-R-100, R-101, R-105).
#[derive(Debug, Clone, PartialEq)]
pub(in crate::tui) struct Bookmark {
    pub(in crate::tui) run: String,
    pub(in crate::tui) anchor: Anchor,
    /// The byte its body window started from: the offset of `anchor` counts from there.
    base: u64,
    /// The newest version of the block that this client has seen, whether or not its event is still in the window.
    pub(in crate::tui) version: u64,
    expanded: bool,
}

/// What the answer to the exact read of the bookmark's event says (T04PRE-R-103).
enum Found<'a> {
    Block(&'a Value),
    /// The host has no event there, or it is another block's.
    NotThere,
    NoAnswer,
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
    /// Asked at the end of the pane ([`App::tail_query`]), not by a step of the reader.
    tail: bool,
}

/// The first visible event row and its distance to the document tail.
/// The protected seq range includes partially visible events at both ends.
#[derive(Clone, Copy, Debug)]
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
    /// The tail read at the end of the pane, in its order: what is older makes room, so that no hole is left behind.
    Tail {
        before: i64,
    },
    /// A block the user opened needs bytes: what is farthest from the place they read leaves, the oldest at the end of
    /// the pane, but not the event `keep` whose row the block is opened under.
    Open {
        window: Option<Reading>,
        keep: Option<i64>,
    },
    Unordered,
}

/// The events and the settled texts without one (their exchanges) that leave for a reservation.
type Leaving = (Vec<i64>, Vec<usize>);

/// What a refused reservation for an opened block saw: the block, the bytes, the place read, the page last drawn, the
/// list's version and the window's.
type Refused = (
    String,
    usize,
    usize,
    (usize, usize, usize),
    (u64, u64),
    (u64, usize),
);

/// What had a row on the screen when the user opened the block `id`: the first and the last event, and the exchanges of
/// the settled texts. The lines of the opened block push rows off before anything is painted (T07S5B-R-520).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Opening {
    id: String,
    events: Option<(i64, i64)>,
    texts: Vec<String>,
}

/// What a renewed attachment brings back with the bookmark's block, unless the reader moves first (M2, T04PRE-R-451).
#[derive(Debug)]
struct Returning {
    id: String,
    opening: Option<Opening>,
    /// Its first row was on the screen at the end of the pane (V8).
    seen: bool,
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
    slots: usize,
    pub(super) synced: Option<i64>,
    pub(super) h: i64,
    pub(super) older: bool,
    pub(super) demand: Option<bool>,
    pub(super) bookmark: Option<Bookmark>,
    /// The bookmark's event was asked for in this attachment, and no fact of its block came since.
    asked: bool,
    /// The reader paged up and has not come back to the end of the pane.
    pub(super) away: bool,
    /// The pane went to its end by itself: a step of the reader still in flight reads for the tail now.
    pub(super) jumped: bool,
    /// The one place of the window whose event cannot be stored: it is no hole.
    passed: Option<Edge>,
    /// The newest event when a read of the tail failed: it is asked again when a newer one came.
    tail_failed: Option<i64>,
    /// The reservation for the opened block found nothing that could leave: it is tried again when this changed.
    pub(super) refused: Option<Refused>,
    /// Kept until the opened block has its body or the reader goes elsewhere. A refusal does not end it: the block is
    /// tried again when something changed, and painting it is such a change (T07S5B-R-540).
    pub(super) opening: Option<Opening>,
    /// The opening of the bookmark's block, until that is back: a step of the reader ends both ([`App::end_opening`]).
    returning: Option<Returning>,
    /// The rows before this one were written with the window: its notice is no new row.
    pub(super) installed: u64,
    /// What was read when a fullscreen block covered the pane, while it does ([`App::full_block`]).
    beneath: Option<Reading>,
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
            returning: self.returning.take(),
            high: self.high,
            ..Self::default()
        };
    }

    /// The transcript of another Run, or of the same one `again`: a waiting bookmark and its opening stay then.
    pub(super) fn attach(&mut self, again: bool) {
        let old = std::mem::take(self);
        if again {
            (self.bookmark, self.returning) = (old.bookmark, old.returning);
        }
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

    /// The place before `seq` in the window: `left`, or the one after it whose event cannot be stored.
    fn after(&self, left: Edge, seq: i64) -> Edge {
        let passed = self.passed.filter(|p| left.seq < p.seq && p.seq < seq);
        passed.unwrap_or(left)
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
            Admission::Open { window, .. } => (window, window.map(|v| (v.first, v.last)), false),
            Admission::Tail { .. } | Admission::Unordered => (None, None, false),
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
            if let Admission::Tail { before } = admission {
                return ends.next().filter(|s| *s < before);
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

/// The descriptors an event takes: one for each block it brings, one for its rows when it brings none.
fn slots(event: &Value) -> usize {
    let (kind, payload) = (
        event["kind"].as_str().unwrap_or_default(),
        &event["payload"],
    );
    let blocks = crate::block_kinds::blocks_of("", 0, kind, payload);
    let ids: BTreeSet<_> = blocks.into_iter().map(|(_, id)| id).collect();
    ids.len().max(1)
}

impl Bookmark {
    /// The one judge of that answer, before anything of it is taken in.
    fn found<'a>(&self, answer: &'a Result<Value, crate::client::Failure>) -> Found<'a> {
        let page = match answer {
            Ok(page) => page,
            Err(e) if e.status == Some(404) => return Found::NotThere,
            Err(_) => return Found::NoAnswer,
        };
        let oversize = page.get("oversize");
        let event = match page["items"].as_array().map(Vec::as_slice) {
            _ if page.get("next_cursor") != Some(&Value::Null) => return Found::NoAnswer,
            _ if oversize.is_some_and(|value| !value.is_boolean()) => return Found::NoAnswer,
            Some([]) => return Found::NotThere,
            Some([event]) => event,
            _ => return Found::NoAnswer,
        };
        let text = |key: &str| event[key].as_str().unwrap_or_default();
        let (kind, payload) = (text("kind"), &event["payload"]);
        if event["seq"].as_u64() != Some(self.version)
            || text("run_id") != self.run
            || text("project_id").is_empty()
            || text("event_id").is_empty()
            || kind.is_empty()
            || !payload.is_object()
        {
            return Found::NoAnswer;
        }
        let blocks =
            crate::block_kinds::blocks_of(text("project_id"), self.version as i64, kind, payload);
        if blocks.iter().any(|(_, id)| *id == self.anchor.block_id) {
            Found::Block(event)
        } else {
            Found::NotThere
        }
    }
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
        if let Some((anchor, base)) = self.blocks.place()
            && let Some(version) = self.blocks.version(&anchor.block_id)
        {
            self.transcript.bookmark = Some(Bookmark {
                run: run.run_id.clone(),
                base,
                version,
                expanded: self.blocks.is_expanded(&anchor.block_id),
                anchor: anchor.clone(),
            });
            let id = anchor.block_id;
            let opening = self.transcript.opening.clone();
            self.transcript.returning = Some(Returning {
                opening: opening.filter(|open| open.id == id && !self.blocks.has_body(&id)),
                seen: self.shown_at_end(&id),
                id,
            });
        }
    }

    /// The first row of the block `id` was painted last at the end of the list.
    fn shown_at_end(&self, id: &str) -> bool {
        let painted = self.painted.borrow();
        self.body_scroll == 0 && painted.at_end && painted.above(id).is_some()
    }

    /// The bookmark's block is selected again, and what its opening protects goes on. `placed`: its row is at the end of
    /// the pane again when it was and no step came since. What the reader had seen and did stands.
    fn bring_back(&mut self, mark: &Bookmark, placed: bool) {
        self.blocks.restore(&mark.anchor, mark.base, mark.expanded);
        let id = &mark.anchor.block_id;
        let back = self.transcript.returning.take();
        let Some(back) = back.filter(|b| b.id == *id) else {
            return;
        };
        self.transcript.opening = back.opening;
        if back.seen && placed {
            self.block_at_end(id);
        }
    }

    /// What the readers saw is taken: in each round where the bookmark is judged ([`Self::bookmark_ends`]), and before
    /// the reader of a renewed attachment starts. The note holds the bookmark's block, the selected one (the bookmark of
    /// a window that the link reads again by itself, before the App knows of it, T04PRE-R-200), and the one whose text
    /// was read back.
    pub(in crate::tui) fn take_note(&mut self, note: &crate::client::Note) {
        let known = |id: &String| (id.clone(), self.blocks.version(id).unwrap_or(0) as i64);
        let selected = self.blocks.anchor().map(|anchor| &anchor.block_id);
        let read_back = self
            .transcript_preview
            .iter()
            .flat_map(|(_, row)| &row.block);
        let mark = self.transcript.bookmark.iter();
        let mark = mark.map(|mark| (mark.anchor.block_id.clone(), mark.version as i64));
        let held = read_back.chain(selected).map(known).chain(mark);
        let seen = note.hold(self.attached_run_id().unwrap_or_default(), held);
        self.received(seen.into_iter());
    }

    /// The `versions` of blocks that came by the stream, before anything of them is admitted or refused, or that the
    /// readers saw (T04PRE-R-150). The bookmark waits for none older than the newest, and the view of an older one that
    /// was read back leaves.
    pub(super) fn received(&mut self, versions: impl Iterator<Item = (String, i64)>) {
        if self.transcript.bookmark.is_none() && self.transcript_preview.is_none() {
            return;
        }
        for (id, seq) in versions {
            let seq = u64::try_from(seq).unwrap_or_default();
            self.transcript_preview
                .take_if(|(shown, row)| row.block.as_ref() == Some(&id) && *shown < seq);
            if let Some(mark) = &mut self.transcript.bookmark
                && mark.anchor.block_id == id
                && mark.version < seq
            {
                mark.version = seq;
                self.transcript.asked = false;
            }
        }
    }

    /// The one place where the bookmark ends as back or gone (DC-T04-PRE Amendment 6): its block is known, or the answer
    /// to the exact read of `judged` says what it is, and the note, asked here, knows no newer version. Else it waits.
    /// What ended, and whether the block is known.
    fn bookmark_ends(
        &mut self,
        note: &crate::client::Note,
        judged: Option<&Bookmark>,
    ) -> Option<(Bookmark, bool)> {
        // What the user selected meanwhile stands.
        if self.blocks.anchor().is_some() {
            self.transcript.bookmark = None;
        }
        self.take_note(note);
        let (blocks, there) = (&self.blocks, self.transcript.h > 0);
        let known = |mark: &Bookmark| blocks.version(&mark.anchor.block_id) >= Some(mark.version);
        let ends = |mark: &mut Bookmark| there && (known(mark) || judged == Some(mark));
        let mark = self.transcript.bookmark.take_if(ends)?;
        let back = known(&mark);
        Some((mark, back))
    }

    /// The bookmark's block is known by the newest version seen: it is the same block, selected as it was (AC-012-04).
    /// True when that was done now.
    pub(in crate::tui) fn anchor_back(&mut self, note: &crate::client::Note) -> bool {
        let Some((mark, _)) = self.bookmark_ends(note, None) else {
            return false;
        };
        self.bring_back(&mark, true);
        true
    }

    /// The bookmark whose event is to be read: once in an attachment, and again when a fact of its block came.
    pub(in crate::tui) fn take_anchor(&mut self) -> Option<Bookmark> {
        let tx = &mut self.transcript;
        if tx.h == 0 || tx.bookmark.is_none() || std::mem::replace(&mut tx.asked, true) {
            return None;
        }
        tx.bookmark.clone()
    }

    /// The host's answer to the read of the event of `asked`. What is to be said of it when it is no block.
    pub(in crate::tui) fn anchor_read(
        &mut self,
        note: &crate::client::Note,
        asked: &Bookmark,
        answer: Result<Value, crate::client::Failure>,
    ) -> Option<crate::client::Failure> {
        let found = asked.found(&answer);
        let judged = (!matches!(found, Found::NoAnswer)).then_some(asked);
        match (self.bookmark_ends(note, judged), found) {
            (Some((mark, true)), _) => {
                self.bring_back(&mark, true);
                None
            }
            (Some((mark, false)), Found::Block(event)) => {
                self.read_back(&mark, event);
                None
            }
            (Some((mark, false)), _) => {
                if answer.is_ok() {
                    let id = &mark.anchor.block_id;
                    self.say(format!("锚点 {id} #{} 暂不可用", mark.version));
                }
                self.replace_anchor(&mark);
                answer.err()
            }
            // Another is selected, or a newer version was seen: that answer is about nothing any more.
            (None, _) if self.transcript.bookmark.as_ref() != Some(asked) => None,
            (None, _) => (self.transcript.h > 0).then(|| {
                let bad = || crate::client::Failure::unreachable("invalid Event page");
                answer.err().unwrap_or_else(bad)
            }),
        }
    }

    /// `event` is the newest version seen of the bookmark's block: it is taken in, and the block is selected again.
    fn read_back(&mut self, mark: &Bookmark, event: &Value) {
        let kind = event["kind"].as_str().unwrap_or_default();
        let project = event["project_id"].as_str().unwrap_or_default();
        let (run, seq, p) = (Some(&*mark.run), mark.version as i64, &event["payload"]);
        self.reserve_descriptors(slots(event) + 1);
        if kind == "plan.imported" {
            self.blocks.observe_plan(project, run, seq, p);
        } else {
            self.blocks.observe_event(project, run, run, seq, kind, p);
        }
        let known = self.blocks.version(&mark.anchor.block_id);
        debug_assert!(known >= Some(mark.version), "what was read back is known");
        self.bring_back(mark, false);
        // The anchored block is a separate view. Its seq is not an
        // adjacent transcript range and cannot increase the loaded count.
        // It is drawn only while no row of the block is ([`App::preview`]).
        let view = fold::view_of(event);
        let row = Row {
            summary_seq: None,
            breaks: Default::default(),
            id: self.next_row,
            text: format!("锚点 #{seq} {}", view.text),
            block: Some(mark.anchor.block_id.clone()),
        };
        self.transcript_preview = Some((mark.version, row));
        self.next_row += 1;
    }

    /// The bookmark's block cannot be brought back: its neighbour in the window is selected (AC-012-04).
    fn replace_anchor(&mut self, bookmark: &Bookmark) {
        self.transcript.returning = None;
        let own = self.own_texts();
        let window = self.transcript_blocks(&own).map(str::to_owned).collect();
        let (id, run) = (&bookmark.anchor.block_id, &bookmark.run);
        self.blocks.replace(id, run, bookmark.version, &window);
    }

    pub(super) fn evict_transcript_seq(&mut self, seq: i64) {
        self.evict_event(seq, &[]);
    }

    /// The event `seq` leaves. A settled text leaves with it, but not one of `stays`.
    fn evict_event(&mut self, seq: i64, stays: &[usize]) {
        self.hold_texts();
        let Some(entry) = self.transcript.entries.remove(&seq) else {
            return;
        };
        self.transcript.bodies = self.transcript.bodies.saturating_sub(entry.bodies);
        self.transcript.metadata = self.transcript.metadata.saturating_sub(entry.metadata);
        self.transcript.slots = self.transcript.slots.saturating_sub(entry.slots);
        let mut settled = None;
        if let Some(run) = self.run.as_mut() {
            let view = run.folded.seqs.remove(&seq);
            // A settled text leaves with its event, as every other user's does (ADR-041 decision 45).
            if let Some(input) = view.as_ref().and_then(echoed)
                && self.transcript.echoes.remove(&(input.to_owned(), seq))
            {
                settled = self
                    .exchange_index(input)
                    .filter(|i| self.without_echo(&self.exchanges[*i]));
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
        let mut gone = Vec::new();
        self.messages.retain(|row| {
            let stays = !entry.rows.contains(&row.id);
            if !stays {
                gone.extend(row.block.clone());
            }
            stays
        });
        match settled {
            // It is one without its event now: what keeps its block is asked again.
            Some(index) if stays.contains(&index) => self.hold_texts(),
            Some(index) => self.drop_settled(index),
            None => {}
        }
        self.forget_unseen(gone);
        self.account();
    }

    /// The blocks `ids` are forgotten, but none that another event's row or the Focus shows.
    pub(super) fn forget_unseen(&mut self, mut ids: Vec<String>) {
        ids.retain(|id| !self.seen_blocks().any(|seen| seen == id));
        self.blocks.forget(&ids);
    }

    /// The blocks the event rows of the window and the Focus show.
    fn seen_blocks(&self) -> impl Iterator<Item = &str> {
        let rows = self.messages.iter().filter_map(|row| row.block.as_deref());
        rows.chain(self.focus_blocks())
    }

    fn focus_blocks(&self) -> impl Iterator<Item = &str> {
        let view = self.focus_view.iter();
        let view = view.filter_map(|(_, view)| view.as_ref().ok());
        view.flat_map(|view| view.blocks.iter().map(|b| b.block_id.as_str()))
    }

    /// No event of the window is the echo of `exchange`'s text.
    pub(super) fn without_echo(&self, exchange: &Exchange) -> bool {
        self.transcript.echo(&exchange.aliases).next().is_none()
    }

    /// The body bytes held beside the blocks': the event rows' texts, and every text sent from this terminal where it
    /// is, in its exchange or in the row it settled into. The one number of the 4 MiB.
    pub(super) fn external(&self) -> usize {
        self.transcript.bodies + self.own_bytes()
    }

    fn own_bytes(&self) -> usize {
        self.exchanges.iter().map(Exchange::held).sum()
    }

    /// The blocks have what the texts leave of the 4 MiB.
    pub(super) fn account(&mut self) {
        self.blocks.set_external(self.external());
    }

    fn other_descriptors(&self) -> usize {
        let kept = self.blocks.kept_without(|id, seq| {
            self.transcript.has(seq) || self.focus_blocks().any(|shown| shown == id)
        });
        self.focus_blocks().count() + self.timeline_descriptors() + kept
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
        // Older rows are read: what is farthest from them makes the room, if that is enough (T04PRE-R-102).
        if let Some(reading) = self.reading().filter(|_| self.reads_history()) {
            let held = Room {
                slots: self.transcript.slots + incoming,
                ..Room::default()
            };
            let far = Admission::Open {
                window: Some(reading),
                keep: None,
            };
            if let Some(leaving) = self.plan(held, far, &[]) {
                self.evict(&leaving, &[]);
                self.reanchor(Some(reading));
            }
        }
        while self.transcript.slots + incoming > self.capacity() {
            let Some(s) = self.transcript.entries.keys().next().copied() else {
                break;
            };
            self.evict_transcript_seq(s);
        }
        self.clear_blocks(incoming);
    }

    /// What no event of the window, no Focus row and no selection shows any more leaves the list of blocks when
    /// `incoming` more need the room, so that nothing in it is ever dropped behind the transcript's back.
    fn clear_blocks(&mut self, incoming: usize) {
        if self.blocks.has_room(incoming) {
            return;
        }
        let shown: BTreeSet<_> = self.seen_blocks().map(str::to_owned).collect();
        self.blocks.forget_unless(&shown);
        debug_assert!(
            self.blocks.has_room(incoming),
            "the window leaves room for {incoming} blocks"
        );
    }

    fn capacity(&self) -> usize {
        self.transcript
            .cap
            .unwrap_or(MAX_CACHED_DESCRIPTORS)
            .saturating_sub(self.other_descriptors())
    }

    /// A known fullscreen block replaces the entire pane in frame_blocks.
    pub(super) fn covered(&self) -> bool {
        let id = self.blocks.fullscreen();
        id.is_some_and(|id| self.blocks.knows(id))
    }

    pub(super) fn history_layout(&self) -> Option<Laid> {
        let (single, width, height) = self.pane.get()?;
        // There are no transcript rows to locate: reading uses the place beneath the block, else its resident tail
        // fallback, and reanchor has nothing to move. Do not lay out the block twice per live event.
        if self.covered() {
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
        if let Some(place) = self.place_beneath() {
            return Some(place);
        }
        self.reading_in(self.history_layout().as_ref(), true)
    }

    pub(super) fn place_beneath(&self) -> Option<Reading> {
        self.transcript.beneath.filter(|_| self.covered())
    }

    pub(super) fn shows_list(&self) -> bool {
        self.view == View::Workspace && !self.timeline_active() && !self.covered()
    }

    /// The reader is away from the end of the pane, which a block may cover.
    pub(super) fn reads_history(&self) -> bool {
        self.body_scroll > 0 || self.place_beneath().is_some()
    }

    /// The selected block goes to fullscreen. What is read when it covers the pane stays the place read until the pane
    /// is seen again (FLK118-OBS). A reader at the end of the pane follows it.
    pub(super) fn full_block(&mut self) {
        let place = self.reads_history().then(|| self.reading()).flatten();
        self.blocks.full();
        self.transcript.beneath = place;
    }

    /// The pane is seen again when no block covers it any more: its rows are where they were.
    pub(super) fn uncover(&mut self) {
        if self.covered() {
            return;
        }
        if let Some(place) = self.transcript.beneath.take() {
            self.reanchor(Some(place));
            // What came after the place may have left: its rows then end the pane, and the reader is not at the end.
            self.transcript.away |= self.lacks_newest();
        }
        // The Focus is seen again: the page that came meanwhile settles its place (T04PRE-R-450).
        if let Some((query, edge)) = self.focus_wants.take() {
            self.place_focus(&query, &edge);
        }
    }

    /// The rows of the transcript from `next` on, that end the document.
    pub(super) fn rows_since(&self, owners: &viewport::Owners, next: u64) -> usize {
        let mut appended = 0;
        for (i, rows) in owners.events() {
            let new = self.messages[i].id >= next;
            appended = if new { appended + rows.len() } else { 0 };
        }
        appended
    }

    /// The newest rows of the list among those with a line from the document row `start` on.
    fn newest_from(&self, owners: &viewport::Owners, start: usize) -> Newest {
        let (event, other) = *owners.newest.get_or_init(|| {
            let rows = owners.events().filter(|(_, rows)| !rows.is_empty());
            let rows = rows.map(|(i, rows)| (self.messages[i].id, rows.end));
            let mut rows: BTreeMap<_, _> = rows.collect();
            let mut event = (0, 0);
            for (seq, entry) in &self.transcript.entries {
                let last = entry.rows.clone().filter_map(|id| rows.remove(&id)).last();
                event = last.map_or(event, |end| (*seq, end));
            }
            let other = rows.range(self.transcript.installed..).last();
            (event, other.map_or((0, 0), |(id, end)| (*id, *end)))
        });
        // A row above `start` counts as none.
        (
            event.0 * i64::from(event.1 > start),
            other.0 * u64::from(other.1 > start),
        )
    }

    /// The selected block whose first row the next frame at the end of the list keeps in its window (V8): the last one
    /// had it there, the reader has not gone to the end since, and the `keys` are in the list or no row came that they
    /// had not seen when they selected it.
    pub(super) fn kept_block(
        &self,
        painted: &Painted,
        keys: bool,
        owners: &viewport::Owners,
    ) -> Option<&str> {
        let ends = painted.at_end && !self.reader.gone && painted.size == self.drawn.get();
        let id = self.blocks.anchor()?.block_id.as_str();
        let there = ends && self.shows_list() && painted.above(id).is_some();
        let calm = || {
            let (now, seen) = (self.newest_from(owners, 0), self.reader.seen);
            now.0 <= seen.0 && now.1 <= seen.1
        };
        (there && (keys || calm())).then_some(id)
    }

    /// A frame was painted: what V9 names is decided on it until the next one.
    pub(super) fn note_painted(&self) {
        let frame = self.frame_body.borrow();
        let mut painted = self.painted.borrow_mut();
        self.blocks
            .painted
            .set(Some(frame.reveal.body.map(|b| b.0)));
        self.blocks.stepped.set(false);
        painted.receipts = self.blocks.receipts;
        painted.hidden = self.covered() && !self.timeline_active();
        painted.listed = self.shows_list();
        if !painted.listed || frame.reveal.room == 0 {
            return;
        }
        painted.at_end = self.body_scroll == 0;
        if frame.reveal.from_end == 0 {
            let start = frame.doc_len.saturating_sub(frame.reveal.room);
            let now = self.newest_from(&frame.reveal.owners, start);
            let old = painted.newest;
            painted.newest = (old.0.max(now.0), old.1.max(now.1));
        }
        painted.size = self.drawn.get();
        painted.doc = frame.doc_len;
        painted.list = frame.reveal.clone();
        painted.back = None;
    }

    /// The end of the pane shows the first row of the block `id`, as if it was painted there.
    pub(super) fn block_at_end(&mut self, id: &str) {
        let painted = self.painted.get_mut();
        *painted = Painted {
            listed: true,
            at_end: true,
            size: self.drawn.get(),
            newest: painted.newest,
            receipts: self.blocks.receipts,
            back: Some(id.to_owned()),
            ..Painted::default()
        };
    }

    /// The settled texts (their exchanges) with a row on the screen.
    fn texts_in(&self, pane: &Laid) -> Vec<usize> {
        let end = pane.doc_len.saturating_sub(pane.reveal.from_end);
        let start = end.saturating_sub(pane.reveal.room);
        let rows = pane.reveal.owners.events();
        let rows = rows.filter(|(_, rows)| rows.start < end && start < rows.end);
        let rows: BTreeSet<_> = rows.map(|(i, _)| self.messages[i].id).collect();
        let texts = self.exchanges.iter().enumerate();
        let texts = texts.filter(|(_, e)| rows.range(e.rows.clone()).next().is_some());
        texts.map(|(index, _)| index).collect()
    }

    /// Without `texts` a settled text is no place: only the lines of events are, and with none of them on the screen the
    /// window is the empty place between its neighbours (T07S5B-R-500).
    fn reading_in(&self, pane: Option<&Laid>, texts: bool) -> Option<Reading> {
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
        let Some(pane) = pane else {
            return Some(fallback);
        };
        let view = &pane.reveal;
        let end = pane.doc_len.saturating_sub(view.from_end);
        let start = end.saturating_sub(view.room);
        // Row ids follow insertion, not seq. Look up every task row of a
        // plan, and keep expansions associated with their owning event.
        let mut by_row: BTreeMap<_, _> = self
            .transcript
            .entries
            .iter()
            .filter(|(_, e)| !e.rows.is_empty())
            .map(|(&seq, e)| (e.rows.start, (seq, e.rows.end)))
            .collect();
        // A settled text sent from here has the row of its echo.
        let echoes = self.transcript.echoes.iter().filter(|_| texts);
        by_row.extend(echoes.filter_map(|(input, seq)| {
            let exchange = &self.exchanges[self.exchange_index(input)?];
            let rows = &exchange.rows;
            (!rows.is_empty()).then_some((rows.start, (*seq, rows.end)))
        }));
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
            if row >= until || !texts && rows.is_empty() {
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
        // At the end of the pane the events after the last row are seen: the echo that the latest text draws.
        let until = if view.from_end == 0 && after.is_none() {
            tail
        } else {
            last.or(after).map_or(seq, |v| v.0)
        };
        let next = after.map_or(tail + 1, |v| v.0);
        let (first, last) = if texts || first.is_some() {
            (seq, until)
        } else {
            (next, next - 1)
        };
        Some(Reading {
            first,
            last,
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
        let room = Room {
            bodies: total,
            metadata: meta,
            slots: slots(event),
        };
        let _evicted = self.make_room(room, admission)?;
        self.clear_blocks(room.slots);
        #[cfg(test)]
        {
            let seq = event["seq"].as_i64().unwrap();
            let evictions = _evicted.into_iter().map(|victim| (seq, victim));
            self.transcript.evictions.extend(evictions);
            self.transcript.reserved_text = rows;
        }
        Some(rows)
    }

    /// The window gives way before a text sent from this terminal comes in.
    pub(super) fn reserve_text(&mut self, bytes: usize) {
        let room = Room {
            bodies: bytes,
            ..Room::default()
        };
        let made = self.make_room(room, Admission::Live(None));
        debug_assert!(made.is_some(), "no room for a sent text of {bytes} bytes");
    }

    /// The reader went elsewhere: the screen the block was opened on counts no more, nor does the refusal given for it.
    /// It ends in the action that moves, not at the next poll: one read of the terminal can hold the way there and back
    /// (T07S5B-R-560). What the host sends, a paint or a new size never comes here (T07S5B-R-540).
    pub(super) fn end_opening(&mut self) {
        self.transcript.opening = None;
        self.transcript.returning = None;
        self.transcript.refused = None;
    }

    /// The reader selects the block `id`.
    pub(super) fn select_block(&mut self, id: &str) {
        let before = self.blocks.anchored();
        self.blocks.select(id);
        self.reader = Reader {
            seen: self.painted.get_mut().newest,
            gone: false,
        };
        if self.blocks.anchored() != before {
            self.end_opening();
        }
    }

    /// Enter on the selected block: what is on the screen now stays while its body is waited for. Enter again on the
    /// block that waits: its own lines pushed rows off already, so the first look counts (T07S5B-R-542).
    pub(super) fn open_block(&mut self) {
        let again = self.transcript.opening.as_ref().is_some_and(|o| {
            self.blocks.is_expanded(&o.id) && self.blocks.anchored().as_ref() == Some(&o.id)
        });
        if again {
            self.blocks.open();
            return;
        }
        let pane = self.history_layout();
        let events = pane.as_ref().and_then(|pane| {
            let window = self.reading_in(Some(pane), false)?;
            (window.first <= window.last).then_some((window.first, window.last))
        });
        let texts = pane.map_or_else(Vec::new, |pane| self.texts_in(&pane));
        let texts = texts.iter().map(|index| self.exchanges[*index].id.clone());
        let texts = texts.collect();
        self.blocks.open();
        let id = self.blocks.anchored();
        self.transcript.opening = id.map(|id| Opening { id, events, texts });
    }

    /// The block the user opened lacks room, and nothing in the list of blocks gives way for it any more:
    /// the one reservation makes it, and the read starts in the same step (T07S5B-R-400, ADR-041 decision 45). Refused,
    /// it takes nothing and is not tried again before something changed.
    pub(super) fn room_for_open(&mut self) -> bool {
        let anchored = self.blocks.anchored();
        let asks = self.blocks.asks();
        let blocks = &self.blocks;
        let waits = |o: &Opening| {
            anchored.as_ref() == Some(&o.id) && (asks.is_some() || blocks.reading(&o.id))
        };
        self.transcript.opening = self.transcript.opening.take().filter(waits);
        let Some((id, missing)) = asks else {
            return false;
        };
        let tx = &self.transcript;
        let frame = self.frame_body.borrow();
        let shown = (frame.doc_len, frame.reveal.from_end, frame.reveal.room);
        drop(frame);
        let asked = (
            id,
            missing,
            self.body_scroll,
            shown,
            self.blocks.layout_version(),
            (tx.clock, tx.entries.len()),
        );
        if tx.refused.as_ref() == Some(&asked) {
            return false;
        }
        let made = self.give_way(&asked.0, missing);
        if made {
            self.blocks.read_now(&asked.0);
        }
        self.transcript.refused = (!made).then_some(asked);
        made
    }

    /// `missing` bytes leave the window for the opened block `id`, or nothing does.
    fn give_way(&mut self, id: &str, missing: usize) -> bool {
        let pane = self.history_layout();
        let reading = self.reading_in(pane.as_ref(), true);
        // What stays is what has a row on the screen: events by their own rows, and settled texts, whose echoes may be
        // far older and leave without them (T07S5B-R-450).
        let window = self.reading_in(pane.as_ref(), false);
        let mut stays = pane.map_or_else(Vec::new, |pane| self.texts_in(&pane));
        // A text sent from here is not drawn from its event: the opened block may be one.
        let mut settled = self.exchanges.iter();
        let own = settled.position(|e| !e.rows.is_empty() && self.known_block(e) == Some(id));
        stays.extend(own);
        // What the lines of the opened block pushed off since the user opened it stays too (T07S5B-R-520).
        let opening = self.transcript.opening.as_ref();
        let opening = opening.filter(|_| !self.covered());
        if let Some(opening) = opening {
            let texts = self.exchanges.iter().enumerate();
            let texts = texts.filter(|(_, e)| opening.texts.contains(&e.id));
            stays.extend(texts.map(|(index, _)| index));
        }
        let events = opening.and_then(|opening| opening.events);
        let window = if self.covered() {
            // Of what was read under a fullscreen block one event stays: the page keys go on from it (T04PRE-R-452).
            self.place_beneath().map(|place| Reading {
                last: place.first,
                ..place
            })
        } else {
            window.map(|now| match events {
                Some((first, last)) => Reading {
                    first: first.min(now.first),
                    last: last.max(now.last),
                    ..now
                },
                None => now,
            })
        };
        let keep = (own.is_none() && self.pinned_block() != Some(id))
            .then(|| self.blocks.version(id))
            .flatten()
            .and_then(|seq| i64::try_from(seq).ok());
        let held = Room {
            bodies: MAX_CACHED_BODY_BYTES + missing,
            metadata: 0,
            slots: self.transcript.slots,
        };
        let Some(leaving) = self.plan(held, Admission::Open { window, keep }, &stays) else {
            return false;
        };
        self.evict(&leaving, &stays);
        if self.body_scroll > 0 {
            self.reanchor(reading);
        }
        true
    }

    /// The one reservation: evict until `incoming` fits beside everything that is held. The events evicted, or `None`
    /// and none evicted when what `admission` may take is not enough.
    fn make_room(&mut self, incoming: Room, admission: Admission) -> Option<Vec<i64>> {
        self.hold_texts();
        let own = self.own_bytes();
        // Cold block bodies yield before transcript rows. The block cache
        // keeps the descriptor even when the anchor's own body cannot fit.
        let external = self.external();
        self.blocks.set_external(external + incoming.bodies);
        if own + incoming.bodies + self.blocks.resident_bytes() > MAX_CACHED_BODY_BYTES {
            self.blocks.yield_bodies();
        }
        let tx = &self.transcript;
        let held = Room {
            bodies: external + incoming.bodies + self.blocks.resident_bytes(),
            metadata: tx.metadata + incoming.metadata,
            slots: tx.slots + incoming.slots,
        };
        let Some(leaving) = self.plan(held, admission, &[]) else {
            self.blocks.set_external(external);
            return None;
        };
        self.evict(&leaving, &[]);
        let external = self.external() + incoming.bodies;
        self.blocks.set_external(external);
        // The high water includes the replacement's reservation, not only
        // the smaller size left after formatting and cache trimming.
        let tx = &mut self.transcript;
        tx.high[1] = tx.high[1].max(external + self.blocks.resident_bytes());
        tx.high[2] = tx.high[2].max(tx.metadata + incoming.metadata);
        Some(leaving.0)
    }

    fn evict(&mut self, (events, texts): &Leaving, stays: &[usize]) {
        for index in texts {
            self.drop_settled(*index);
        }
        self.hold_texts();
        for seq in events {
            self.evict_event(*seq, stays);
        }
        self.account();
    }

    /// What of the victims of `admission` leaves until `held` is inside the bounds, or `None` when all of them are not
    /// enough. A large row may need several victims. Plan the entire reservation first so that a refused row never
    /// consumes part of the cache. The settled texts `stays` keep their rows whatever leaves.
    fn plan(&self, held: Room, admission: Admission, stays: &[usize]) -> Option<Leaving> {
        let tx = &self.transcript;
        let mut cap = self.capacity();
        let (mut slots, mut cost, mut metadata) = (held.slots, held.bodies, held.metadata);
        let (mut plan, mut texts) = (Vec::new(), Vec::new());
        if slots <= cap && cost <= MAX_CACHED_BODY_BYTES && metadata <= METADATA {
            return Some((plan, texts));
        }
        let follows = matches!(admission, Admission::Live(None) | Admission::Unordered);
        // The event `keep` stays, whatever leaves for an opened block. So does the last one of the
        // window: the next page is read from there.
        let (opening, keep, least) = match admission {
            Admission::Open { keep, .. } => (true, keep, 1),
            _ => (false, None, 0),
        };
        let at_the_end = follows
            || matches!(admission, Admission::Tail { .. })
            || opening && self.body_scroll == 0;
        // At the end of the pane a hole behind it would be read again at once: only what is older leaves there.
        let ends = opening && self.at_the_end();
        let choices = tx.victims(admission);
        let choices = choices.take_while(|seq| !ends || Some(*seq) != keep);
        let choices = choices.filter(|seq| Some(*seq) != keep);
        let leaving = tx.entries.len().saturating_sub(least);
        let mut choices = choices.take(leaving).peekable();
        let mut beside = None;
        // A settled text without an echo here has no event to leave with. It leaves in its place among them, and after
        // all of them while older rows are read.
        let newest = tx.entries.keys().next_back();
        let alone = self.exchanges.iter().enumerate();
        let mut alone: Vec<_> = alone
            .filter(|(index, e)| {
                (at_the_end || opening)
                    && !e.rows.is_empty()
                    && !stays.contains(index)
                    && self.without_echo(e)
            })
            .collect();
        let shown = |id: &str| self.focus_blocks().any(|shown| shown == id);
        while slots > cap || cost > MAX_CACHED_BODY_BYTES || metadata > METADATA {
            // The place of the event that would leave next. The newest one is the last to leave.
            let place = match choices.peek() {
                None => u64::MAX,
                Some(_) if !at_the_end => 0,
                next if next == newest => u64::MAX,
                Some(seq) => tx.entries[seq].rows.start,
            };
            // Beside its bytes it gives the place its block has without an event, when that is known.
            let gives = |exchange: &Exchange| {
                cost > MAX_CACHED_BODY_BYTES || slots > cap && self.known_block(exchange).is_some()
            };
            let first = alone
                .iter()
                .position(|(_, e)| e.rows.start < place && gives(e));
            if let Some((index, exchange)) = first.map(|at| alone.remove(at)) {
                cost -= exchange.row_bytes;
                let selected = self.blocks.anchored();
                let block = self.known_block(exchange);
                let freed = block.filter(|id| !shown(id) && selected.as_deref() != Some(id));
                cap += usize::from(freed.is_some());
                texts.push(index);
                continue;
            }
            let Some(seq) = choices.next() else {
                // The echo of a text that nobody sees can stay, between events on the screen most of all: without it
                // there would be a hole. The text leaves alone and the row of the echo shows it (T07S5B-R-500).
                let beside = beside.get_or_insert_with(|| {
                    let texts = self.exchanges.iter().enumerate();
                    let texts = texts.filter(|(index, e)| {
                        let mut echoes = tx.echo(&e.aliases);
                        opening
                            && !e.rows.is_empty()
                            && !stays.contains(index)
                            && echoes.any(|(echo, _)| !plan.contains(&echo))
                    });
                    texts.collect::<Vec<_>>().into_iter()
                });
                if let Some((index, exchange)) = beside.next() {
                    cost -= exchange.row_bytes;
                    texts.push(index);
                    continue;
                }
                if !follows || cost > MAX_CACHED_BODY_BYTES || slots > cap {
                    return None;
                }
                break;
            };
            let entry = &tx.entries[&seq];
            plan.push(seq);
            cost = cost.saturating_sub(entry.bodies + self.leaves_with(seq, &plan, stays));
            metadata = metadata.saturating_sub(entry.metadata);
            slots -= entry.slots;
            // A kept block stays when its event leaves, and counts for itself from then on.
            cap = cap.saturating_sub(self.blocks.kept_at(seq, shown));
        }
        Some((plan, texts))
    }

    /// The bytes of the settled text that leaves with the event `seq`, the last echo of it that is not in `plan`; none
    /// of a text that `stays`.
    fn leaves_with(&self, seq: i64, plan: &[i64], stays: &[usize]) -> usize {
        let run = self.run.as_ref();
        let view = run.and_then(|run| run.folded.seqs.get(&seq));
        let index = view
            .and_then(echoed)
            .and_then(|input| self.exchange_index(input))
            .filter(|index| !stays.contains(index));
        index.map_or(0, |index| {
            let exchange = &self.exchanges[index];
            let mut echoes = self.transcript.echo(&exchange.aliases);
            let last = echoes.all(|(echo, _)| plan.contains(&echo));
            if last { exchange.row_bytes } else { 0 }
        })
    }

    fn finish_event(&mut self, seq: i64, ordinal: i64, start: u64, reserved: usize, slots: usize) {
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
                slots,
                touched: tx.clock,
            },
        );
        tx.bodies += bodies;
        tx.metadata += metadata;
        tx.slots += slots;
        self.account();
        // One moment's numbers: a kept block counts by its event from here on.
        let extra = self.other_descriptors();
        let auxiliary = self.auxiliary_metadata();
        let external = self.external();
        let tx = &mut self.transcript;
        let used = [
            tx.slots + extra,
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
        let reading = (self.reads_history() && self.transcript.h > 0)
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

    /// The echo of a text sent from this terminal that the reader's window refused is as one whose event left it
    /// (ADR-041 decision 45): its block is known while the text is the latest one, or while the 202 of a submission
    /// may still name it. It takes the place of an event the reader does not see; without one, the read of the tail
    /// brings it.
    fn keep_refused(&mut self, event: &Value, view: &SeqView) {
        let Some(input) = echoed(view) else { return };
        let seq = event["seq"].as_i64().unwrap_or_default();
        let latest = self.pinned_exchange();
        if !latest.is_some_and(|e| e.aliases.iter().any(|id| id == input))
            && !self
                .pending()
                .is_some_and(|at| self.submissions[at].after < seq)
        {
            return;
        }
        while self.transcript.slots + 1 > self.capacity() {
            let Some(seen) = self.reading() else { return };
            let seqs = &self.transcript.entries;
            let ends = [seqs.last_key_value(), seqs.first_key_value()];
            let mut ends = ends
                .map(|end| end.map(|(seq, _)| *seq))
                .into_iter()
                .flatten();
            let Some(victim) = ends.find(|seq| *seq < seen.first || *seq > seen.last) else {
                return;
            };
            self.evict_transcript_seq(victim);
        }
        self.clear_blocks(1);
        let id = hoh_core::ids::child_id(input, "public");
        self.blocks.keep(id);
        let run = event["run_id"].as_str().filter(|id| !id.is_empty());
        let project = event["project_id"].as_str().unwrap_or_default();
        let route = run.or(self.attached_run_id()).map(str::to_owned);
        self.blocks.observe_event(
            project,
            route.as_deref(),
            run,
            seq,
            &view.kind,
            &event["payload"],
        );
        self.account();
    }

    /// The blocks of a resident event read again after a reconnect come back to the list a reset emptied.
    pub(super) fn room_for_replay(&mut self, event: &Value) {
        let kind = event["kind"].as_str().unwrap_or_default();
        let blocks = crate::block_kinds::blocks_of(
            event["project_id"].as_str().unwrap_or_default(),
            event["seq"].as_i64().unwrap_or_default(),
            kind,
            &event["payload"],
        );
        let unknown = blocks.iter().filter(|(_, id)| !self.blocks.knows(id));
        self.clear_blocks(unknown.count());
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
                self.keep_refused(event, &view);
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
        self.finish_event(seq, ordinal, start, reserved, slots(event));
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
            let admission = match admission {
                Admission::Tail { .. } => Admission::Tail { before: seq },
                other => other,
            };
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
        match self.transcript.demand.take() {
            Some(older) => self.page_query(older),
            None => self.tail_query(),
        }
    }

    /// The end of the pane shows the newest events without a hole (ADR-041 decision 45): while something is missing
    /// there, whatever kept it out and however the pane came to its end, it is read from the first hole on, one read
    /// after the other.
    fn tail_query(&mut self) -> Option<HistoryRead> {
        if !self.at_the_end() {
            // The reader decides what is loaded. The next coming to the end asks again.
            self.transcript.tail_failed = None;
            return None;
        }
        let run = self.run.as_ref()?;
        let tx = &self.transcript;
        if tx.tail_failed.is_some_and(|newest| run.last <= newest) || self.pages.waits() {
            return None;
        }
        let (from, until) = self.hole()?;
        let missing = until.unwrap_or(tx.tail + 1) - from.ordinal - 1;
        Some(HistoryRead {
            run: run.run_id.clone(),
            h: tx.h.max(run.last),
            boundary: from.seq,
            older: false,
            limit: (missing.clamp(1, 100) as usize).min(self.capacity().max(1)),
            ordinal: from.ordinal,
            gap: until.is_some(),
            tail: true,
        })
    }

    /// The pane shows the end of the transcript and stays there.
    fn at_the_end(&self) -> bool {
        self.transcript.h > 0
            && self.body_scroll == 0
            && !self.transcript.away
            && !self.timeline_active()
            && !self.covered()
    }

    /// The one way to the end of the pane: what the reader kept out there is read ([`Self::tail_query`]).
    pub(super) fn go_to_end(&mut self) {
        if self.transcript.away || self.body_scroll > 0 {
            // The reader comes back: what a read did not bring is asked for again.
            self.transcript.tail_failed = None;
        }
        self.body_scroll = 0;
        self.scroll_doc = 0;
        self.transcript.beneath = None;
        self.transcript.away = false;
        self.transcript.jumped = true;
        self.transcript.demand = None;
    }

    /// The reader's own way to the end of the pane.
    pub(super) fn return_to_end(&mut self) {
        let there = (self.body_scroll, self.scroll_doc) == (0, 0);
        if there && !self.transcript.away && self.transcript.beneath.is_none() {
            // Nothing that a window hangs on changes: no layout is needed to know that it stays.
            return self.go_to_end();
        }
        self.step(Self::go_to_end);
    }

    /// The same by End, which leaves the window that was kept over the end as well, or by a text that is `sent`: that is
    /// a way to the end where nothing moves too (VR2).
    pub(super) fn leave_for_end(&mut self, sent: bool) {
        self.step(|app| {
            app.go_to_end();
            app.scroll_doc = app.tail_doc();
            app.reader.gone = true;
        });
        self.reader.gone |= sent;
    }

    /// The newest event is not in the window.
    pub(super) fn lacks_newest(&self) -> bool {
        let newest = self.run.as_ref().map_or(0, |run| run.last);
        self.stored_tail().is_some_and(|tail| tail.seq < newest)
    }

    /// The first hole of the window, or what is missing after it: the place before it and the ordinal of the one after.
    fn hole(&self) -> Option<(Edge, Option<i64>)> {
        let tx = &self.transcript;
        let gaps = tx.has_gap();
        let mut from: Option<Edge> = None;
        for (&seq, entry) in tx.entries.iter().filter(|_| gaps) {
            let ordinal = entry.ordinal;
            if let Some(left) = from.map(|left| tx.after(left, seq))
                && ordinal > left.ordinal + 1
            {
                return Some((left, Some(ordinal)));
            }
            from = Some(Edge { seq, ordinal });
        }
        self.lacks_newest()
            .then(|| self.stored_tail())
            .flatten()
            .map(|tail| (tail, None))
    }

    /// The end of what the window has of the stream.
    fn stored_tail(&self) -> Option<Edge> {
        let tx = &self.transcript;
        let last = tx.entries.last_key_value().map(|(&seq, entry)| Edge {
            seq,
            ordinal: entry.ordinal,
        });
        last.map(|last| tx.after(last, i64::MAX)).or(tx.passed)
    }

    /// A read towards the tail failed. The failure is said; a newer event or the next coming to the end asks again.
    pub(in crate::tui) fn tail_failed(&mut self) {
        self.transcript.tail_failed = self.run.as_ref().map(|run| run.last);
    }

    fn install_tail(&mut self, events: &[Value], query: &HistoryRead) {
        let first = query.ordinal + 1;
        self.merge_history(events, Admission::Tail { before: 0 }, first);
        let seqs = events.iter().filter_map(|event| event["seq"].as_i64());
        let missing = seqs.enumerate().find(|(_, seq)| !self.transcript.has(*seq));
        let mut later = self.transcript.entries.range(query.boundary + 1..);
        let passed = match (missing, later.next()) {
            // What came after it fills the window: the window starts there.
            (Some((_, seq)), Some((stored, _))) if seq < *stored => {
                self.start_after(seq);
                None
            }
            (Some((n, seq)), _) => Some(Edge {
                seq,
                ordinal: first + n as i64,
            }),
            (None, _) if !events.is_empty() => None,
            // The host has nothing there.
            (None, Some((stored, entry))) => Some(Edge {
                seq: stored - 1,
                ordinal: entry.ordinal - 1,
            }),
            (None, None) => Some(Edge {
                seq: query.h,
                ordinal: self.transcript.tail,
            }),
        };
        if let Some(edge) = passed {
            self.pass(edge);
        }
    }

    /// No event before `seq` stays in the window.
    fn start_after(&mut self, seq: i64) {
        while let Some((&first, _)) = self.transcript.entries.first_key_value()
            && first < seq
        {
            self.evict_transcript_seq(first);
        }
    }

    /// What is at `edge` cannot be stored. The window has at most one such place: it starts after the older of two, so
    /// the reads of the tail end.
    fn pass(&mut self, edge: Edge) {
        let later = match self.transcript.passed {
            Some(known) if known.seq != edge.seq => {
                let (older, later) = if known.seq < edge.seq {
                    (known, edge)
                } else {
                    (edge, known)
                };
                self.start_after(older.seq);
                later
            }
            _ => edge,
        };
        self.transcript.passed = Some(later);
    }

    fn page_query(&mut self, older: bool) -> Option<HistoryRead> {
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
        let protected = reading.map_or(0, |v| {
            let rows = tx.entries.range(v.first..=v.last);
            rows.map(|(_, e)| e.slots).sum::<usize>()
        });
        // A kept block whose event would make room stays, and takes a place itself.
        let kept = self.blocks.kept_without(|_, seq| {
            !tx.has(seq) || reading.is_some_and(|v| (v.first..=v.last).contains(&seq))
        });
        let cap = self.capacity().saturating_sub(kept);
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
            tail: false,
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
            while self.transcript.slots >= self.capacity()
                && let Some(first) = self.transcript.entries.first_entry()
            {
                let first = *first.key();
                let last = self
                    .transcript
                    .entries
                    .last_key_value()
                    .map_or(first, |e| *e.0);
                self.evict_transcript_seq(if evict_last { last } else { first });
            }
        }
        Some(request)
    }

    pub(in crate::tui) fn install_history(&mut self, mut doc: Value, query: &HistoryRead) {
        let more = doc["next_cursor"].is_string();
        let Some(events) = doc["items"].as_array_mut() else {
            return;
        };
        let tail = query.tail || !query.older && self.transcript.jumped;
        if tail && self.at_the_end() {
            for e in events.iter() {
                crate::client::transport(&format!("paged {}", e["seq"]));
            }
            let events = std::mem::take(events);
            return self.install_tail(&events, query);
        }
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
            tx.slots + self.other_descriptors(),
            self.external() + self.blocks.resident_bytes(),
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

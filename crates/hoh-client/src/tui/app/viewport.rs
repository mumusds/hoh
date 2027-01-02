//! The body's scroll coordinate is a row number. Store breakpoints sparsely
//! so a large inline summary never produces a second vector of owned lines.
//! The same walker handles counting and extracting visible graphemes.
use super::canvas::Offset;
use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

/// A plain text from here on keeps its breaks.
const LONG_TEXT: usize = 4096;
const STRIDE: usize = 64;

/// A Timeline/Focus page already owns the summaries. Frame construction
/// carries only their addresses, including when the block is not actionable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Descriptor {
    Timeline(i64),
    Focus(usize, usize),
}

pub(super) enum Caption {
    Header(String),
    Summary(Descriptor),
}

impl Descriptor {
    /// A Timeline or Focus row's text: in both lists an event's number stands in its first row's first columns.
    fn content(self, line: &str) -> Content<'_> {
        Content {
            gutter: GUTTER,
            ..Content::plain(line)
        }
    }

    pub(super) fn line(self, app: &App, marked: bool) -> String {
        let visible = super::super::fold::visible;
        let missing = "内容已变更，等待刷新";
        match self {
            Self::Timeline(seq) => {
                let Some(block) = app.timeline_row(seq) else {
                    return missing.into();
                };
                let marker = if marked { ">" } else { " " };
                format!(
                    "{marker} #{seq} {} {}",
                    visible(&block.kind),
                    visible(&block.summary)
                )
            }
            Self::Focus(group, item) => {
                let Some(block) = app
                    .focus_view
                    .as_ref()
                    .and_then(|(_, v)| v.as_ref().ok())
                    .and_then(|v| v.groups.get(group)?.blocks.get(item))
                else {
                    return missing.into();
                };
                let marker = if marked { "> " } else { "" };
                format!(
                    "{marker}#{} {} {}",
                    block.seq,
                    block.kind,
                    visible(&block.summary)
                )
            }
        }
    }
}

/// One height per descriptor in the current page. Replacing the page
/// drops the old heights. Selection and resize change the wrapping.
#[derive(Debug, Default)]
pub(super) struct Heights {
    width: usize,
    rows: Vec<(Descriptor, bool, usize)>,
}

impl Heights {
    pub(super) fn reset(&mut self) {
        self.rows.clear();
    }
    #[cfg(debug_assertions)]
    pub(super) fn counts(&self) -> [usize; 2] {
        [self.rows.len(), self.rows.capacity()]
    }
    pub(super) fn measure(
        &mut self,
        app: &App,
        width: usize,
        index: usize,
        source: Descriptor,
        marked: bool,
    ) -> (usize, usize) {
        if self.width != width {
            self.reset();
            self.width = width;
        }
        if let Some(&(old, selected, lines)) = self.rows.get(index)
            && source == old
            && marked == selected
        {
            return (lines, 0);
        }
        let text = source.line(app, marked);
        let lines = source
            .content(&text)
            .walk(width, Offset::default(), usize::MAX, |_, _, _| {});
        let row = (source, marked, lines);
        if let Some(slot) = self.rows.get_mut(index) {
            *slot = row;
        } else {
            self.rows.push(row);
        }
        (lines, text.capacity())
    }
}

/// A text by its digest, its length and the width it is laid out in, and where its rows break.
pub(super) type LongBreaks = ((u64, usize, usize), Arc<Breaks>);

#[derive(Debug, Clone, Default)]
pub(super) struct Breaks {
    width: usize,
    prefix: usize,
    len: usize,
    // A fallback can straddle a breakpoint. At the start of a visual line
    // there is no preceding partial word to move to the following line.
    starts: Vec<Offset>,
}

/// The blank cells before the text of a continuation row in a list of events (DC-PK5A-ROWS): an event's `#<n>` starts in
/// one of these columns, so no public text is drawn where an event's number stands, whatever it is (PK5A-R-200).
const GUTTER: usize = 4;

#[derive(Clone, Copy)]
struct Content<'a> {
    head: &'a str,
    text: &'a str,
    /// Blank cells before the text of each row after the first, fewer when that leaves less than two cells for the text.
    /// Walked from the start of the text only.
    gutter: usize,
}
impl<'a> Content<'a> {
    fn plain(text: &'a str) -> Self {
        Content {
            head: "",
            text,
            gutter: 0,
        }
    }

    fn walk(
        &self,
        width: usize,
        offset: Offset,
        limit: usize,
        mut emit: impl FnMut(usize, Offset, &str),
    ) -> usize {
        let split = self.head.len();
        let left = offset.at.min(split);
        let right = offset.at.saturating_sub(split);
        let glyphs = canvas::heads(&self.head[left..])
            .map(|(i, g)| (i + left, g, ()))
            .chain(canvas::heads(&self.text[right..]).map(|(i, g)| (i + right + split, g, ())));
        canvas::walk(
            glyphs,
            width,
            offset.inside,
            limit,
            true,
            self.gutter,
            |row, at, text, _, _, ()| emit(row, at, text),
        )
    }

    fn measure(&self, width: usize, cache: &mut Breaks) {
        if cache.width == width && cache.prefix == self.head.len() {
            return;
        }
        cache.width = width;
        cache.prefix = self.head.len();
        cache.starts.clear();
        cache.len = self.walk(width, Offset::default(), usize::MAX, |line, at, _| {
            if line.is_multiple_of(STRIDE) && cache.starts.len() == line / STRIDE {
                cache.starts.push(at);
            }
        });
    }
}

/// The coordinate index contains no history text. It is shared by the
/// frame which owns the hit map and the next layout until a source changes.
#[derive(Debug, Default, Clone)]
pub(super) struct Owners {
    bands: Vec<Band>,
    /// The newest event and other row of these, each with the row after it: one scan a frame (R-805).
    pub(super) newest: std::cell::OnceCell<((i64, usize), (u64, usize))>,
}

type Band = (Range<usize>, usize, Arc<Vec<Slot>>);

impl Owners {
    pub(super) fn add(&mut self, start: usize, range: Range<usize>, index: &Index) {
        self.bands
            .push((start..start + range.len(), range.start, index.slots.clone()));
    }

    /// Navigation is infrequent. Resolve a selected identity against the
    /// frame that was actually painted, including non-contiguous bands.
    pub(super) fn bounds(&self, id: &str) -> Option<(usize, usize)> {
        let mut found: Option<(usize, usize)> = None;
        for (doc, from, slots) in &self.bands {
            let mut at = 0;
            for slot in slots.iter() {
                if at >= from + doc.len() {
                    break;
                }
                if slot.end > *from && slot.owner.as_deref() == Some(id) {
                    let first = doc.start + at.saturating_sub(*from);
                    let last = doc.start + (slot.end - from).min(doc.len()) - 1;
                    found = Some((found.map_or(first, |r| r.0), last));
                }
                at = slot.end;
            }
        }
        found
    }

    /// The block that carries `>` in the document rows `window`, and that row (DC-T08ANC-2 D4): `wanted` when its
    /// first row is there, else the newest block whose first row is, else (`false`) the block the whole window lies
    /// in, on the window's first row of it. `None`: the window shows no block.
    pub(super) fn marker(
        &self,
        window: Range<usize>,
        wanted: Option<&str>,
    ) -> Option<(&str, usize, bool)> {
        let mut newest = None;
        let mut inside = None;
        for (doc, from, slots) in &self.bands {
            let mut at = 0;
            for slot in slots.iter() {
                let first = std::mem::replace(&mut at, slot.end);
                let Some(id) = slot.owner.as_deref() else {
                    continue;
                };
                // The slot's rows in this band, then those of them in the window.
                let (lo, hi) = (first.max(*from), slot.end.min(from + doc.len()));
                if lo >= hi {
                    continue;
                }
                let start = doc.start + lo - from;
                let row = start.max(window.start);
                if row >= (start + hi - lo).min(window.end) {
                    continue;
                }
                if lo == first && row == start {
                    if wanted == Some(id) {
                        return Some((id, row, true));
                    }
                    newest = Some((id, row, true));
                } else if inside.is_none() {
                    inside = Some((id, row, false));
                }
            }
        }
        newest.or(inside)
    }

    /// Map event lines back into document coordinates, including wrapped
    /// rows, notices and expansions. Dialogue may straddle the input band.
    pub(super) fn events(&self) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        let mut slots = self
            .bands
            .iter()
            .flat_map(|(doc, from, slots)| {
                let mut at = 0;
                let mut event = None;
                slots.iter().filter_map(move |slot| {
                    let start = at;
                    at = slot.end;
                    event = match slot.item {
                        Item::Event(i) => Some(i),
                        Item::Expanded(_) | Item::Notice => event,
                        _ => None,
                    };
                    let i = event?;
                    if start >= from + doc.len() || slot.end <= *from {
                        return None;
                    }
                    Some((
                        i,
                        doc.start + start.saturating_sub(*from)
                            ..doc.start + (slot.end - from).min(doc.len()),
                    ))
                })
            })
            .peekable();
        // First slot owns the message. Extend its span over any continuation
        // so a viewport inside the expanded body still sees its owner.
        std::iter::from_fn(move || {
            let (i, mut rows) = slots.next()?;
            while let Some((_, next)) = slots.next_if(|(j, _)| *j == i) {
                rows.end = next.end;
            }
            Some((i, rows))
        })
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = &Owner> {
        let end = self.bands.last().map_or(0, |b| b.0.end);
        (0..end).map(|i| {
            let Some((range, first, slots)) = self.bands.iter().find(|b| b.0.contains(&i)) else {
                return &None;
            };
            &slots[slots.partition_point(|s| s.end <= first + i - range.start)].owner
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum Item {
    Event(usize),
    Gap(usize),
    Notice,
    Expanded(usize),
    Preview,
    Decision(usize, usize),
    Plain(usize),
}

#[derive(Clone, Debug)]
struct Slot {
    end: usize,
    item: Item,
    owner: Owner,
}

/// A measured row can span millions of graphemes. Look up the first
/// intersecting slot by its visual end, then seek within it by breakpoints.
#[derive(Debug, Default)]
pub(super) struct Index {
    key: Option<Key>,
    slots: Arc<Vec<Slot>>,
    decisions: Vec<Vec<i64>>,
    unloaded: bool,
    later: bool,
    // Start byte per prefetched visual line of immutable event text. The
    // next page consumes these offsets without keeping a second body copy.
    ahead: RefCell<BTreeMap<usize, Offset>>,
    // Remember the visible line starts too. Repainting a stationary long
    // message must not decode the stride before its window again.
    shown: RefCell<BTreeMap<usize, Offset>>,
    transient: usize,
    long: BTreeMap<usize, Arc<Breaks>>,
    #[cfg(any(debug_assertions, test))]
    owner_bytes: usize,
    #[cfg(any(debug_assertions, test))]
    fact_bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct Key {
    width: usize,
    height: usize,
    next: u64,
    rows: usize,
    blocks: (u64, u64),
    last: i64,
    older: bool,
    preview: Option<u64>,
    own: OwnTexts,
    icons: IconSet,
}

impl App {
    pub(super) fn history_index(&self, width: usize, height: usize) -> std::cell::Ref<'_, Index> {
        let key = Key {
            width,
            height,
            next: self.next_row,
            rows: self.messages.len(),
            blocks: self.blocks.layout_version(),
            last: self.run.as_ref().map_or(0, |r| r.last),
            older: self.transcript.older,
            preview: self.transcript_preview.as_ref().map(|(_, row)| row.id),
            own: self.own_texts(),
            icons: self.look.icons,
        };
        if self.history_index.borrow().key.as_ref() != Some(&key) {
            let mut index = Index::default();
            #[cfg(test)]
            self.measured.update(|[list, text]| [list + 1, text]);
            index.measure(self, &key.own, width, height);
            index.key = Some(key);
            self.history_index.replace(index);
        }
        self.history_index.borrow()
    }

    /// Where the rows of a long `text` break. It is walked once: a layout of every key and frame needs it (R-950).
    pub(super) fn long_breaks(&self, text: &str, width: usize) -> Option<Arc<Breaks>> {
        use std::hash::{DefaultHasher, Hasher};
        if text.len() < LONG_TEXT {
            return None;
        }
        let mut digest = DefaultHasher::new();
        digest.write(text.as_bytes());
        let key = (digest.finish(), text.len(), width);
        let mut known = self.long_breaks.borrow_mut();
        if let Some((_, breaks)) = known.iter().find(|(known, _)| *known == key) {
            return Some(breaks.clone());
        }
        #[cfg(test)]
        self.measured.update(|[list, text]| [list, text + 1]);
        let mut breaks = Breaks::default();
        Content::plain(text).measure(width, &mut breaks);
        known.truncate(3);
        known.insert(0, (key, Arc::new(breaks)));
        Some(known[0].1.clone())
    }

    fn event_text(&self, i: usize, block: Option<&str>) -> Content<'_> {
        let row = &self.messages[i];
        if let Some(summary) = row
            .summary_seq
            .and_then(|seq| self.run.as_ref()?.folded.seqs.get(&seq))
        {
            Content {
                head: &row.text,
                text: &summary.text,
                gutter: 0,
            }
        } else {
            let marked =
                block.is_some_and(|id| self.blocks.anchor().is_some_and(|a| a.block_id == id));
            Content {
                head: if marked { "> " } else { "" },
                text: &row.text,
                gutter: 0,
            }
        }
    }
    pub(super) fn expansion(&self, id: &str, width: usize, height: usize) -> Vec<String> {
        self.blocks.rows_in(
            id,
            blocks::Room {
                width,
                rows: blocks::EXPANDED_LINES.min(height.saturating_sub(2)).max(1),
            },
            self.look.icons,
        )
    }
}

impl Index {
    pub(super) fn len(&self) -> usize {
        self.slots.last().map_or(0, |s| s.end)
    }

    pub(super) fn tail(&self) -> impl Iterator<Item = usize> + '_ {
        self.slots
            .iter()
            .enumerate()
            .rev()
            .map(|(i, s)| s.end - self.before(i))
    }
    fn before(&self, i: usize) -> usize {
        if i == 0 { 0 } else { self.slots[i - 1].end }
    }

    /// Keep a wrapped row and all adjacent rows of one owner in the same band.
    /// Prefer the end of that unit so the parent prefix still fits in the tail.
    /// The newest unit instead keeps the tail (ADR-041 decision 12).
    fn boundary(&self, cut: usize) -> usize {
        let i = self.slots.partition_point(|s| s.end <= cut);
        let Some(slot) = self.slots.get(i) else {
            return self.len();
        };
        let same = |s: &Slot| slot.owner.is_some() && s.owner == slot.owner;
        if self.before(i) == cut && (i == 0 || !same(&self.slots[i - 1])) {
            return cut;
        }
        if let Some(next) = self.slots[i + 1..].iter().position(|s| !same(s)) {
            return self.slots[i + next].end;
        }
        self.slots[..i]
            .iter()
            .rfind(|s| !same(s))
            .map_or(0, |s| s.end)
    }

    fn push(&mut self, item: Item, owner: Option<&str>, lines: usize) {
        let end = self.len() + lines;
        #[cfg(any(debug_assertions, test))]
        {
            self.owner_bytes += owner.map_or(0, str::len);
        }
        Arc::make_mut(&mut self.slots).push(Slot {
            end,
            item,
            owner: owner.map(str::to_owned),
        });
    }

    /// A text whose breaks are known.
    pub(super) fn long(&mut self, i: usize, breaks: Arc<Breaks>, owner: Option<&str>) {
        self.push(Item::Plain(i), owner, breaks.len);
        self.long.insert(i, breaks);
    }

    pub(super) fn plain(&mut self, i: usize, text: &str, owner: Option<&str>, width: usize) {
        self.push(
            Item::Plain(i),
            owner,
            Content::plain(text).walk(width, Offset::default(), usize::MAX, |_, _, _| {}),
        );
    }

    pub(super) fn descriptor(
        &mut self,
        i: usize,
        id: Option<&str>,
        (lines, scratch): (usize, usize),
    ) {
        self.transient = self.transient.max(scratch);
        self.push(Item::Plain(i), id, lines);
    }

    pub(super) fn prefix(&mut self, i: usize, owner: Option<&str>) {
        self.push(Item::Plain(i), owner, 1);
    }

    // Group facts by their explicit links. Preserve the first defining
    // event's order. A source-only row follows the defined decisions.
    fn measure_decisions(&mut self, app: &App, width: usize) {
        let Some(run) = &app.run else {
            return;
        };
        let mut grouped = BTreeMap::<&str, Vec<i64>>::new();
        let mut order = BTreeMap::new();
        for (&seq, view) in &run.folded.seqs {
            let Some(f) = &view.decision else {
                continue;
            };
            let p = &f.payload;
            let id = match f.kind.as_str() {
                "question.asked" | "question.answered" => p["question_id"].as_str(),
                "run.blocker_claimed" | "run.blocker_released" => p["source"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("commander:")),
                _ => p["decision_id"].as_str(),
            };
            let Some(id) = id else {
                continue;
            };
            let key = if matches!(
                f.kind.as_str(),
                "decision.applied" | "decision.rejected" | "question.asked"
            ) {
                (false, seq)
            } else {
                (true, seq)
            };
            order
                .entry(id)
                .and_modify(|old| *old = key.min(*old))
                .or_insert(key);
            grouped.entry(id).or_default().push(seq);
        }
        let mut by_seq: Vec<_> = grouped
            .into_iter()
            .map(|(id, items)| (order[id], items))
            .collect();
        by_seq.sort_unstable_by_key(|g| g.0);
        self.decisions = by_seq.into_iter().map(|g| g.1).collect();
        #[cfg(any(debug_assertions, test))]
        {
            self.fact_bytes = self
                .decisions
                .iter()
                .map(|v| v.capacity() * size_of::<i64>())
                .sum();
        }
        for g in 0..self.decisions.len() {
            let lines = app.decision_lines(&self.decisions[g], self.unloaded, self.later);
            self.transient = self.transient.max(strings(&lines));
            for (j, text) in lines.iter().enumerate() {
                self.push(
                    Item::Decision(g, j),
                    None,
                    Content::plain(text).walk(width, Offset::default(), usize::MAX, |_, _, _| {}),
                );
            }
        }
    }

    fn measure(&mut self, app: &App, own: &OwnTexts, width: usize, height: usize) {
        let gaps = app.transcript.gaps();
        self.unloaded = app.transcript.older || !gaps.is_empty();
        self.later = !gaps.is_empty()
            || app.run.as_ref().is_some_and(|r| {
                r.folded
                    .seqs
                    .last_key_value()
                    .is_some_and(|(&s, _)| s < r.last)
            });
        self.measure_decisions(app, width);
        let mut positions = BTreeMap::new();
        for (i, row) in app.messages.iter().enumerate() {
            if let Some(id) = app.row_block(own, row) {
                positions.entry(id).or_insert((i, i)).1 = i;
            }
        }
        for (i, row) in app.messages.iter().enumerate() {
            if let Some(&n) = gaps.get(&row.id) {
                let text = format!("未载入 {n} 条");
                self.push(
                    Item::Gap(n),
                    None,
                    Content::plain(&text).walk(width, Offset::default(), usize::MAX, |_, _, _| {}),
                );
            }
            // The echo of a text its exchange draws keeps its place in the document, with no line.
            if own.takes(row.id) {
                self.push(Item::Event(i), None, 0);
                continue;
            }
            let owner = app.row_block(own, row);
            let mut breaks = row.breaks.borrow_mut();
            app.event_text(i, owner).measure(width, &mut breaks);
            self.push(Item::Event(i), owner, breaks.len);
            let Some(id) = owner else {
                continue;
            };
            let (first, last) = positions[id];
            if first == i
                && let Some(line) = app.blocks.notice_for(id)
            {
                self.push(
                    Item::Notice,
                    owner,
                    Content {
                        head: "  ",
                        text: line,
                        gutter: 0,
                    }
                    .walk(width, Offset::default(), usize::MAX, |_, _, _| {}),
                );
            }
            if last == i {
                let lines = app.expansion(id, width, height);
                self.transient = self.transient.max(strings(&lines));
                for (j, text) in lines.iter().enumerate() {
                    self.push(
                        Item::Expanded(j),
                        owner,
                        Content::plain(text).walk(
                            width,
                            Offset::default(),
                            usize::MAX,
                            |_, _, _| {},
                        ),
                    );
                }
            }
        }
        if let Some(row) = app.preview(own)
            && let Some(id) = row.block.as_deref()
        {
            self.push(
                Item::Preview,
                Some(id),
                Content::plain(&row.text).walk(width, Offset::default(), usize::MAX, |_, _, _| {}),
            );
            for (j, text) in app.expansion(id, width, height).iter().enumerate() {
                self.push(
                    Item::Expanded(j),
                    Some(id),
                    Content::plain(text).walk(width, Offset::default(), usize::MAX, |_, _, _| {}),
                );
            }
        }
    }
}
pub(super) fn strings(lines: &Vec<String>) -> usize {
    lines.capacity() * size_of::<String>() + lines.iter().map(String::capacity).sum::<usize>()
}

impl Index {
    fn with_text<T>(
        &self,
        app: &App,
        blocks: &[BodyBlock],
        slot: &Slot,
        f: impl FnOnce(Content<'_>, usize) -> T,
    ) -> T {
        if let Item::Plain(i) = slot.item
            && let BodyBlock::Descriptor { source, marked, .. } = &blocks[i]
        {
            let line = source.line(app, *marked);
            return f(source.content(&line), line.capacity());
        }
        let plain = |text: &str, charge| f(Content::plain(text), charge);
        let unavailable = "内容已变更，等待刷新";
        let id = slot.owner.as_deref();
        match slot.item {
            Item::Plain(i) => match &blocks[i] {
                BodyBlock::Notice(text) | BodyBlock::Owned { text, .. } => plain(text, 0),
                _ => unreachable!("only notices wrap"),
            },
            Item::Event(_) => unreachable!("event text is borrowed in place"),
            Item::Preview => plain(
                app.transcript_preview
                    .as_ref()
                    .map_or(unavailable, |(_, row)| row.text.as_str()),
                0,
            ),
            Item::Notice => {
                let line = format!(
                    "  {}",
                    id.and_then(|id| app.blocks.notice_for(id))
                        .unwrap_or(unavailable)
                );
                plain(&line, line.capacity())
            }
            Item::Expanded(j) => {
                let (Some(key), Some(id)) = (&self.key, id) else {
                    return plain(unavailable, 0);
                };
                let lines = app.expansion(id, key.width, key.height);
                plain(
                    lines.get(j).map_or(unavailable, String::as_str),
                    strings(&lines),
                )
            }
            Item::Gap(n) => {
                let line = format!("未载入 {n} 条");
                plain(&line, line.capacity())
            }
            Item::Decision(g, j) => {
                let lines = app.decision_lines(&self.decisions[g], self.unloaded, self.later);
                plain(
                    lines.get(j).map_or(unavailable, String::as_str),
                    strings(&lines),
                )
            }
        }
    }

    // A frame visits just the slots intersecting these bands. Offscreen
    // lines supply byte offsets, never hits or retained body fragments.
    pub(super) fn render(
        &self,
        app: &App,
        blocks: &[BodyBlock],
        width: usize,
        range: Range<usize>,
        paint: &mut Paint,
        laid: &mut Laid,
    ) {
        if range.is_empty() {
            return;
        }
        let mut i = self.slots.partition_point(|s| s.end <= range.start);
        let mut first = self.before(i);
        while first < range.end {
            let slot = &self.slots[i];
            let lo = first.max(range.start);
            let hi = slot.end.min(range.end);
            let owner = slot.owner.as_deref();
            if let Item::Event(row) = slot.item {
                let breaks = app.messages[row].breaks.borrow();
                let n = (lo - first) / STRIDE;
                let (base, offset) = self
                    .ahead
                    .borrow()
                    .get(&lo)
                    .copied()
                    .or_else(|| self.shown.borrow().get(&lo).copied())
                    .map_or_else(
                        || {
                            (
                                first + n * STRIDE,
                                breaks.starts.get(n).copied().unwrap_or_default(),
                            )
                        },
                        |offset| (lo, offset),
                    );
                paint.emit(
                    app.event_text(row, owner),
                    width,
                    base,
                    offset,
                    lo..hi,
                    owner,
                    laid,
                );
            } else {
                self.with_text(app, blocks, slot, |content, charge| {
                    paint.transient = paint.transient.max(charge);
                    let n = (lo - first) / STRIDE;
                    let start = match slot.item {
                        Item::Plain(row) => self.long.get(&row).and_then(|b| b.starts.get(n)),
                        _ => None,
                    };
                    let (base, offset) =
                        start.map_or((first, Offset::default()), |at| (first + n * STRIDE, *at));
                    paint.emit(content, width, base, offset, lo..hi, owner, laid);
                });
            }
            first = slot.end;
            i += 1;
        }
    }

    #[cfg(test)]
    pub(super) fn test_blocks(&self, app: &App) -> Vec<BodyBlock> {
        let drawn = self.slots.iter().enumerate();
        drawn
            .filter(|(i, slot)| slot.end > self.before(*i))
            .map(|(_, slot)| {
                let text = match slot.item {
                    Item::Event(i) => {
                        let content = app.event_text(i, slot.owner.as_deref());
                        format!("{}{}", content.head, content.text)
                    }
                    _ => self.with_text(app, &[], slot, |c, _| c.text.into()),
                };
                if let Some(id) = &slot.owner {
                    BodyBlock::Owned {
                        id: id.clone(),
                        text,
                    }
                } else {
                    BodyBlock::Notice(text)
                }
            })
            .collect()
    }

    #[cfg(debug_assertions)]
    pub(super) fn owner_counts(&self, app: &App) -> [usize; 11] {
        let (breaks, reserved) = app.messages.iter().fold((0, 0), |(n, c), row| {
            let cache = row.breaks.borrow();
            (n + cache.starts.len(), c + cache.starts.capacity())
        });
        [
            self.slots.len(),
            self.slots.capacity(),
            self.decisions.len(),
            self.decisions.capacity(),
            self.decisions.iter().map(Vec::len).sum(),
            self.fact_bytes,
            self.ahead.borrow().len(),
            self.footprint(),
            breaks,
            reserved,
            self.shown.borrow().len(),
        ]
    }

    #[cfg(any(debug_assertions, test))]
    pub(super) fn footprint(&self) -> usize {
        self.slots.capacity() * size_of::<Slot>()
            + self.owner_bytes
            + self.decisions.capacity() * size_of::<Vec<i64>>()
            + self.fact_bytes
            + (self.ahead.borrow().len() + self.shown.borrow().len()) * 64
    }
}

#[derive(Default)]
pub(super) struct Paint {
    pub(super) preview: bool,
    pub(super) transient: usize,
    pub(super) prepared: usize,
    ahead: BTreeMap<usize, Offset>,
    shown: BTreeMap<usize, Offset>,
}

impl Paint {
    #[allow(clippy::too_many_arguments)]
    fn emit(
        &mut self,
        content: Content<'_>,
        width: usize,
        base: usize,
        offset: Offset,
        range: Range<usize>,
        owner: Option<&str>,
        laid: &mut Laid,
    ) {
        if self.preview {
            let mut next = range.start;
            content.walk(width, offset, range.end - base, |n, at, _| {
                if base + n == next {
                    self.ahead.insert(next, at);
                    next += 1;
                }
            });
            self.prepared += range.len();
            return;
        }
        let mut lines = vec![String::new(); range.len()];
        content.walk(width, offset, range.end - base, |n, at, g| {
            let line = base + n;
            if line >= range.start {
                let row = &mut lines[line - range.start];
                if row.is_empty() {
                    self.shown.insert(line, at);
                }
                row.push_str(g);
            }
        });
        self.transient = self.transient.max(lines.capacity() * size_of::<String>());
        for line in lines {
            laid.push(Line::from(line), owner.map(str::to_owned));
        }
    }

    pub(super) fn finish(self, index: &Index) {
        index.ahead.replace(self.ahead);
        index.shown.replace(self.shown);
    }
}

#[cfg(any(debug_assertions, test))]
pub(super) fn line_bytes(line: &Line<'_>) -> usize {
    line.spans.capacity() * size_of::<Span<'_>>()
        + line
            .spans
            .iter()
            .map(|s| match &s.content {
                std::borrow::Cow::Borrowed(_) => 0,
                std::borrow::Cow::Owned(s) => s.capacity(),
            })
            .sum::<usize>()
}

#[cfg(any(debug_assertions, test))]
pub(super) fn block_bytes(b: &BodyBlock) -> usize {
    match b {
        BodyBlock::Notice(s) | BodyBlock::Pinned(s) => s.capacity(),
        BodyBlock::Owned { id, text } | BodyBlock::OwnedPrefix { id, text } => {
            id.capacity() + text.capacity()
        }
        BodyBlock::Descriptor { id, .. } => id.as_ref().map_or(0, String::capacity),
        BodyBlock::Prefix(line) => line_bytes(line),
        BodyBlock::Questions(lines) => {
            lines.capacity() * size_of::<Line<'_>>() + lines.iter().map(line_bytes).sum::<usize>()
        }
        BodyBlock::Exchange {
            id,
            user,
            answer,
            error_title,
            error,
        } => {
            user.capacity()
                + [id, answer, error_title, error]
                    .into_iter()
                    .flatten()
                    .map(String::capacity)
                    .sum::<usize>()
        }
        _ => 0,
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Source {
    Prefix,
    Input,
    Dialogue,
    Exchange,
}

pub(super) type Rows = Vec<(Source, Range<usize>)>;

/// DC-S5B3-VIEW. Store cuts from the beginning of each group, never distances
/// from its moving tail. A frozen split costs no retained text or row index.
#[derive(Clone, Copy, Debug)]
pub(super) struct Split {
    pub(super) older: [usize; 3],
    // A summarized exchange normally precedes the three tail shares. When
    // it followed them, new notices must still come after that exchange.
    pub(super) exchange_after: Option<usize>,
}

impl Split {
    pub(super) fn align(&mut self, prefix: &Index, dialogue: &Index) {
        self.older[0] = prefix.boundary(self.older[0]);
        self.older[2] = dialogue.boundary(self.older[2]);
        self.exchange_after = self.exchange_after.map(|at| dialogue.boundary(at));
    }

    pub(super) fn bands(self, lengths: [usize; 3], exchange: usize) -> [(Source, Range<usize>); 9] {
        use Source::*;
        let [p, i, d] = lengths;
        let [ps, is, ds] = self.older;
        let after = self.exchange_after.unwrap_or(d);
        let trailing = if self.exchange_after.is_some() {
            exchange
        } else {
            0
        };
        [
            (Prefix, 0..ps),
            (Input, 0..is),
            (Dialogue, 0..ds),
            (Exchange, 0..exchange - trailing),
            (Prefix, ps..p),
            (Input, is..i),
            (Dialogue, ds..after),
            (Exchange, 0..trailing),
            (Dialogue, after..d),
        ]
    }
}

#[cfg(any(debug_assertions, test))]
impl Paint {
    pub(super) fn scratch(&self, index: &Index) -> usize {
        self.transient.max(index.transient) + (self.ahead.len() + self.shown.len()) * 64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole-text wrapper remains the oracle for page seams, including
    /// narrow cells, skipped symbols and breaks at the index stride.
    #[test]
    fn t10tx_index_and_viewport_agree_with_whole_grapheme_wrapping() -> std::io::Result<()> {
        let dir = tempfile::Builder::new().prefix("t10c-wrap-").tempdir()?;
        let mut app = App::new("test".to_owned(), History::load(dir.path())).with_global_root(None);
        for width in [1, 2, 3, 9, 31, 100, 180] {
            for sample in [
                "",
                "a  \t   b  c",
                "界a\u{301}👩‍💻 短 字",
                "x  ab cdefghij k ",
                " word end",
            ] {
                let text = sample.repeat(80);
                let original = wrap_text(&text, width);
                app.messages.clear();
                app.note_row(text);
                let index = app.history_index(width, 17);
                assert_eq!(index.len(), original.len(), "{sample} {width}");
                for i in (0..original.len()).step_by(17) {
                    let range = i..original.len().min(i + 17);
                    let mut laid = Laid::empty(0, 0, 0);
                    let mut paint = Paint::default();
                    index.render(&app, &[], width, range.clone(), &mut paint, &mut laid);
                    assert_eq!(
                        laid.lines
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>(),
                        original[range],
                        "{sample} {width} {i}"
                    );
                }
            }
        }
        Ok(())
    }

    /// A long text of the last exchange is walked once for a width, and every window of it is the whole wrap's: another
    /// text of the same length and another width are others (T07S5B-R-950).
    #[test]
    fn view1_r950_a_long_text_is_walked_once_and_each_window_is_the_whole_wraps() {
        let dir = tempfile::tempdir().expect("a directory");
        let app = App::new("test".to_owned(), History::load(dir.path())).with_global_root(None);
        let long = |sample: &str| sample.repeat(LONG_TEXT.div_ceil(sample.len()));
        let texts = [
            long("界a\u{301}👩‍💻 短 字"),
            long("x  ab cdefghij k "),
            long("one\ntwo words\n\n"),
            long("abcdefgh"),
            long("hgfedcba"),
        ];
        for text in &texts {
            for width in [1, 9, 100] {
                // A drawn line has no line feed.
                let whole = wrap_text(text, width);
                let whole: Vec<_> = whole.iter().map(|row| row.replace('\n', "")).collect();
                let before = app.measured.get()[1];
                for from in (0..whole.len()).step_by(61) {
                    let range = from..whole.len().min(from + 17);
                    let mut index = Index::default();
                    let breaks = app.long_breaks(text, width).expect("a long text");
                    index.long(0, breaks, None);
                    assert_eq!(index.len(), whole.len());
                    let (mut laid, mut paint) = (Laid::empty(0, 0, 0), Paint::default());
                    let blocks = [BodyBlock::Notice(text.clone())];
                    index.render(&app, &blocks, width, range.clone(), &mut paint, &mut laid);
                    let drawn: Vec<_> = laid.lines.iter().map(ToString::to_string).collect();
                    assert_eq!(
                        drawn,
                        whole[range],
                        "{:?} {width} {from}",
                        text.chars().next()
                    );
                }
                assert_eq!(app.measured.get()[1], before + 1, "{width}");
            }
        }
        assert!(app.long_breaks.borrow().len() <= 4);
        assert!(app.long_breaks(&"x".repeat(4095), 9).is_none());
        assert!(app.long_breaks(&"x".repeat(4096), 9).is_some());
    }

    /// What a run of control characters repeats is left out of a text, and its rows are the same: every drawn cluster in its
    /// row and column, from its place in the text, and every row from where it starts (T07S5B-R-1012).
    #[test]
    fn view1_r1012_the_rows_of_a_text_are_the_same_without_its_repeated_controls() {
        let parts = [
            "\n",
            "\n\n\n",
            "\t\t",
            "\r\n\r\n",
            "\r\r\n",
            "\u{7}\u{7}",
            "\u{0}\u{7f}",
            "\u{b}\u{1b}\t",
            "\u{85}\u{85}",
            " ",
            "  ",
            "a",
            "word",
            "中",
            "a\u{301}",
            "\u{301}",
            "👩‍💻",
            "\u{200d}",
            "\u{1f1e9}\u{1f1ea}",
        ];
        // The rows of `text` from all its graphemes and from those given out; how many were left out.
        let same = |text: &str| {
            let all: Vec<_> = text.grapheme_indices(true).collect();
            let heads: Vec<_> = canvas::heads(text).collect();
            assert!(heads.iter().all(|head| all.contains(head)), "{text:?}");
            for width in [1, 2, 5, 9] {
                for limit in [1, 3, usize::MAX] {
                    let rows = |glyphs: &[(usize, &str)]| {
                        let (mut rows, mut starts) = (vec![], vec![]);
                        let glyphs = glyphs.iter().map(|(at, g)| (*at, *g, ()));
                        let emit = |row, at, s: &str, x, n, ()| {
                            if starts.len() == row {
                                starts.push(at);
                            }
                            if n > 0 {
                                rows.push((row, at, s.to_owned(), x, n));
                            }
                        };
                        let count = canvas::walk(glyphs, width, 0, limit, true, 0, emit);
                        (count, rows, starts)
                    };
                    assert_eq!(rows(&all), rows(&heads), "{text:?} {width} {limit}");
                }
            }
            all.len() - heads.len()
        };
        // Every pair of ASCII control characters, where the second one may end a word that the first one does not (R-1053).
        let controls = || (0..=0x1f).chain([0x7f]).map(char::from);
        for (a, b) in controls().flat_map(|a| controls().map(move |b| (a, b))) {
            same(&format!("a{a}{b}xy"));
        }
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut left_out = 0;
        for _ in 0..4000 {
            let mut text = String::new();
            for _ in 0..12 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                text.push_str(parts[(state >> 32) as usize % parts.len()]);
            }
            left_out += same(&text);
        }
        assert!(left_out > 4000, "{left_out}");
    }

    /// DC-PK5A-ROWS W2, W4: a Timeline or Focus continuation row starts with a gutter of plain blanks, whatever the text
    /// is; the row count includes it and no grapheme is lost. Below six columns the gutter leaves two cells for the text.
    #[test]
    fn t08anc_r303_a_descriptor_continuation_keeps_a_gutter_free_of_text() {
        let rows = |content: Content<'_>, width: usize| {
            let mut rows = vec![String::new()];
            let lines = content.walk(width, Offset::default(), usize::MAX, |n, _, g| {
                rows.resize(rows.len().max(n + 1), String::new());
                rows[n].push_str(g);
            });
            assert_eq!(lines, rows.len(), "{rows:?}");
            rows
        };
        for source in [Descriptor::Timeline(1), Descriptor::Focus(0, 0)] {
            let drawn = |text: &str, width| rows(source.content(text), width);
            assert_eq!(
                drawn("  #1 note > #88 abcdZ > end", 10),
                ["  #1 note ", "    > #88 ", "    abcdZ ", "    > end"]
            );
            assert_eq!(
                drawn("  #1 note >bcdefghiZ", 10),
                ["  #1 note ", "    >bcdef", "    ghiZ"]
            );
            assert_eq!(
                drawn("  #1 note  \u{200d} #88 x", 10),
                [
                    "  #1 note ",
                    "    <U+002",
                    "    0 U+20",
                    "    0D> ",
                    "    #88 x"
                ]
            );
            for (width, gutter) in [(1, 0), (2, 0), (3, 1), (4, 2), (5, 3), (6, 4), (7, 4)] {
                let text = "中a".repeat(9);
                let drawn = drawn(&text, width);
                let mut kept = String::new();
                for (n, row) in drawn.iter().enumerate() {
                    let gutter = if n > 0 { gutter } else { 0 };
                    assert!(row.starts_with(&" ".repeat(gutter)), "{width}: {drawn:?}");
                    assert!(text_width(row) <= width, "{width}: {drawn:?}");
                    kept.push_str(&row[gutter..]);
                }
                // One column cannot hold the wide head: its code points are drawn (CR-048).
                let want = if width == 1 {
                    "<U+4E2D>a".repeat(9)
                } else {
                    text
                };
                assert_eq!(kept, want, "{width}: {drawn:?}");
            }
        }
        // One head wider than the text columns takes what it needs of the gutter and stands alone (PK5A-R-300): this fist
        // takes four columns on all four paths (terminal-width table, U+270A U+1F3FB). A control takes none.
        for source in [Descriptor::Timeline(1), Descriptor::Focus(0, 0)] {
            assert_eq!(
                rows(
                    source.content("  #1 \u{270a}\u{1f3fb}Z \u{7}\u{270a}\u{1f3fb}Z"),
                    7
                ),
                [
                    "  #1 ",
                    "   \u{270a}\u{1f3fb}",
                    "    Z ",
                    "    \u{7}",
                    "   \u{270a}\u{1f3fb}",
                    "    Z"
                ]
            );
        }
        let text = "  #1 note > #88 abcdZ > end";
        let plain = ["  #1 note ", "> #88 ", "abcdZ > ", "end"];
        assert_eq!(rows(Content::plain(text), 10), plain);
    }
}

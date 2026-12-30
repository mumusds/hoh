//! M4-T07 S4b-2 2b-2 S3: the then-clauses of AC-015-01 that the last column (2b-1), regeneration and
//! the corpus draw do not cover. Each clause runs on the four paths. Clusters come from the classifier
//! output (`tests/fixtures/tui-matrix/<platform>.clusters.json`) or are chosen by the same walk of the
//! committed width tables. A cluster is judged by its cells, each by its kind, in a row compared whole: a cursor read
//! after ratatui's absolute MoveTo says where hoh put it, not how wide the cluster is.

use super::corpus::Cell;
use super::evidence::{self, assert_eq, fail_if, fail_ne};
use super::pictures::{self, Anew, in_time, to_the_end, until};
use super::tables::{
    Item, Pieces, cut, docs_paragraph, picked, pieces, scalars, text_of, ui_glyphs, wrapped,
};
use super::tmux::modes::{all_off, judge_stty, modes};
use super::tmux::resized::{came, redraw};
use super::transport::OUTER_BEFORE;
use super::{COLS, Client, Fixture, ROWS, WAIT, transport, world};
use crate::pty::R;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) const SENTINEL_BEFORE: &str = "S3SENTINEL-BEFORE";
pub(super) const SENTINEL_AFTER: &str = "S3SENTINEL-AFTER";
/// Second line of the served block. The typed composer line has no LF and is not this block.
const COPY_TAIL: &str = "S3COPY2";

// ---- What a clause sees. Every clause has one form: a look before (the whole state, known), the act, a look after, and
// every row of it compared with what the classifier's spans, the look before and the host's own rows say it must be.

/// Nothing came to the terminal for this long: what it shows is what the user sees.
pub(super) const QUIET: Duration = Duration::from_millis(120);

/// The screens at one settled moment: the outer terminal, and on a tmux path the pane.
pub(super) struct Look {
    screen: vt100::Screen,
    /// Only during the real observation. The same judge also runs on damaged copies.
    recording: bool,
    pub(super) pane: Option<Vec<String>>,
    /// The bytes and the sizes it was made of.
    pub(super) at: usize,
    sized: usize,
    /// What only the clause's own text has: it stands in no row but the ones the test computed.
    marks: Rc<[String]>,
    /// The last whole print of the clause's cluster so far: the byte behind it, and the screen there.
    print: Option<Rc<(usize, vt100::Screen)>>,
    /// The rows [`judge`] has found to be what the test computed.
    pub(super) computed: RefCell<BTreeSet<u16>>,
    /// What the host had recorded when this was looked at, and all of it is shown here ([`Seat::followed`]).
    pub(super) events: RefCell<Vec<Value>>,
    /// For the first look behind a change of size, what hoh wrote for it.
    pub(super) anew: Option<Rc<Anew>>,
}

/// The outer terminal of one client. It gets the bytes that arrived there once, in their order, and has at each of them
/// the size the test had given it by then.
pub(super) struct Eyes {
    parser: vt100::Parser,
    fed: usize,
    /// The first size, then each later one with the byte it holds from.
    sizes: Vec<(usize, u16, u16)>,
    /// How many of `sizes` hold already.
    sized: usize,
    /// The [`Look::marks`] of its looks.
    marks: Rc<[String]>,
    /// The cluster whose prints are looked for.
    watch: Option<Item>,
    print: Option<Rc<(usize, vt100::Screen)>>,
}

fn cells_of(n: u16) -> R<std::num::NonZeroU16> {
    std::num::NonZeroU16::new(n).ok_or_else(|| "a terminal has a size".into())
}

impl Eyes {
    pub(super) fn new(rows: u16, cols: u16) -> R<Self> {
        Ok(Self {
            parser: vt100::Parser::new(cells_of(rows)?, cells_of(cols)?, 0),
            fed: 0,
            sizes: vec![(0, rows, cols)],
            sized: 1,
            marks: Rc::new([]),
            watch: None,
            print: None,
        })
    }

    /// Show what is new in `stream`; whether anything was.
    pub(super) fn feed(&mut self, stream: &[u8]) -> R<bool> {
        let before = self.fed;
        while let Some((from, rows, cols)) = self.sizes.get(self.sized).copied() {
            if from > stream.len() {
                break;
            }
            self.show(&stream[..from]);
            let (rows, cols) = (cells_of(rows)?, cells_of(cols)?);
            self.parser.screen_mut().set_size(rows, cols);
            self.sized += 1;
        }
        self.show(stream);
        Ok(self.fed > before)
    }

    /// All of `stream` at the size of now, with a stop behind every print of the cluster and before the next byte.
    fn show(&mut self, stream: &[u8]) {
        if let Some(item) = &self.watch {
            for end in self.fed + 1..=stream.len() {
                if stream[..end].ends_with(item.text.as_bytes()) {
                    self.parser.process(&stream[self.fed..end]);
                    self.fed = end;
                    self.print = Some(Rc::new((end, self.parser.screen().clone())));
                }
            }
        }
        self.parser.process(&stream[self.fed..]);
        self.fed = stream.len();
    }

    /// The screens once nothing came for the whole of [`QUIET`], also while the pane was read, and `there` holds for them. A
    /// terminal that was given another size shows that size only once it was drawn anew ([`Eyes::redrawn`]). `there` is only
    /// what is waited for; it says nothing of the rest, which is for the clause's judge: no look is had without one (S3-12).
    /// At `end` it is an error, whatever the last look shows (S3-19), also when that look took until then (S3-29).
    pub(super) fn rest(
        &mut self,
        read: &dyn Fn() -> Vec<u8>,
        pane: &dyn Fn(Instant) -> R<Option<Vec<String>>>,
        there: &dyn Fn(&Look) -> bool,
        end: Instant,
    ) -> R<Look> {
        let (mut since, mut why) = (Instant::now(), "the output does not rest".to_owned());
        while Instant::now() < end {
            let stream = read();
            if self.feed(&stream)? {
                since = Instant::now();
            }
            if since.elapsed() >= QUIET {
                let look = self.look(pane(end).map_err(|e| format!("{why}; {e}"))?);
                let fresh = self.redrawn(&stream);
                let good = fresh.is_ok() && there(&look) && read().len() == look.at;
                if good && Instant::now() < end {
                    return Ok(look);
                }
                why = match fresh {
                    Ok(()) if good => "the look took too long".to_owned(),
                    Ok(()) => format!("it rests at another look:\n{look}"),
                    Err(why) => why,
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(format!("not in time: {why}").into())
    }

    /// Behind the byte of the last size there is something, and it begins as a terminal is drawn anew (S3-21): with hoh's
    /// clear, or on a tmux path with tmux's reset, its scroll region all the rows of that size, and hoh's clear behind it.
    fn redrawn(&self, stream: &[u8]) -> Result<(), String> {
        let [_, .., (from, rows, _)] = self.sizes[..] else {
            return Ok(());
        };
        let new = String::from_utf8_lossy(&stream[from..]);
        let (first, clear) = redraw(rows);
        if new.starts_with(&first) && new.contains(clear) {
            return Ok(());
        }
        let is: String = new.chars().take(100).collect();
        Err(format!(
            "behind byte {from}, where the size changed, {first:?} and {clear:?} are due, there is {is:?}"
        ))
    }

    pub(super) fn look(&self, pane: Option<Vec<String>>) -> Look {
        Look {
            screen: self.parser.screen().clone(),
            recording: false,
            pane,
            at: self.fed,
            sized: self.sized,
            marks: self.marks.clone(),
            print: self.print.clone(),
            computed: RefCell::default(),
            events: RefCell::default(),
            anew: None,
        }
    }

    /// `look` with `more` written to the outer terminal behind it, for the judge to refuse.
    fn altered(&self, stream: &[u8], look: &Look, more: &str) -> R<Look> {
        let (_, rows, cols) = self.sizes[0];
        let mut other = Self::new(rows, cols)?;
        other.sizes = self.sizes[..look.sized].to_vec();
        other.marks = self.marks.clone();
        other.feed(&stream[..look.at])?;
        other.parser.process(more.as_bytes());
        let other = other.look(look.pane.clone());
        other.events.replace(look.events.borrow().clone());
        Ok(other)
    }
}

impl Look {
    fn check(&mut self, what: &str, judge: &Judge) -> Result<(), String> {
        self.recording = evidence::recording("TEST-015-01");
        if self.recording {
            evidence::file(
                "look.json",
                serde_json::json!({
                    "what": what, "offset": self.at, "size": self.size(),
                    "outer": super::cells(&self.screen), "pane": self.pane
                })
                .to_string(),
            );
        }
        let result = judge(self);
        self.recording = false;
        evidence::compared(what, &result, &Ok::<(), String>(()), result.is_ok());
        result
    }

    pub(super) fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.screen.size();
        (rows.get(), cols.get())
    }

    /// An empty terminal of this size that got `bytes`; on a tmux path its pane is that terminal.
    pub(super) fn made_of(&self, bytes: &[u8]) -> R<Self> {
        let (rows, cols) = self.size();
        let mut eyes = Eyes::new(rows, cols)?;
        eyes.marks = self.marks.clone();
        eyes.feed(bytes)?;
        let mut look = eyes.look(None);
        look.pane = self.pane.as_ref().map(|_| look.texts(0..rows));
        Ok(look)
    }

    fn cells(&self, y: u16) -> Vec<Cell<'_>> {
        let columns = 0..self.size().1;
        columns.map(|x| Cell::at(&self.screen, y, x)).collect()
    }

    /// The cluster was printed whole since `before`, from column `x` of row `y`: right behind its last byte, before anything
    /// can put the cursor elsewhere, that stands behind its columns, and wide cells with their second halves fill them
    /// (S3-15). In the look alone a cluster in two prints and an absolute move behind it look the same.
    fn printed(&self, before: &Look, item: &Item, (y, x): (u16, u16)) -> Result<(), String> {
        let print = self.print.as_ref().filter(|print| print.0 > before.at);
        let Some((_, screen)) = print.map(Rc::as_ref) else {
            return Err(format!("{item:?} was not printed as itself"));
        };
        let (at, end) = (screen.cursor_position(), x + item.span);
        let cells: Vec<Cell> = (x..end).map(|x| Cell::at(screen, y, x)).collect();
        let wide = |two: &[Cell]| matches!(two, [Cell::Wide(_), Cell::Rest]);
        let due = pieces(&item.text);
        let fits = cells.chunks(2).all(wide) && holds(&cells, &due);
        evidence::compared("printed cluster cells", &cells, &due, fits);
        evidence::compared(
            "cursor immediately after print",
            &at,
            &(y, end),
            at == (y, end),
        );
        if at != (y, end) || !fits {
            return Err(format!(
                "behind {item:?} printed at {:?} the cursor is at {at:?}, the cells are {cells:?}",
                (y, x)
            ));
        }
        Ok(())
    }

    /// The row's text: each cell's, a wide one's once.
    pub(super) fn text(&self, y: u16) -> String {
        let cells = self.cells(y);
        let texts = cells.iter().map(|cell| match cell {
            Cell::One(text) | Cell::Wide(text) => text,
            Cell::Rest => "",
            Cell::Never => " ",
        });
        texts.collect::<String>().trim_end_matches(' ').to_owned()
    }

    pub(super) fn texts(&self, rows: std::ops::Range<u16>) -> Vec<String> {
        rows.map(|y| self.text(y)).collect()
    }

    /// Where the cursor is shown.
    pub(super) fn cursor(&self) -> Option<(u16, u16)> {
        let hidden = self.screen.hide_cursor();
        (!hidden).then(|| self.screen.cursor_position())
    }

    /// The composer's row in a look at the composer.
    fn editor(&self) -> u16 {
        self.screen.cursor_position().0
    }

    /// The one row whose text is `fits`.
    fn row(&self, what: &str, fits: impl Fn(&str) -> bool) -> Result<u16, String> {
        let rows: Vec<u16> = (0..self.size().0)
            .filter(|y| fits(&self.text(*y)))
            .collect();
        match rows[..] {
            [row] => Ok(row),
            _ => Err(format!("{what} is on rows {rows:?}, one is due\n{self}")),
        }
    }

    fn has(&self, fits: impl Fn(&str) -> bool) -> bool {
        self.row("", fits).is_ok()
    }

    /// What of the clause's own text, or of a fallback, stands in `text`.
    fn own(&self, text: &str) -> Option<&str> {
        let marks = self.marks.iter().map(String::as_str);
        marks.chain(["<U+"]).find(|mark| text.contains(mark))
    }

    /// Whether the last of [`Look::events`] is shown: the status bar says so, or in the small frame, which has none, the last
    /// that has a line has it in the timeline.
    pub(super) fn follows(&self) -> bool {
        let events = self.events.borrow();
        let bar = |text: &str| text.contains("已跟到 ");
        if self.has(bar) {
            let last = events
                .last()
                .map(|event| format!("已跟到 {} ", event["seq"]));
            return last.is_some_and(|last| self.has(|text| text.contains(&last)));
        }
        let line = events.iter().rev().find_map(event_line);
        let first = line.and_then(|line| {
            let rows = wrapped(pieces(&line), self.size().1);
            rows.first().map(text_of)
        });
        first.is_some_and(|first| self.has(|text| text == first))
    }

    /// Whether `text` begins the composer's row, everywhere, and the cursor stands at `column` of it.
    fn composes(&self, text: &str, column: u16) -> bool {
        let Some((y, x)) = self.cursor() else {
            return false;
        };
        let pane = self.pane.as_ref().map(|rows| rows.get(usize::from(y)));
        x == column
            && self.text(y).starts_with(text)
            && pane.is_none_or(|row| row.is_some_and(|row| row.starts_with(text)))
    }
}

impl std::fmt::Display for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (rows, _) = self.size();
        let outer = self.texts(0..rows).join("\n");
        write!(f, "outer, cursor {:?}:\n{outer}", self.cursor())?;
        match &self.pane {
            Some(pane) => write!(f, "\npane:\n{}", pane.join("\n")),
            None => Ok(()),
        }
    }
}

/// What a row must be, from its first column to its last.
#[derive(Clone)]
pub(super) enum Row<'a> {
    /// These pieces from column 0, each whole in its columns, and blanks behind them.
    Is(Pieces),
    /// The row of an earlier look, cell by cell. One the test did not compute there either is [`asked`] more.
    As(&'a Look, u16),
    /// This text with other numbers in it: hoh's clock and counters. It is [`asked`] more.
    Counts(String),
    /// A row of hoh's own in the first look of a size: it is only [`asked`].
    Own,
}

fn blank(cell: &Cell) -> bool {
    matches!(cell, Cell::Never | Cell::One(" "))
}

/// Whether `cells` are `pieces` and then blanks. A piece is whole when the cells of its columns hold its text and no other: one
/// cell a column, a wide one with its second half, or for a cluster vt100 spreads several of them.
fn holds(cells: &[Cell], pieces: &Pieces) -> bool {
    let mut x = 0;
    for (text, span) in pieces {
        let (end, mut held) = (x + usize::from(*span), String::new());
        while x < end {
            let (part, columns) = match (cells.get(x), cells.get(x + 1)) {
                (Some(cell), _) if text == " " && blank(cell) => (" ", 1),
                (Some(Cell::One(part)), _) => (*part, 1),
                (Some(Cell::Wide(part)), Some(Cell::Rest)) => (*part, 2),
                _ => return false,
            };
            held.push_str(part);
            x += columns;
        }
        if x != end || held != *text {
            return false;
        }
    }
    cells[x..].iter().all(blank)
}

/// `text` with every number as one digit.
pub(super) fn uncounted(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim_end_matches(' ').chars() {
        if !c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('0') {
            out.push('0');
        }
    }
    out
}

/// What every row of `look` is asked that the test did not compute (`computed` has the others), and nothing else is (S3-24):
/// - no scalar of the clause's items, no other text of its own, and no `<U+` stand in it;
/// - nor does a `<U+` stand over its break to a row beside it: the last two characters of the one, the first two of the next;
/// - it is not blank above a row of the timeline that is not: hoh fills the timeline from its first row;
/// - the pane says the same as the outer terminal.
///
/// A wrong word of hoh's own in such a row is not seen (ADR-041).
fn asked(look: &Look, computed: &BTreeSet<u16>) -> Vec<String> {
    let rows = look.size().0;
    let outer = look.texts(0..rows);
    let mut wrong = Vec::new();
    for (name, texts) in [("outer", Some(&outer)), ("pane", look.pane.as_ref())] {
        let texts = texts.map_or(&[][..], Vec::as_slice);
        for (y, text) in (0..rows).zip(texts) {
            if let (false, Some(mark)) = (computed.contains(&y), look.own(text)) {
                wrong.push(format!(
                    "{name} row {y} is none the test computed and has {mark:?}: {text:?}"
                ));
            }
        }
        for (y, two) in (0..rows).zip(texts.windows(2)) {
            let ours = computed.contains(&y) && computed.contains(&(y + 1));
            if !ours && over_the_break(&two[0], &two[1]) {
                wrong.push(format!(
                    "{name} rows {y} and {} have a fallback over their break: {two:?}",
                    y + 1
                ));
            }
        }
    }
    let here = timeline(look).unwrap_or(0..rows);
    let last = here.clone().rfind(|y| !look.text(*y).is_empty());
    for y in here.start..last.unwrap_or(here.start) {
        if !computed.contains(&y) && outer[usize::from(y)].is_empty() {
            wrong.push(format!("outer row {y} is blank inside the timeline"));
        }
    }
    let pane = look.pane.iter().flatten();
    for ((y, got), due) in (0..rows).zip(pane).zip(&outer) {
        if !computed.contains(&y) && got.trim_end_matches(' ') != due {
            wrong.push(format!("pane row {y} must be {due:?}, is {got:?}"));
        }
    }
    wrong
}

/// Whether a fallback's `<U+` stands over the break between these two rows. A blank, hoh's bar and, before the second, the
/// mark of the selected row are not text.
fn over_the_break(above: &str, below: &str) -> bool {
    let text = |c: &char| !c.is_whitespace() && !['│', '|'].contains(c);
    let end: Vec<char> = above.chars().rev().filter(text).take(2).collect();
    let begin = below.trim_start_matches(['>', ' ']).chars().filter(text);
    let over: String = end.into_iter().rev().chain(begin.take(2)).collect();
    over.contains("<U+")
}

/// Every row of `look`, outer and pane, and the outer cursor, `None` when it must be hidden.
pub(super) fn judge(look: &Look, want: &[Row], cursor: Option<(u16, u16)>) -> Result<(), String> {
    let (mut wrong, mut known) = (Vec::new(), BTreeSet::new());
    let pane = look.pane.as_ref();
    let rows = (
        usize::from(look.size().0),
        pane.map_or(want.len(), Vec::len),
    );
    if rows != (want.len(), want.len()) {
        wrong.push(format!(
            "{} rows are due, outer and pane have {rows:?}",
            want.len()
        ));
    }
    for (y, row) in (0..look.size().0).zip(want) {
        let (cells, got) = (look.cells(y), look.text(y));
        let (fits, text) = match row {
            Row::Is(pieces) => {
                let text: String = pieces.iter().map(|(text, _)| text.as_str()).collect();
                (holds(&cells, pieces), text)
            }
            Row::As(other, at) => {
                let due = other.cells(*at);
                let same = |(a, b): (&Cell, &Cell)| a == b || (blank(a) && blank(b));
                let fits = cells.len() == due.len() && cells.iter().zip(&due).all(same);
                (fits, other.text(*at))
            }
            Row::Counts(due) => (uncounted(&got) == uncounted(due), due.clone()),
            Row::Own => (true, got.clone()),
        };
        if look.recording && !matches!(row, Row::Own) {
            evidence::compared("outer row and spans", &(y, &got), &(y, &text), fits);
        }
        let computed = match row {
            Row::Is(_) => true,
            Row::As(other, at) => other.computed.borrow().contains(at),
            Row::Counts(_) | Row::Own => false,
        };
        if computed {
            known.insert(y);
        }
        if !fits {
            // The cells too: the letters may be the same.
            let cells = &cells[..cells.len().min(12)];
            wrong.push(format!(
                "outer row {y} must be {text:?}, is {got:?}: {cells:?}.."
            ));
        }
        let Some(got) = pane.and_then(|pane| pane.get(usize::from(y))) else {
            continue;
        };
        let fits = match row {
            Row::Counts(..) => uncounted(got) == uncounted(&text),
            _ => got.trim_end_matches(' ') == text.trim_end_matches(' '),
        };
        if look.recording {
            evidence::compared("pane row", &(y, got), &(y, &text), fits);
        }
        if !fits {
            wrong.push(format!("pane row {y} must be {text:?}, is {got:?}"));
        }
    }
    wrong.extend(asked(look, &known));
    let is = look.cursor();
    if look.recording {
        evidence::compared("outer cursor", &is, &cursor, is == cursor);
    }
    if is != cursor {
        wrong.push(format!("the cursor must be at {cursor:?}, is at {is:?}"));
    }
    if wrong.is_empty() {
        look.computed.borrow_mut().append(&mut known);
        return Ok(());
    }
    Err(format!("{}\n{look}", wrong.join("\n")))
}

/// The first look of a size, before the clause has written anything there: hoh's own rows, whatever they say.
fn bare(look: &Look) -> Result<(), String> {
    let rows = vec![Row::Own; usize::from(look.size().0)];
    judge(look, &rows, look.cursor())
}

pub(super) type Judge<'a> = dyn Fn(&Look) -> Result<(), String> + 'a;

/// A client and the eyes on its terminal.
struct Seat {
    client: Client,
    eyes: Eyes,
    /// On a tmux path what the pane was given.
    tap: Option<PathBuf>,
    /// The host's last event in the last look at them.
    since: Option<u64>,
    /// Where hoh's own bytes begin behind a change of size that no look has judged yet, and the parts that were judged.
    changed: Option<usize>,
    judged: Vec<(usize, usize)>,
}

impl Seat {
    fn open(fixture: &Fixture, label: &str, rows: u16, marks: Vec<String>) -> R<Self> {
        let mut seat = Self::launch(fixture, label, rows, &[])?;
        seat.ready(fixture, rows)?;
        seat.eyes.marks = marks.into();
        Ok(seat)
    }

    /// hoh started, the pane tapped where there is one.
    fn launch(fixture: &Fixture, label: &str, rows: u16, extra: &[(&str, &str)]) -> R<Self> {
        let (world, run) = (&fixture.world, &fixture.run);
        let tap = world.root().join(format!("{label}.tap"));
        let tap = transport::active_kind().tmux().then_some(tap);
        let client = in_time("the client", WAIT, |_| {
            Client::launch_client(world, run, label, tap.as_deref(), rows, COLS, extra)
        })?;
        Ok(Self {
            client,
            eyes: Eyes::new(rows, COLS)?,
            tap,
            since: None,
            changed: None,
            judged: Vec::new(),
        })
    }

    fn ready(&mut self, fixture: &Fixture, rows: u16) -> R {
        in_time("the first frame", WAIT, |_| {
            self.client.wait_ready(&fixture.run, rows, COLS)
        })
    }

    fn deliver(&mut self, bytes: &[u8]) -> R {
        in_time("a key", WAIT, |_| self.client.deliver(bytes))
    }

    fn draft(&self, text: &str) -> R {
        in_time("the draft", WAIT, |_| self.client.wait_draft(text))
    }

    /// A key that ends hoh.
    fn leave(&mut self, bytes: &[u8]) -> R {
        in_time("the last key", WAIT, |_| self.client.leave(bytes))
    }

    /// hoh, or what wrapped it, has ended with `code`.
    fn finish(&mut self, code: i32) -> R {
        in_time("the end", WAIT, |_| self.client.finish_exit(code))
    }

    /// End hoh. What it drew first was judged at every size the terminal had but the first (S3-30).
    fn close(&mut self) -> R {
        let changes = self.eyes.sizes.len() - 1;
        let judged = self.judged.len();
        fail_ne!(
            judged,
            changes,
            format!("{changes} changes of size, {judged} judged")
        );
        in_time("the end", WAIT, |_| self.client.close())?;
        pictures::the_rest(&|| self.own(), &self.judged, Instant::now() + WAIT)
    }

    /// What hoh itself wrote so far: on a tmux path to the pane, elsewhere to the terminal.
    fn own(&self) -> R<Vec<u8>> {
        match &self.tap {
            Some(tap) => Ok(std::fs::read(tap)?),
            None => Ok(self.client.pty.output()),
        }
    }

    /// [`Eyes::rest`] at this client's terminal, and on a tmux path its pane.
    fn look(&mut self, what: &str, there: impl Fn(&Look) -> bool, judge: &Judge) -> R<Look> {
        let client = &self.client;
        let pane = |end| {
            let pane = super::tmux::capture_pane(client, end)?;
            judge_pane(transport::active_kind().tmux(), pane.as_deref())?;
            Ok(pane)
        };
        let end = Instant::now() + WAIT;
        let look = self.eyes.rest(&|| client.pty.output(), &pane, &there, end);
        let mut look = look.map_err(|e| format!("{what}: {e}"))?;
        look.check(what, judge)
            .map_err(|e| format!("{what}: {e}"))?;
        // The first behind a change of size: what hoh drew before the output came to rest (S3-30).
        if let Some(from) = self.changed.take() {
            let since = self.since.ok_or("no look before the change of size")?;
            let anew = pictures::judged(&|| self.own(), (from, since), &look, judge, end);
            evidence::compared(
                "first redraw after resize",
                &anew.is_ok(),
                &true,
                anew.is_ok(),
            );
            let anew = anew.map_err(|e| format!("{what}: {e}"))?;
            evidence::file("redraw.pty.bin", anew.bytes.as_slice());
            self.judged.push((from, from + anew.bytes.len()));
            look.anew = Some(Rc::new(anew));
        }
        Ok(look)
    }

    /// [`Seat::look`] once hoh shows everything the host has recorded by then, which the look holds for the judge (S3-26).
    fn followed(
        &mut self,
        fixture: &Fixture,
        what: &str,
        there: impl Fn(&Look) -> bool,
        judge: &Judge,
    ) -> R<Look> {
        let sql = "SELECT seq, kind, payload_json FROM events ORDER BY seq";
        let there = |look: &Look| {
            let Ok(events) = fixture.world.rows(sql) else {
                return false;
            };
            look.events.replace(events);
            there(look) && look.follows()
        };
        let look = self.look(what, there, judge)?;
        evidence::rows(sql, &look.events.borrow());
        self.since = look.events.borrow().last().and_then(|e| e["seq"].as_u64());
        Ok(look)
    }

    /// [`Seat::followed`] at an empty composer.
    fn settled(&mut self, fixture: &Fixture, judge: &Judge) -> R<Look> {
        let there = |look: &Look| look.composes(">", 2);
        self.followed(fixture, "every event of the host", there, judge)
    }

    /// Give the terminal, and on a tmux path the pane, another size from the next byte on.
    fn resize(&mut self, rows: u16, cols: u16) -> R {
        evidence::action(format!("resize to {cols}x{rows}"));
        if let Some(sup) = &self.client.supervision {
            // `latest` would give the pane its first size back with the client's next SIGWINCH.
            sup.tmux(&["set-option", "-w", "-t", "s3b:0", "window-size", "manual"])?;
        }
        // Nothing comes for the whole of QUIET, all of it is read, and nothing comes while the size changes: else nobody knows
        // for which size a byte was written (S3-21).
        let (pty, end) = (&self.client.pty, Instant::now() + WAIT);
        let (mut from, mut since) = (pty.output().len(), Instant::now());
        loop {
            let mut rests = false;
            if since.elapsed() >= QUIET {
                in_time("the output", WAIT, |limit| pty.drained(limit))?;
                rests = pty.output().len() == from;
            }
            if Instant::now() >= end {
                return Err("the output does not rest before a resize".into());
            }
            if rests {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            let now = pty.output().len();
            if now != from {
                (from, since) = (now, Instant::now());
            }
        }
        // The same moment in hoh's own bytes: what stands before its first clear there it wrote for the old size.
        let own = match self.tap {
            Some(_) => self.own()?.len(),
            None => from,
        };
        if self.changed.replace(own).is_some() {
            return Err("two changes of size and no look between them".into());
        }
        pty.resize(rows, cols)?;
        came(rows, &String::from_utf8_lossy(&pty.output()[from..]))?;
        self.eyes.sizes.push((from, rows, cols));
        if let Some(sup) = &self.client.supervision {
            let (x, y) = (cols.to_string(), rows.to_string());
            // The client first, which ssh may tell late: else its redraw comes behind the window's, for the old size.
            let size = "#{client_width} #{client_height}";
            until("the new size of tmux's client", || {
                let got = sup.tmux(&["list-clients", "-t", "s3b", "-F", size])?;
                let there = got.is_none_or(|got| got.trim() == format!("{x} {y}"));
                Ok(there.then_some(()))
            })?;
            sup.tmux(&["resize-window", "-t", "s3b", "-x", &x, "-y", &y])?;
            let size = "#{pane_width} #{pane_height}";
            let got = sup.tmux(&["display-message", "-p", "-t", "s3b:0.0", size])?;
            if transport::active_kind().tmux()
                && got.as_deref().map(str::trim) != Some(&format!("{x} {y}"))
            {
                return Err(format!("the pane is {got:?}, asked {x} {y}").into());
            }
        }
        Ok(())
    }

    /// A key, and the draft it must leave.
    fn key(&mut self, bytes: &[u8], draft: &str) -> R {
        self.deliver(bytes)?;
        self.draft(draft)
    }

    /// The look after `key`, which leaves `draft` in the composer and the cursor at `column`: that row is the draft, whole,
    /// with blanks behind it, and every other row is what it was in `before`.
    fn edit(&mut self, before: &Look, key: &str, draft: &str, column: u16) -> R<Look> {
        self.key(key.as_bytes(), draft)?;
        let (text, at) = (format!("> {draft}"), before.editor());
        let want = but(before, at, pieces(&text));
        let there = |look: &Look| look.composes(text.trim_end(), column);
        self.look(&text, there, &|look| judge(look, &want, Some((at, column))))
    }

    /// `judge` must refuse `look` with one thing changed: `outer` written over the outer terminal, and in the pane `new` for
    /// `old`. Each alone, so that neither screen's fault can hide behind the other's.
    fn refuses(&self, look: &Look, outer: &str, (old, new): (&str, &str), judge: &Judge) -> R {
        let stream = self.client.pty.output();
        let wrong = self
            .eyes
            .altered(&stream, look, &format!("\x1b7{outer}\x1b8"))?;
        fail_if!(
            judge(&wrong).is_ok(),
            format!("accepted with {outer:?} on it:\n{wrong}")
        );
        let mut wrong = self.eyes.altered(&stream, look, "")?;
        judge(&wrong).map_err(|e| format!("the look itself, made again: {e}"))?;
        if let Some(pane) = &mut wrong.pane {
            let row = pane.iter_mut().find(|row| row.contains(old));
            let row = row.ok_or_else(|| format!("no {old:?} in the pane"))?;
            *row = row.replacen(old, new, 1);
            let accepts_pane = judge(&wrong).is_ok();
            fail_if!(
                accepts_pane,
                format!("accepted with {new:?} for {old:?} in the pane")
            );
        }
        Ok(())
    }
}

/// A row the test computed.
pub(super) fn words(text: &str) -> Row<'static> {
    Row::Is(pieces(text))
}

/// `look`, but for the row at `y`.
fn but<'a>(look: &'a Look, y: u16, row: Pieces) -> Vec<Row<'a>> {
    let mut want: Vec<Row> = (0..look.size().0).map(|y| Row::As(look, y)).collect();
    // hoh's clock ticks on its own.
    if let Ok(clock) = look.row("the clock", |text| text.contains("elapsed ")) {
        want[usize::from(clock)] = Row::Counts(look.text(clock));
    }
    want[usize::from(y)] = Row::Is(row);
    want
}

/// The rows between the team's and the status bar's.
pub(super) fn timeline(look: &Look) -> Result<std::ops::Range<u16>, String> {
    let team = look.row("the team's last row", |text| text.contains(" 个职位 · "))?;
    let status = look.row("the status bar", |text| text.contains("│ implement/"))?;
    Ok(team + 1..status)
}

/// As much of the end of `rows` as the timeline `here` has room for, blank rows below them where there are fewer, and the
/// input's `card` on its row.
fn placed<'a>(
    mut rows: Vec<Row<'a>>,
    here: &std::ops::Range<u16>,
    card: Option<(u16, Pieces)>,
) -> Result<Vec<Row<'a>>, String> {
    let room = here.len() - usize::from(card.is_some());
    let mut rows = rows.split_off(rows.len().saturating_sub(room));
    rows.resize_with(room, || words(""));
    if let Some((at, card)) = card {
        if !here.contains(&at) {
            return Err(format!("the card is on row {at}, not in {here:?}"));
        }
        rows.insert(usize::from(at - here.start), Row::Is(card));
    }
    Ok(rows)
}

/// The line hoh draws for an event of the host in the timeline: its number, its kind, and what an attempt's says beside. An
/// input's move is its card, and the text sent is the echo: they have none.
pub(super) fn event_line(event: &Value) -> Option<String> {
    let payload: Value = serde_json::from_str(event["payload_json"].as_str()?).ok()?;
    let (kind, of) = (event["kind"].as_str()?, |field: &str| {
        payload[field].as_str().unwrap_or("?").to_owned()
    });
    let head = format!("#{} {kind}", event["seq"]);
    match kind {
        "input.moved" => None,
        "public.message" if payload["speaker"] == "user" => None,
        "attempt.moved" => Some(format!(
            "{head} {} {}→{} task {}",
            of("attempt_id"),
            of("from"),
            of("to"),
            of("task_id")
        )),
        "attempt.tracking" if payload["tracking"] == "proc" => Some(format!(
            "{head}：{} 的进程跟踪降级为 proc（{}）",
            of("attempt_id"),
            of("reason")
        )),
        _ => Some(head),
    }
}

/// What the host knows of the one input sent: its card, now and once its turn has ended unanswered.
struct Sent {
    cards: [String; 2],
}

/// Whether the host has written the last event of the input's turn.
const OVER: &str = "SELECT count(*) > 0 FROM events WHERE kind='supervisor.horizon' \
     AND seq > (SELECT seq FROM events WHERE kind='input.rejected')";
/// Until then.
pub(super) fn over(world: &world::World, limit: Duration) -> R {
    in_time("the end of the input's turn", limit, |limit| {
        world.wait(OVER, "1", limit)
    })
}

const RECEIPT: &str = "已排队 · 已接受";
const UNANSWERED: &str = "输入未应用：empty_answer";

impl Sent {
    /// Once the host has delivered it.
    fn of(fixture: &Fixture) -> R<Self> {
        let delivered = "SELECT count(*) FROM events WHERE kind='input.delivered'";
        in_time("the input's delivery", WAIT, |limit| {
            fixture.world.wait(delivered, "1", limit)
        })?;
        let id = fixture.world.query("SELECT input_id FROM input_queue")?;
        Ok(Self {
            cards: [("DELIVERED", ""), ("REJECTED", " reason=empty_answer")].map(|(now, why)| {
                format!("输入 {id} QUEUED→{now} role=commander epoch=1 boundary=无{why}")
            }),
        })
    }

    /// Whether the input's turn had ended, without an answer, when `look` was taken.
    fn ended(look: &Look) -> bool {
        let events = look.events.borrow();
        events.iter().any(|event| event["kind"] == "input.rejected")
    }

    /// The card as `look` must show it, whole or cut to its row.
    fn card(&self, look: &Look) -> Pieces {
        cut(&self.cards[usize::from(Self::ended(look))], look.size().1)
    }

    /// The timeline before the input, as it was in `before`.
    fn known(before: &Look) -> Result<Vec<Row<'_>>, String> {
        let there = timeline(before)?;
        let last = there.clone().rfind(|y| !before.text(*y).is_empty());
        let last = last.ok_or("nothing in the timeline before the input")?;
        Ok((there.start..=last).map(|y| Row::As(before, y)).collect())
    }

    /// The whole timeline of `look`: the `known` rows, which `since` has all of; the lines of what the host has recorded
    /// after it, by the host's own list and not by the look (S3-26); the `echo`; and what hoh says of the input. Two seconds
    /// after the input the host gives its Commander a turn (`supervise::QUIET`), which the scripted one leaves unanswered.
    fn rows<'a>(
        look: &Look,
        mut known: Vec<Row<'a>>,
        since: &Look,
        echo: &[Row<'a>],
    ) -> Result<Vec<Row<'a>>, String> {
        let last = since.events.borrow().last().and_then(|e| e["seq"].as_u64());
        let last = last.ok_or("a look without the host's events")?;
        let events = look.events.borrow();
        let new = events.iter().filter(|e| e["seq"].as_u64() > Some(last));
        let lines = new.filter_map(event_line);
        known.extend(
            lines
                .flat_map(|line| wrapped(pieces(&line), look.size().1))
                .map(Row::Is),
        );
        known.extend_from_slice(echo);
        if Self::ended(look) {
            known.push(words(UNANSWERED));
        }
        known.push(words(RECEIPT));
        Ok(known)
    }

    /// The screen `after`, from the one `before` it at the same size: as much of the end of `rows` as there is room for, the
    /// input's card on one row of it (or, `pushed` out by them, on none); the composer empty; all else as it was, but for
    /// hoh's counters.
    fn screen<'a>(
        &self,
        before: &'a Look,
        after: &Look,
        rows: Vec<Row<'a>>,
        pushed: bool,
    ) -> Result<Vec<Row<'a>>, String> {
        let here = timeline(after)?;
        let (card, text) = (self.card(after), text_of(&self.card(after)));
        let card = match after.row("the input's card", |row| row == text) {
            Err(_) if pushed && !after.to_string().contains(&text) => None,
            at => Some((at?, card)),
        };
        let mut want: Vec<Row> = (0..here.start).map(|y| Row::As(before, y)).collect();
        want.extend(placed(rows, &here, card)?);
        want.extend((here.end..after.size().0).map(|y| Row::Counts(before.text(y))));
        want[usize::from(before.editor())] = words("> ");
        Ok(want)
    }

    /// `after` is `before` and the input in it, drawn as `echo`.
    fn judge<'a>(&self, before: &'a Look, after: &Look, echo: &[Row<'a>]) -> Result<(), String> {
        let rows = Self::rows(after, Self::known(before)?, before, echo)?;
        judge(
            after,
            &self.screen(before, after, rows, false)?,
            before.cursor(),
        )
    }

    /// The lines that stand broken into the timeline's rows of `look`, without the card. A row that does not begin as a line
    /// of hoh's does goes on the one above it; breaking the lines again must give the same rows.
    fn lines(&self, look: &Look) -> Result<Vec<String>, String> {
        let mut rows = look.texts(timeline(look)?);
        let card = text_of(&self.card(look));
        rows.retain(|row| *row != card);
        let begins =
            |row: &str| row.starts_with(['#', ' ', '你']) || [RECEIPT, UNANSWERED].contains(&row);
        let mut lines: Vec<String> = Vec::new();
        for row in &rows {
            match lines.last_mut() {
                Some(line) if !begins(row) => *line = format!("{line} {row}"),
                _ => lines.push(row.clone()),
            }
        }
        let again = lines
            .iter()
            .flat_map(|line| wrapped(pieces(line), look.size().1));
        if again.map(|row| text_of(&row)).ne(rows.iter().cloned()) {
            return Err(format!("the lines are not {lines:#?}\n{look}"));
        }
        Ok(lines)
    }
}

/// Send the draft and look once the host has it and hoh shows it: `before`, and the input in it, drawn as `echo`.
fn send(
    seat: &mut Seat,
    fixture: &Fixture,
    text: &str,
    before: &Look,
    echo: &[Row<'static>],
) -> R<(Look, Sent)> {
    seat.key(b"\r", "")?;
    in_time("one command", WAIT, |_| seat.client.bound_count(1))?;
    in_time("the input", WAIT, |_| fixture.sent(text, 1))?;
    let sent = Sent::of(fixture)?;
    let after = seat.settled(fixture, &|look| sent.judge(before, look, echo))?;
    Ok((after, sent))
}

/// The last event `look` shows as followed.
fn shown_seq(look: &Look) -> R<String> {
    let row = look.row("the followed event", |text| text.contains("已跟到 "))?;
    let text = look.text(row);
    let (_, rest) = text.split_once("已跟到 ").ok_or("the followed event")?;
    Ok(rest.chars().take_while(char::is_ascii_digit).collect())
}

/// The rows of the timeline's echo of `text` in `cols` columns.
fn echo_rows(text: &str, cols: u16) -> Vec<Row<'static>> {
    let rows = wrapped(pieces(&format!("你：{text}")), cols);
    rows.into_iter().map(Row::Is).collect()
}

fn docs() -> R {
    const SIZE: (u16, u16) = (100, 200);
    let paragraph = docs_paragraph()?;
    let glyphs = ui_glyphs()?.concat();
    // A fallback would otherwise become its own expected echo. Require both sources verbatim
    // before opening a terminal, including any trailing spaces in the paragraph.
    for source in [&paragraph, &glyphs] {
        let drawn: String = pieces(source).into_iter().map(|(text, _)| text).collect();
        assert_eq!(&drawn, source, "docs03 must not contain a fallback");
    }
    let body = format!("{paragraph}\n{glyphs}");
    // hoh's own words have these characters too, but no four of them in this order, but for words like `mode`.
    let chars: Vec<char> = body.chars().collect();
    let marks = (chars.windows(4)).filter(|run| run.iter().any(|c| !c.is_ascii()));
    let marks = marks.map(String::from_iter).collect();
    let fixture = in_time("the host", WAIT, |_| Fixture::new())?;
    let mut seat = Seat::open(&fixture, "s3-docs", ROWS, marks)?;
    let small = seat.settled(&fixture, &bare)?;
    // Tall and wide enough for the paragraph and the whole glyph list on one screen.
    seat.resize(SIZE.0, SIZE.1)?;
    let before = seat.settled(&fixture, &bare)?;
    pictures::refuses(&before, &small, &bare)?;
    seat.key(format!("\x1b[200~{body}\x1b[201~").as_bytes(), &body)?;
    let echo = echo_rows(&body, SIZE.1);
    let (after, sent) = send(&mut seat, &fixture, &body, &before, &echo)?;
    let check = |look: &Look| sent.judge(&before, look, &echo);
    let first: String = paragraph.chars().take(1).collect();
    seat.refuses(&after, "\x1b[1;1H|", (&first, "|"), &check)?;
    seat.close()
}

fn paste_two_crlf() -> R {
    let fixture = in_time("the host", WAIT, |_| Fixture::new())?;
    let marks = ["line1", "line2"].map(str::to_owned).to_vec();
    let mut seat = Seat::open(&fixture, "s3-paste", ROWS, marks)?;
    let before = seat.settled(&fixture, &bare)?;
    let editor = before.editor();
    seat.client.no_bound_commands()?; // CR LF inside a paste joins as LF.
    seat.key(b"\x1b[200~line1\r\nline2\x1b[201~", "line1\nline2")?;
    // The composer has one row and shows the line the cursor is on.
    let want = but(&before, editor, pieces("> line2"));
    let pasted = |look: &Look| judge(look, &want, Some((editor, 7)));
    let there = |look: &Look| look.composes("> line2", 7);
    seat.look("the pasted lines", there, &pasted)?;
    seat.client.no_bound_commands()?;
    // The timeline of today draws a text's lines one behind the other (`canvas::rows` has no row for a line break); that
    // the break is in the text sent is what `Fixture::sent` has asked the host.
    let echo = echo_rows("line1\nline2", COLS);
    let (after, sent) = send(&mut seat, &fixture, "line1\nline2", &before, &echo)?;
    let check = |look: &Look| sent.judge(&before, look, &echo);
    seat.refuses(&after, "\x1b[1;1H|", ("line2", "line2 line2"), &check)?;
    seat.close()
}

fn backspace_wide() -> R {
    let cluster = &picked()?.wide;
    let (glyph, span) = (cluster.text.as_str(), cluster.span);
    let fixture = in_time("the host", WAIT, |_| Fixture::new())?;
    let mut seat = Seat::open(&fixture, "s3-bs", ROWS, scalars(&[cluster]))?;
    seat.eyes.watch = Some(cluster.clone());
    let empty = seat.settled(&fixture, &bare)?;
    let editor = empty.editor();
    let whole = format!("ab{glyph}");
    let typed = seat.edit(&empty, &whole, &whole, 4 + span)?;
    typed.printed(&empty, cluster, (editor, 4))?;
    let deleted = seat.edit(&typed, "\x7f", "ab", 4)?;
    let want = || but(&typed, editor, pieces("> ab"));
    let left = |look: &Look| judge(look, &want(), Some((editor, 4)));
    // What a deletion may leave behind: a blank of two columns where the cluster was, a half of it, another row's cell.
    let half: String = glyph.chars().skip(1).collect();
    for outer in [
        format!("\x1b[{};5H\u{3000}", editor + 1),
        format!("\x1b[{};5H{half}", editor + 1),
        format!("\x1b[{editor};27H{half}"),
    ] {
        seat.refuses(&deleted, &outer, ("> ab", "> ab\u{3000}"), &left)?;
    }
    let cleared = seat.edit(&deleted, "\x03", "", 2)?;
    let whole = format!("{glyph}ab");
    let typed = seat.edit(&cleared, &whole, &whole, 4 + span)?;
    // Delete starts from a look in which the cluster stands whole behind the cursor.
    let home = seat.edit(&typed, "\x1b[H", &whole, 2)?;
    seat.edit(&home, "\x1b[3~", "ab", 2)?;
    seat.close()
}

/// Rows for the whole timeline of [`submit_bytes`], whatever the host still adds: the block stays in sight, open or folded.
const TALL: u16 = 60;

/// Text typed, sent, its bytes copied from the block the host has with `y`; the time from that key to the receipt.
/// With `idle` there is no `y`: the block stays open that long and no key comes at all, then it is folded and hoh ends (S3-27).
fn submit_bytes(idle: Option<Duration>) -> R<Duration> {
    let items = picked()?;
    let clusters = [&items.wide, &items.combining, &items.fallback];
    let typed: String = clusters.iter().map(|item| item.text.as_str()).collect();
    // The typed line is a block of its own (AC-015-03); what is copied here is another's, which the host serves.
    let original = format!("{typed}\n{COPY_TAIL}");
    let fixture = in_time("the host", WAIT, |_| Fixture::new())?;
    let block = serve_assistant_block(&fixture, &original)?;
    let mut marks = scalars(&clusters);
    marks.push(COPY_TAIL.to_owned());
    let mut seat = Seat::open(&fixture, "s3-submit", TALL, marks)?;
    // The block's row in the list, the last one of the timeline before anything is typed.
    let title = |mark: &str, served: &str| {
        let head = format!("{mark}助手 developer · #{served} public.message ");
        pieces(&format!("{head}{typed}<C0:0A>{COPY_TAIL}"))
    };
    let opening = |look: &Look| {
        let mut want = vec![Row::Own; usize::from(look.size().0)];
        let served = shown_seq(look).map_err(|e| e.to_string())?;
        want[usize::from(timeline(look)?.end - 1)] = Row::Is(title("", &served));
        judge(look, &want, look.cursor())
    };
    let before = seat.settled(&fixture, &opening)?;
    let editor = before.editor();
    let served = shown_seq(&before)?;
    let line = pieces(&format!("> {typed}"));
    let end = Some((editor, line.iter().map(|(_, span)| span).sum()));
    seat.key(typed.as_bytes(), &typed)?;
    seat.client.no_bound_commands()?;
    let want = but(&before, editor, line);
    seat.look("the typed line", |look| look.cursor() == end, &|look| {
        judge(look, &want, end)
    })?;
    let echo = echo_rows(&typed, COLS);
    let (_, sent) = send(&mut seat, &fixture, &typed, &before, &echo)?;
    // While a block is selected the page stays where it is, and what the host adds then is not seen: it adds all of it before.
    over(&fixture.world, WAIT)?;
    seat.settled(&fixture, &|look| sent.judge(&before, look, &echo))?;
    // In the list the block's row has `mark`, `under` stands below it, and the sent text is drawn as `echo`.
    let last = "> 焦点 list";
    let shown = |look: &Look,
                 mark: &str,
                 under: &[Row<'static>],
                 echo: &[Row<'static>]|
     -> Result<(), String> {
        let mut known = Sent::known(&before)?;
        known.pop();
        known.push(Row::Is(title(mark, &served)));
        known.extend_from_slice(under);
        let mut rows = Sent::rows(look, known, &before, echo)?;
        rows.push(words(last));
        judge(look, &sent.screen(&before, look, rows, true)?, None)
    };
    let list = |look: &Look, mark: &str, under: &[Row<'static>]| shown(look, mark, under, &echo);
    // The served block selected in the list, then open: the two states before the key.
    seat.deliver(b"\t")?;
    let there = |look: &Look| look.has(|text| text == last);
    seat.followed(&fixture, "the list", there, &|look| list(look, "", &[]))?;
    // The newest block first: the text that was just sent; the served one is before it.
    let chosen = wrapped(pieces(&format!("> 你：{typed}")), COLS);
    let chosen: Vec<_> = chosen.into_iter().map(Row::Is).collect();
    seat.deliver(b"\x1b[A")?;
    let there = |look: &Look| look.has(|text| text.starts_with("> 你："));
    seat.followed(&fixture, "the sent text", there, &|look| {
        shown(look, "", &[], &chosen)
    })?;
    seat.deliver(b"\x1b[A")?;
    let there = |look: &Look| look.has(|text| text.starts_with("> 助手 developer"));
    seat.followed(&fixture, "the served block", there, &|look| {
        list(look, "> ", &[])
    })?;
    let sha = world::sha256_hex(original.as_bytes());
    let exports = fixture.world.project().join(".hoh/exports");
    let file = exports.join(format!("{sha}.txt")).display().to_string();
    let head = format!("  展开 message {block} · Space 折叠 · Esc 返回");
    let open = [&head, &format!("  {typed}"), &format!("  {COPY_TAIL}")].map(|row| words(row));
    let receipt = [
        format!("  copied to file {file}"),
        format!("  sha256 {sha}"),
        format!("  bytes {}", original.len()),
    ];
    let receipt = receipt.iter().flat_map(|row| wrapped(pieces(row), COLS));
    let copied = [&open[..], &receipt.map(Row::Is).collect::<Vec<_>>()].concat();
    seat.deliver(b"\r")?;
    let there = |look: &Look| look.has(|text| text == head);
    let opened = seat.followed(&fixture, "the open block", there, &|look| {
        list(look, "> ", &open)
    })?;
    // Known before the key: the block is open, nothing says that it was copied, and there is no export.
    exported(&exports, None)?;
    let key = Instant::now();
    if let Some(idle) = idle {
        // Not a key, not even one that does nothing: whatever copies of itself while the block is open has its time.
        while key.elapsed() < idle {
            seat.followed(&fixture, "still open", there, &|look| {
                list(look, "> ", &open)
            })?;
            exported(&exports, None)?;
        }
        seat.deliver(b" ")?;
        let folded = |look: &Look| !look.has(|text| text == head);
        seat.followed(&fixture, "the folded block", folded, &|look| {
            list(look, "> ", &[])
        })?;
        exported(&exports, None)?;
        seat.deliver(b"\x03")?;
        seat.leave(b"\r")?;
        seat.finish(0)?;
        exported(&exports, None)?;
        // Nor was there a receipt between two looks.
        if copied_since(&opened, &seat.client.pty.output())? {
            return Err("a receipt without its key".into());
        }
        return Ok(idle);
    }
    seat.deliver(b"y")?;
    let there = |look: &Look| look.has(|text| text.starts_with("  bytes "));
    let done = seat.followed(&fixture, "the receipt", there, &|look| {
        list(look, "> ", &copied)
    })?;
    let took = key.elapsed();
    exported(&exports, Some((&file, original.as_bytes())))?;
    fail_if!(
        !copied_since(&opened, &seat.client.pty.output())?,
        "a receipt is not found in the bytes"
    );
    fail_if!(
        list(&done, "> ", &open).is_ok() || list(&opened, "> ", &copied).is_ok(),
        "the receipt makes no difference to the judge"
    );
    let path = transport::active_kind().id();
    eprintln!("S3_CAPTURE submit {path} y {block} sha256 {sha} after {took:?}");
    seat.close()?;
    Ok(took)
}

/// Whether any screen `stream` made after `look`, at a terminal of its size, had a receipt.
fn copied_since(look: &Look, stream: &[u8]) -> R<bool> {
    let (rows, cols) = look.size();
    let mut eyes = Eyes::new(rows, cols)?;
    eyes.feed(&stream[..look.at])?;
    let ends = (look.at..stream.len()).filter(|at| stream[*at] == 0x1b);
    for end in ends.chain([stream.len()]) {
        eyes.feed(&stream[..end])?;
        if eyes.parser.screen().contents().contains("copied to file") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// S3-14, S3-27: `y` is what copies. The same run without it, open three times as long as `y` needed, then folded, then ended,
/// has no export and no receipt. A copy for any other hidden reason, just when `y` is pressed, is not found out (ADR-041).
pub(crate) fn nothing_is_copied_without_its_key() -> R {
    let took = submit_bytes(None)?;
    let idle = (took * 3).max(Duration::from_secs(3));
    submit_bytes(Some(idle))?;
    eprintln!("S3_WITHOUT_Y {idle:?}, with it {took:?}");
    Ok(())
}

/// The files in the project's `.hoh/exports` are this one with these bytes, or none. The product publishes by rename (CR-028
/// D7): a temporary file left there is one too many.
fn exported(dir: &Path, want: Option<(&str, &[u8])>) -> R {
    let found = if dir.exists() {
        crate::pty::tree(dir)?
    } else {
        Vec::new()
    };
    let due: Vec<_> = want
        .iter()
        .map(|(name, bytes)| (name.into(), bytes.to_vec()))
        .collect();
    fail_ne!(
        found,
        due,
        format!("the exports are {found:?}, due are {due:?}")
    );
    Ok(())
}

/// An assistant `public.message` the host stores before the TUI attaches, so the backfill draws it.
fn serve_assistant_block(fixture: &Fixture, text: &str) -> R<String> {
    let attempt = fixture.attempt.first().ok_or("no developer attempt")?;
    let attempt_id = attempt["attempt_id"].as_str().ok_or("attempt_id")?;
    let epoch_text = fixture.world.query(&format!(
        "SELECT role_epoch FROM attempts WHERE attempt_id={}",
        super::quote(attempt_id)
    ))?;
    let epoch: i64 = epoch_text
        .parse()
        .map_err(|_| format!("role_epoch {epoch_text:?}"))?;
    if epoch <= 0 {
        return Err(format!("role_epoch {epoch} is not a live attempt").into());
    }
    let part = hoh_core::public_output::PublicPart {
        native_stream: "claude".into(),
        native_item_id: "s3-copy".into(),
        part: 0,
        received_offset: 0,
        block_key: "s3-copy".into(),
        stream: "text".into(),
        first_offset: 0,
        kind: hoh_core::public_output::PublicKind::Message,
        speaker: Some("assistant".into()),
        name: None,
        text: text.to_owned(),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: true,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    };
    let host = fixture.host.as_ref().ok_or("host")?;
    let seq = fixture
        .runtime
        .block_on(host.store().record_public(attempt_id, epoch, part))
        .map_err(|e| format!("record_public: {e}"))?;
    if seq.is_none() {
        return Err("record_public wrote no event".into());
    }
    Ok(hoh_core::public_output::PublicPart::block_id(
        attempt_id, "claude", "s3-copy",
    ))
}

/// With `late` it ends at the small frame, once the host's later events stand in it: each row blanked in turn is refused.
fn move_resize(late: bool) -> R {
    let cluster = &picked()?.wide;
    let (glyph, span) = (cluster.text.as_str(), cluster.span);
    let line = format!("{}{glyph}", "a".repeat(60));
    let marks = [scalars(&[cluster]), vec!["a".repeat(9)]].concat();
    let fixture = in_time("the host", WAIT, |_| Fixture::new())?;
    let mut seat = Seat::open(&fixture, "s3-move", ROWS, marks)?;
    seat.eyes.watch = Some(cluster.clone());
    let empty = seat.settled(&fixture, &bare)?;
    // The cluster's first and last column before the move and after it: [`holds`] counts them from the row's first.
    let typed = seat.edit(&empty, glyph, glyph, 2 + span)?;
    let home = seat.edit(&typed, "\x1b[H", glyph, 2)?;
    let moved = seat.edit(&home, "x", &format!("x{glyph}"), 3)?;
    typed.printed(&empty, cluster, (typed.editor(), 2))?;
    moved.printed(&home, cluster, (typed.editor(), 3))?;
    seat.edit(&moved, "\x03", "", 2)?;

    const WIDE: (u16, u16) = (40, 100);
    const NARROW: (u16, u16) = (30, 40);
    seat.resize(WIDE.0, WIDE.1)?;
    let before = seat.settled(&fixture, &bare)?;
    seat.key(format!("\x1b[200~{line}\x1b[201~").as_bytes(), &line)?;
    let echo = echo_rows(&line, WIDE.1);
    let (first, sent) = send(&mut seat, &fixture, &line, &before, &echo)?;
    let echoed = first.row("the echo", |text| text.starts_with("你："))?;
    first.printed(&before, cluster, (echoed, 4 + 60))?;
    let editor = before.editor();
    let at_first = |look: &Look| sent.judge(&before, look, &echo);

    // Narrower than the line. hoh shows its small frame: a title, the timeline, the composer, a hint. The timeline is the
    // end of the lines of the wide one, broken anew, and the input's card, which alone is cut to its row.
    let mut lines = sent.lines(&first)?;
    let tail = lines.iter().rposition(|line| line.starts_with("你："));
    lines.truncate(tail.ok_or("no echo in the wide look")?);
    let known = lines.iter().flat_map(|l| wrapped(pieces(l), NARROW.1));
    let known: Vec<Row> = known.map(Row::Is).collect();
    let broken = echo_rows(&line, NARROW.1);
    let last = NARROW.0 - 1;
    let at_narrow = |look: &Look| -> Result<(), String> {
        let card = sent.card(look);
        let at = look.row("the input's card", |text| text == text_of(&card))?;
        let mut want = vec![words("窗口过小")];
        let here = 1..last - 1;
        let rows = Sent::rows(look, known.clone(), &first, &broken)?;
        want.extend(placed(rows, &here, Some((at, card)))?);
        want.extend(["> ", "输入 / Ctrl+C退出"].map(words));
        judge(look, &want, Some((last - 1, 2)))
    };
    seat.resize(NARROW.0, NARROW.1)?;
    // Then hoh draws for the size before the host's turn, and is looked at after it.
    late.then(|| over(&fixture.world, WAIT)).transpose()?;
    let echoed = |look: &Look| look.composes(">", 2) && look.has(|text| text.starts_with("你："));
    let narrow = seat.followed(&fixture, "the line in two rows", echoed, &at_narrow)?;
    if late {
        let there = |look: &Look| echoed(look) && look.has(|text| text == UNANSWERED);
        let look = seat.followed(&fixture, "the late rows", there, &at_narrow)?;
        eprintln!("S3_LATE {look}");
        let rows: Vec<u16> = (0..NARROW.0)
            .filter(|y| !look.text(*y).is_empty())
            .collect();
        assert_eq!(rows.len(), usize::from(NARROW.0), "the frame is full");
        let blank = |y: &u16| {
            seat.refuses(
                &look,
                &format!("\x1b[{};1H\x1b[2K", y + 1),
                ("", ""),
                &at_narrow,
            )
        };
        let left: Vec<u16> = rows.into_iter().filter(|y| blank(y).is_err()).collect();
        assert!(left.is_empty(), "blank and accepted: rows {left:?}");
        return seat.close();
    }

    let at_last = |look: &Look| {
        at_first(look)?;
        // As it was, if the host has nothing new since.
        let want = but(&first, editor, pieces("> "));
        match (shown_seq(look), shown_seq(&first)) {
            (Ok(now), Ok(then)) if now != then => Ok(()),
            _ => judge(look, &want, Some((editor, 2))),
        }
    };
    seat.resize(WIDE.0, WIDE.1)?;
    let again = seat.settled(&fixture, &at_last)?;

    // What a resize may leave behind: a half of the cluster on the row below, where the narrow line ended, beside it, or
    // far from it in a look at that size before the line was there.
    let half: String = glyph.chars().skip(1).collect();
    let looks: [(&Look, &str, &Judge); 4] = [
        (&before, "已跟到", &bare),
        (&first, RECEIPT, &at_first),
        (&narrow, RECEIPT, &at_narrow),
        (&again, RECEIPT, &at_last),
    ];
    // Nor may another picture come before the right one, at any of the three changes of size (S3-30).
    for (look, old, judge) in [
        (&before, &empty, looks[0].2),
        (&narrow, &first, looks[2].2),
        (&again, &narrow, looks[3].2),
    ] {
        pictures::refuses(look, old, judge)?;
    }
    for (look, known, judge) in looks {
        let row = look.row("a known row", |text| text.contains(known))?;
        for (y, x) in [(row + 1, 27), (row, 30), (3, 30)] {
            let pane = (known, &*format!("{known}          {half}"));
            seat.refuses(look, &format!("\x1b[{y};{x}H{half}"), pane, judge)?;
        }
    }
    seat.close()
}

/// S3-26 (T07S3-R-301): the rows of what the host records behind the input are due, each of them.
pub(crate) fn a_late_row_is_missed() -> R {
    move_resize(true)
}

/// The application's session on the active path under a shell that outlives it.
struct Retained {
    /// First: the shell is released before the client is waited for.
    release: transport::Release,
    seat: Seat,
    dir: PathBuf,
    /// Last: the host outlives the client.
    fixture: Fixture,
}

impl Retained {
    fn open(panic: bool) -> R<Self> {
        let ui = "[ui]\nmouse = true\n";
        let fixture = in_time("the host", WAIT, |_| Fixture::start(ui, false))?;
        let label = if panic { "s3-panic" } else { "s3-quit" };
        let dir = fixture.world.root().join(format!("{label}-retain"));
        std::fs::create_dir_all(&dir)?;
        let guard = transport::RetainGuard::enter(&dir);
        let extra = &[("HOH_DEBUG_TUI_PANIC", "1")][..usize::from(panic)];
        let seat = Seat::launch(&fixture, label, ROWS, extra)?;
        drop(guard);
        Ok(Self {
            release: transport::Release::on_drop(&dir),
            seat,
            dir,
            fixture,
        })
    }

    /// hoh ends as asked for; the shell above it has said so.
    fn ended(&mut self, panic: bool) -> R {
        let seat = &mut self.seat;
        if !panic {
            seat.ready(&self.fixture, ROWS)?;
            held("running")?;
            seat.deliver(b"\x03")?;
            let menu = |look: &Look| look.has(|text| text.contains("脱离"));
            seat.look("the menu Ctrl+C opens", menu, &bare)?;
            seat.leave(b"\r")?;
        }
        let ready = self.dir.join("shell-ready");
        until("the shell above hoh", || Ok(ready.is_file().then_some(())))?;
        held("waiting")
    }
}

/// For the tests that end this process from outside (`tui_matrix.rs`): at the moment they name the clause says that it is
/// there and stays there. They end it; nobody else sets the variable.
fn held(moment: &str) -> R {
    if std::env::var_os("HOH_T07S3_HOLD").is_none_or(|at| at != moment) {
        return Ok(());
    }
    std::fs::write(std::env::temp_dir().join("held"), moment)?;
    std::thread::sleep(Duration::from_secs(60));
    Err(format!("held at {moment:?} and nobody ended this test").into())
}

fn retained(panic: bool) -> R {
    let tmux = transport::active_kind().tmux();
    let code = if panic { 101 } else { 0 };
    let mut session = Retained::open(panic)?;
    session.ended(panic)?;
    let Retained {
        release, seat, dir, ..
    } = &mut session;
    // The shell's screen is as it was before hoh, but for what was said since.
    let own_line = &[OUTER_BEFORE][usize::from(tmux)..];
    let said = &PANIC[..if panic { PANIC.len() } else { 0 }];
    let lines = [own_line, &[SENTINEL_BEFORE], said, &[SENTINEL_AFTER]].concat();
    let shell = |look: &Look| said_only(look, &lines);
    // The last word has reached both readers before anything is judged.
    let there = |look: &Look| look.texts(0..ROWS).contains(&SENTINEL_AFTER.to_owned());
    let waiting = seat.look("the shell's last word", there, &shell)?;
    // hoh's own bytes: on a tmux path what the pane was given, elsewhere what arrived at the terminal.
    let own = match &seat.tap {
        Some(tap) => to_the_end("the pane's tap", || Ok(std::fs::read(tap)?))?,
        None => seat.client.pty.output(),
    };
    let before = std::fs::read_to_string(dir.join("stty-before"))?;
    let after = std::fs::read_to_string(dir.join("stty-after"))?;
    let restored = judge_stty(&before, &after);
    evidence::compared(
        "stty while wrapper lives",
        &after.trim(),
        &before.trim(),
        restored.is_ok(),
    );
    restored?;
    let status = std::fs::read_to_string(dir.join("shell-status"))?;
    fail_ne!(
        status.trim(),
        code.to_string(),
        format!("the shell saw status {status:?}, expected {code}")
    );
    evidence::file("application.pty.bin", own.as_slice());
    let paired = modes(&own);
    evidence::compared("mode pairs", &paired, &Ok::<(), String>(()), paired.is_ok());
    paired?;
    let pane = (SENTINEL_AFTER, "S3SENTINEL-AFTER S3SENTINEL-AFTER");
    seat.refuses(&waiting, "\x1b[1;1H|", pane, &shell)?;

    release.now()?;
    seat.finish(code)?;
    seat.eyes.feed(&seat.client.pty.output())?;
    let mut last = seat.eyes.look(None);
    let left = |look: &Look| {
        all_off(&look.screen)?;
        match tmux {
            true => said_only(look, &[OUTER_BEFORE, "[exited]"]),
            false => shell(look),
        }
    };
    last.check("outer terminal after wrapper exit", &left)?;
    for on in [
        "\x1b[?1049h",
        "\x1b[?2004h",
        "\x1b[?1000h",
        "\x1b[?1006h",
        "\x1b[?25l",
        "\x1b[1;1H|",
    ] {
        seat.refuses(&last, on, ("", ""), &left)?;
    }
    let path = transport::active_kind().id();
    eprintln!("S3_CAPTURE {code} {path} stty {}", after.trim());
    Ok(())
}

/// What hoh and Rust say of the panic asked for, below the line hoh ends its screen with.
const PANIC: [&str; 4] = [
    "",
    "thread 'main' (0) panicked at crates/hoh-client/src/tui.rs:0:0:",
    "HOH_DEBUG_TUI_PANIC: a panic asked for by the PTY test",
    "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace",
];

/// The screen is these lines from its first row and nothing below them; the cursor is behind the last.
fn said_only(look: &Look, lines: &[&str]) -> Result<(), String> {
    let mut want: Vec<Row> = lines
        .iter()
        .map(|line| match line.contains("panicked at") {
            true => Row::Counts((*line).to_owned()),
            false => words(line),
        })
        .collect();
    let end = u16::try_from(lines.len()).map_err(|e| e.to_string())?;
    want.resize_with(usize::from(look.size().0), || words(""));
    judge(look, &want, Some((end, 0)))
}

pub(crate) fn run(clause: &str) -> R {
    let kept = evidence::case(
        "TEST-015-01",
        transport::active_kind().id(),
        clause,
        "product",
    );
    evidence::input(clause);
    let started = Instant::now();
    let result = match clause {
        "docs03" => docs(),
        "paste_two_crlf" => paste_two_crlf(),
        "backspace_wide" => backspace_wide(),
        "submit_bytes" => submit_bytes(None).map(drop),
        "move_resize" => move_resize(false),
        "panic_exit" => retained(true),
        "stty_while_alive" => retained(false),
        other => Err(format!("unknown S3 clause {other}").into()),
    };
    eprintln!(
        "S3_SECONDS {clause} {} {:.3}",
        transport::active_kind().id(),
        started.elapsed().as_secs_f64()
    );
    result?;
    kept.done()?;
    Ok(())
}

// ---- Permanent negatives: they pass when a clause's own judge refuses, and open no PTY.

/// A look at a terminal of this size that got `stream`.
#[cfg(test)]
fn shown(rows: u16, cols: u16, stream: &str) -> R<(Eyes, Look)> {
    let mut eyes = Eyes::new(rows, cols)?;
    eyes.feed(stream.as_bytes())?;
    let look = eyes.look(None);
    Ok((eyes, look))
}

/// `rows`, blank rows below them, on a terminal of `height`.
#[cfg(test)]
fn page(mut rows: Vec<Row<'static>>, height: usize) -> Vec<Row<'static>> {
    rows.resize_with(height, || words(""));
    rows
}

/// The echo of `text` and a row below it, judged on a terminal of 6 by 12.
#[cfg(test)]
fn echoed(stream: &str, text: &str) -> R<Result<(), String>> {
    let (_, look) = shown(6, 12, &format!("{stream}\r\nend"))?;
    let rows = [echo_rows(text, 12), vec![words("end")]].concat();
    Ok(judge(&look, &page(rows, 6), look.cursor()))
}

#[test]
fn t07s4b2c_judge_negative_fallback_marker() -> R {
    echoed("你：顶部◇", "顶部\n◇")??;
    let err = echoed("你：顶部<U+25C7>", "顶部\n◇")?;
    let err = err.expect_err("a fallback marker must be refused");
    assert!(err.contains("outer row 0"), "{err}");
    Ok(())
}

#[test]
fn t07s4b2c_judge_negative_joined_paragraph() -> R {
    // Short, twice, and with a character of its own that stands on another row (R-108).
    for rows in [
        "你：顶部",
        "你：顶部：顶\r\n部：项目",
        "你：顶部：项\r\n目\r\n部",
    ] {
        let err = echoed(rows, "顶部：项目")?.expect_err("another text must be refused");
        assert!(err.contains("outer row"), "{err}");
    }
    echoed("你：顶部：项\r\n目", "顶部：项目")??;
    // A blank of the text is there, but for the one a row was broken at (R-205).
    echoed("你：a b c d\r\ne f", "a b c d e f")??;
    for rows in [
        "你：ab c d\r\ne f",
        "你：a b c d\r\nef",
        "你：a b c\r\nd e f",
    ] {
        let err = echoed(rows, "a b c d e f")?.expect_err("a blank must be there");
        assert!(err.contains("outer row"), "{err}");
    }
    Ok(())
}

/// Amendment 15, root cause (A) (T07S3-R-201, R-205): a fault that is in every frame of a size is in the look the others are
/// compared with too. No row the test did not compute has anything of the clause or a fallback, outer or pane, in the
/// first look either; one it did compute may stand in a later look as it was.
#[test]
fn t07s4b2c_judge_negative_a_fault_in_every_look() -> R {
    let cluster = picked()?.wide;
    let tone: String = cluster.text.chars().skip(1).collect();
    let marks: Rc<[String]> = scalars(&[&cluster]).into();
    let look = |stream: &str, pane: Option<&str>| -> R<Look> {
        let (_, mut look) = shown(3, 40, &format!("{stream}\x1b[3;1H> "))?;
        look.marks = marks.clone();
        look.pane = pane.map(|rows| rows.split('\n').map(str::to_owned).collect());
        Ok(look)
    };
    let clean = look("top\r\n#7 end", Some("top\n#7 end\n>"))?;
    bare(&clean)?;
    for (outer, pane, why) in [
        (format!("top  {tone}\r\n#7 end"), None, "outer row 0"),
        ("top\r\n#7 <U+0041>".to_owned(), None, "outer row 1"),
        (
            "top\r\n#7 end".to_owned(),
            Some(format!("top  {tone}\n#7 end\n>")),
            "pane row 0",
        ),
    ] {
        let first = look(&outer, pane.as_deref())?;
        let err = bare(&first).expect_err("in the first look");
        assert!(err.contains(why), "{err}");
        // In every look alike.
        let next = look(&outer, pane.as_deref())?;
        let want = but(&first, 2, pieces("> "));
        let err = judge(&next, &want, next.cursor()).expect_err("in every look");
        assert!(err.contains(why), "{err}");
    }
    let first = look(&format!("{}\r\n#7 end", cluster.text), None)?;
    let next = look(&format!("{}\r\n#7 end", cluster.text), None)?;
    let as_it_was = || but(&first, 2, pieces("> "));
    judge(&next, &as_it_was(), next.cursor()).expect_err("nobody computed it");
    let rows = [&cluster.text, "#7 end", "> "].map(words);
    judge(&first, &rows, first.cursor())?;
    judge(&next, &as_it_was(), next.cursor())?;
    Ok(())
}

/// S3-24 (T07S3-R-301, R-303, R-304): the whole list of what a row is asked that the test did not compute, however it is
/// wanted, in the first look and in every one after it. Below each fault, why.
#[test]
fn t07s4b2c_judge_negative_a_row_nobody_computed() -> R {
    let combining = picked()?.combining;
    let marks: Rc<[String]> = scalars(&[&combining]).into();
    let base: String = combining.text.chars().take(1).collect();
    let look = |rows: &[&str; 5], pane: &[&str; 5]| -> R<Look> {
        let (_, mut look) = shown(5, 30, &rows.join("\r\n"))?;
        look.marks = marks.clone();
        look.pane = Some(pane.map(str::to_owned).to_vec());
        Ok(look)
    };
    let good = ["top", "#7 one", "#8 two", "#9 three", "> "];
    let with = |y: usize, row: &'static str| {
        let mut rows = good;
        rows[y] = row;
        rows
    };
    let title = format!("top  {base}");
    let mut titled = good;
    titled[0] = &title;
    let mut over = good;
    (over[1], over[2]) = ("#7 one   <", "U+0041> two");
    let mut late = good;
    (late[1], late[2]) = ("#7 one <U", "  +0041> two");
    let faults = [
        (titled, titled, "outer row 0"),
        (
            with(1, "#7 <U+0041>"),
            with(1, "#7 <U+0041>"),
            "outer row 1",
        ),
        (over, over, "outer rows 1 and 2"),
        (late, late, "outer rows 1 and 2"),
        (with(2, ""), with(2, ""), "outer row 2"),
        (good, with(2, "#6 two"), "pane row 2"),
        (good, with(2, ""), "pane row 2"),
    ];
    let mut accepted = Vec::new();
    for kind in ["own", "counts", "as"] {
        let judged = |outer: &[&str; 5], pane: &[&str; 5]| -> R<Result<(), String>> {
            let (first, now) = (look(outer, outer)?, look(outer, pane)?);
            let want = (0..5).map(|y| match kind {
                "own" => Row::Own,
                "counts" => Row::Counts(first.text(y)),
                _ => Row::As(&first, y),
            });
            Ok(judge(&now, &want.collect::<Vec<_>>(), now.cursor()))
        };
        judged(&good, &good)??;
        for (n, (outer, pane, why)) in faults.iter().enumerate() {
            match judged(outer, pane)? {
                Err(err) => assert!(err.contains(why), "{why}: {err}"),
                Ok(()) => accepted.push(format!("{kind}: fault {n}, {why}")),
            }
        }
    }
    assert!(accepted.is_empty(), "accepted: {accepted:#?}");
    // Beside a row that is computed the break is asked too; between two of them it is the test's own.
    let two = |computed: &[usize]| {
        let rows = (0..5).map(|y| match computed.contains(&y) {
            true => words(over[y]),
            false => Row::Own,
        });
        rows.collect::<Vec<_>>()
    };
    let over = look(&over, &over)?;
    judge(&over, &two(&[1]), over.cursor()).expect_err("behind a computed row");
    judge(&over, &two(&[2]), over.cursor()).expect_err("before a computed row");
    judge(&over, &two(&[1, 2]), over.cursor())?;
    // A blank row that was computed is one, and so are those below the last.
    let gap = look(&with(2, ""), &with(2, ""))?;
    let rows = [Row::Own, Row::Own, words(""), Row::Own, Row::Own];
    judge(&gap, &rows, gap.cursor())?;
    let end = ["top", "#7 one", "", "", ""];
    bare(&look(&end, &end)?)?;
    Ok(())
}

/// S3-15 (T07S3-R-203): a look says nothing of how it was made. The cluster's two scalars in two prints, each put in its place.
#[test]
fn t07s4b2c_judge_negative_a_cluster_in_two_prints() -> R {
    let cluster = picked()?.wide;
    let (head, tail) = cluster
        .text
        .split_at(cluster.text.chars().next().map_or(0, char::len_utf8));
    let look = |print: &str| -> R<(Look, Look)> {
        let mut eyes = Eyes::new(3, 20)?;
        eyes.watch = Some(cluster.clone());
        let start = "> \x1b[1;3H";
        eyes.feed(start.as_bytes())?;
        let before = eyes.look(None);
        eyes.feed(format!("{start}{print}\x1b[1;{}H", 3 + cluster.span).as_bytes())?;
        Ok((before, eyes.look(None)))
    };
    let row = [words(&format!("> {}", cluster.text)), words(""), words("")];
    let end = Some((0, 2 + cluster.span));
    let (before, whole) = look(&cluster.text)?;
    judge(&whole, &row, end)?;
    whole.printed(&before, &cluster, (0, 2))?;
    whole
        .printed(&before, &cluster, (0, 3))
        .expect_err("a column further left");
    whole
        .printed(&whole, &cluster, (0, 2))
        .expect_err("nothing since");
    let (before, split) = look(&format!("{head}\x1b[1;5H{tail}"))?;
    judge(&split, &row, end)?;
    let err = split
        .printed(&before, &cluster, (0, 2))
        .expect_err("in two prints");
    assert!(err.contains("not printed as itself"), "{err}");
    Ok(())
}

/// S3-13 (T07S3-R-202): what the small frame must show is computed, a missing row and a card cut anywhere else are not it.
#[test]
fn t07s4b2c_judge_negative_a_narrow_timeline() -> R {
    let text = "#44 attempt.tracking：ad47e5f8-558d-4be5-b7b6-f07e3a3ba13c-dev/attempt-1 的进程 a";
    let rows: Vec<String> = wrapped(pieces(text), 40).iter().map(text_of).collect();
    assert_eq!(
        rows,
        [
            "#44",
            "attempt.tracking：ad47e5f8-558d-4be5-b7b",
            "6-f07e3a3ba13c-dev/attempt-1 的进程 a"
        ]
    );
    let card = cut("输入 360da4d6-2872-4609-9471-a37450148384/input", 40);
    assert_eq!(text_of(&card), "输入 360da4d6-2872-4609-9471-a374501483…");
    let timeline = [words("#1 a"), words("#2 b"), words("#3 c")].to_vec();
    let want = || placed(timeline.clone(), &(0..3), Some((1, card.clone())));
    let good = format!("#2 b\r\n{}\r\n#3 c", text_of(&card));
    let (_, look) = shown(3, 40, &good)?;
    judge(&look, &want()?, look.cursor())?;
    for (old, new) in [("#2 b", ""), ("3…", "…"), ("#3 c", ""), ("#2 b", "#1 a")] {
        let (_, look) = shown(3, 40, &good.replacen(old, new, 1))?;
        let err = judge(&look, &want()?, look.cursor()).expect_err(new);
        assert!(err.contains("outer row"), "{err}");
    }
    Ok(())
}

#[test]
fn t07s4b2c_judge_negative_cut_span() -> R {
    let cluster = picked()?.wide;
    let glyph = &cluster.text;
    let (_, before) = shown(3, 20, "> ")?;
    let want = || but(&before, 0, pieces(&format!("> {glyph}")));
    let (_, whole) = shown(3, 20, &format!("> {glyph}"))?;
    judge(&whole, &want(), Some((0, 2 + cluster.span)))?;
    // Written over its second column, its last scalar gone, a column further right, one column too many.
    for wrong in [
        format!("> {glyph}\x1b[1;4Hx"),
        format!("> {}", glyph.chars().take(1).collect::<String>()),
        format!(">  {glyph}"),
        format!("> {glyph}\u{3000}"),
    ] {
        let (_, look) = shown(3, 20, &format!("{wrong}\x1b[1;{}H", 3 + cluster.span))?;
        let err = judge(&look, &want(), Some((0, 2 + cluster.span))).expect_err("a cut cluster");
        assert!(err.contains("outer row 0"), "{err}");
    }
    Ok(())
}

#[test]
fn t07s4b2c_judge_negative_scalar_deletion() -> R {
    // The cluster is the classifier's safe4, not a hand-written span. A deletion that keeps one
    // scalar of it is not the line with the whole cluster gone.
    let cluster = picked()?.wide;
    let (_, before) = shown(3, 20, &format!("> ab{}\r\nrow", cluster.text))?;
    let want = || but(&before, 0, pieces("> ab"));
    let (_, gone) = shown(3, 20, "> ab\r\nrow\x1b[1;5H")?;
    judge(&gone, &want(), Some((0, 4)))?;
    for left in cluster
        .text
        .chars()
        .map(String::from)
        .chain(["\u{3000}".to_owned()])
    {
        for stream in [
            format!("> ab{left}\r\nrow\x1b[1;5H"),
            format!("> ab\r\nrow{left}\x1b[1;5H"),
        ] {
            let (_, look) = shown(3, 20, &stream)?;
            judge(&look, &want(), Some((0, 4))).expect_err("a scalar left behind must be refused");
        }
    }
    Ok(())
}

/// S3-6: the outer terminal has each size from the byte on at which the test gave it. Fed with one size throughout, or with
/// the next size a byte early or late, these streams show something else.
#[test]
fn t07s4b2c_a_look_resizes_at_its_byte() -> R {
    let mut eyes = Eyes::new(2, 4)?;
    // Four columns: the fifth letter wraps. Ten: it does not.
    let (first, second) = ("abcde", "\x1b[2J\x1b[Habcde");
    eyes.sizes.push((first.len(), 2, 10));
    let stream = format!("{first}{second}");
    assert!(eyes.feed(&stream.as_bytes()[..3])?);
    assert_eq!(eyes.look(None).texts(0..2), ["abc", ""]);
    assert!(eyes.feed(first.as_bytes())?);
    let narrow = eyes.look(None);
    assert_eq!(
        (narrow.texts(0..2), narrow.size()),
        (vec!["abcd".to_owned(), "e".to_owned()], (2, 10))
    );
    assert!(eyes.feed(stream.as_bytes())?);
    let wide = eyes.look(None);
    assert_eq!(wide.texts(0..2), ["abcde", ""]);
    assert!(!eyes.feed(stream.as_bytes())?);
    // The same from the beginning, in one piece.
    let again = eyes.altered(stream.as_bytes(), &wide, "")?;
    assert_eq!(
        (again.texts(0..2), again.cursor()),
        (wide.texts(0..2), wide.cursor())
    );
    let again = eyes.altered(stream.as_bytes(), &narrow, "")?;
    assert_eq!(again.texts(0..2), narrow.texts(0..2));
    Ok(())
}

/// S3-19 (T07S3-R-207): a terminal that never rests is no look, however good what it shows. S3-21 (T07S3-R-211): nor is one
/// of another size that nobody has drawn since, or that got bytes of the old size.
#[test]
fn t07s4b2c_judge_negative_a_look_at_no_rest() -> R {
    let from = Instant::now();
    let ticks = || {
        format!(
            "good{}",
            "\x1b[m".repeat(from.elapsed().as_millis() as usize / 40)
        )
    };
    let good = |look: &Look| look.text(0) == "good";
    let limit = || Instant::now() + QUIET * 6;
    let mut eyes = Eyes::new(3, 20)?;
    // Something comes while the pane is read: the look is taken again.
    let said = std::cell::Cell::new("good");
    let pane = |_| {
        said.set("good\x1b[m");
        Ok(None)
    };
    let still = eyes.rest(&|| said.get().into(), &pane, &good, limit())?;
    assert_eq!(still.at, 7);
    let mut eyes = Eyes::new(3, 20)?;
    let moving = eyes.rest(&|| ticks().into_bytes(), &|_| Ok(None), &good, limit());
    let said = moving.err().ok_or("a look without rest")?.to_string();
    assert!(said.contains("does not rest"), "{said}");
    for (after, ok) in [
        ("\x1b[2J\x1b[Hgood", true),
        ("", false),
        ("x\x1b[2J\x1b[Hgood", false),
    ] {
        let mut eyes = Eyes::new(3, 20)?;
        eyes.sizes.push((4, 3, 10));
        let stream = format!("good{after}");
        let look = eyes.rest(
            &|| stream.clone().into_bytes(),
            &|_| Ok(None),
            &good,
            limit(),
        );
        assert_eq!(look.is_ok(), ok, "{after:?}");
    }
    Ok(())
}

fn judge_pane(tmux: bool, pane: Option<&[String]>) -> Result<(), String> {
    if tmux && pane.is_none() {
        return Err("a tmux path has no pane capture".into());
    }
    Ok(())
}

#[test]
fn t07s4b2c_judge_negative_copy_unproven() -> R {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("exports");
    let file = dir.join("sha.txt").display().to_string();
    let due: Option<(&str, &[u8])> = Some((&file, b"A"));
    exported(&dir, None)?;
    exported(&dir, due).expect_err("no export file must be refused");
    std::fs::create_dir(&dir)?;
    exported(&dir, None)?;
    std::fs::write(&file, "<U+0041>")?;
    exported(&dir, due).expect_err("drawn text must be refused");
    std::fs::write(&file, "A")?;
    exported(&dir, due)?;
    exported(&dir, None).expect_err("an export before the key must be refused");
    std::fs::write(dir.join(".export-1.tmp"), "A")?;
    exported(&dir, due).expect_err("a second file must be refused");
    Ok(())
}

#[test]
fn t07s4b2c_judge_negative_pane_unread() {
    let err = judge_pane(true, None).expect_err("a tmux path with no pane capture must be refused");
    assert!(err.contains("pane"), "{err}");
    assert!(judge_pane(false, None).is_ok());
    assert!(judge_pane(true, Some(&["row".to_owned()])).is_ok());
}

#[test]
fn t07s4b2c_judge_negative_sentinel_count() -> R {
    let (before, after) = (SENTINEL_BEFORE, SENTINEL_AFTER);
    let good = [OUTER_BEFORE, before, after];
    let (_, look) = shown(ROWS, COLS, &format!("{}\r\n", good.join("\r\n")))?;
    said_only(&look, &good)?;
    all_off(&look.screen)?;
    for wrong in [
        vec![],
        vec![before, after],
        vec![OUTER_BEFORE, before, before, after],
        vec![OUTER_BEFORE, after, before],
        vec![OUTER_BEFORE, before, after, "\x1b[9;9Hx\x1b[3;1H"],
    ] {
        let (_, look) = shown(ROWS, COLS, &format!("{}\r\n", wrong.join("\r\n")))?;
        said_only(&look, &good).expect_err("another screen must be refused");
    }
    Ok(())
}

/// S3-1: a clause that fails while the shell waits for `release` ends that shell itself. Without it the client's drop
/// waits two seconds for a shell nobody releases, then KILLs the wrapper.
pub(crate) fn failing_clause_ends_its_shell() -> R {
    let mut session = Retained::open(false)?;
    session.ended(false)?;
    let began = Instant::now();
    drop(session);
    let took = began.elapsed();
    eprintln!("S3_FAILING_CLAUSE {:.3}", took.as_secs_f64());
    if took >= Duration::from_secs(2) {
        return Err(format!("a clause that failed took {took:?} to end its session").into());
    }
    Ok(())
}

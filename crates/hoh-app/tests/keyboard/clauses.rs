//! M4-T07 S4b-2 2b-2 S3: the then-clauses of AC-015-01 that the last column (2b-1), regeneration and
//! the corpus draw do not cover. Each clause runs on the four paths. Clusters come from the classifier
//! output (`tests/fixtures/tui-matrix/<platform>.clusters.json`) or are chosen by the same walk of the
//! committed width tables. A cluster is judged by its cells, each by its kind, in a row compared whole: a cursor read
//! after ratatui's absolute MoveTo says where hoh put it, not how wide the cluster is.

use super::corpus::Cell;
use super::transport::OUTER_BEFORE;
use super::{COLS, Client, Fixture, ROWS, WAIT, transport, world};
use crate::pty::R;
use hoh_width_oracle::{IndependentVerdict, RawCommittedTable, verdict};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const DOCS_SHA256: &str = "4a430adc9db1c4475002487d4223139c36fc82309f7a2a925fef28b3335e3e6d";
const SENTINEL_BEFORE: &str = "S3SENTINEL-BEFORE";
const SENTINEL_AFTER: &str = "S3SENTINEL-AFTER";
/// Second line of the served block. The typed composer line has no LF and is not this block.
const COPY_TAIL: &str = "S3COPY2";

#[derive(Clone, Debug)]
struct Item {
    text: String,
    span: u16,
}

struct Picked {
    wide: Item,
    combining: Item,
    fallback: Item,
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

fn picked() -> R<Picked> {
    let platform = transport::platform_id()?;
    let root = fixtures();
    let file = root.join(format!("tui-matrix/{platform}.clusters.json"));
    let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let doc: Value = serde_json::from_slice(&bytes)?;
    for path in hoh_terminal_width::PATHS {
        let name = format!("{path}.json");
        let table = root.join("terminal-width").join(&platform).join(&name);
        let raw = std::fs::read(&table).map_err(|e| format!("{}: {e}", table.display()))?;
        if doc["tables_sha256"][&name] != json!(world::sha256_hex(&raw)) {
            return Err(format!("{}: not made from this {name}", file.display()).into());
        }
    }
    let wide_doc = &doc["clusters"]["safe4"];
    let wide = Item {
        text: wide_doc["text"].as_str().ok_or("safe4 text")?.to_owned(),
        span: u16::try_from(wide_doc["span"].as_u64().ok_or("safe4 span")?)?,
    };
    let (combining, fallback) = walk_tables(tables())?;
    for item in [&wide, &combining] {
        if pieces(&item.text) != [(item.text.clone(), item.span)] {
            return Err(format!("the classifier does not say {item:?}").into());
        }
    }
    if pieces(&fallback.text)
        .iter()
        .any(|(text, _)| !text.is_ascii())
    {
        return Err(format!("the classifier draws {fallback:?} as itself").into());
    }
    Ok(Picked {
        wide,
        combining,
        fallback,
    })
}

/// The first one-grapheme sequence of the width tables that has a combining mark and is safe on every path, and the first
/// that has the reason `neighbour-dependent-span` on one.
fn walk_tables(tables: &[RawCommittedTable]) -> R<(Item, Item)> {
    let (mut combining, mut fallback) = (None, None);
    for item in tables[0].sequences.keys() {
        let text: String = item.iter().copied().filter_map(char::from_u32).collect();
        if text.graphemes(true).count() != 1 {
            continue;
        }
        let seen = tables.iter().map(|table| {
            let at = table.sequences.get(item)?;
            table.observations.get(*at)
        });
        let seen: Option<Vec<_>> = seen.collect();
        let seen = seen.ok_or("the width tables disagree on the sequences")?;
        let made = || {
            let span = seen.iter().find_map(|o| o.cells);
            span.map(|span| Item {
                text: text.clone(),
                span,
            })
        };
        let safe = seen.iter().all(|o| o.unsafe_reasons.is_empty());
        if combining.is_none() && safe && text.chars().any(combining_mark) {
            combining = made();
        }
        let reason = "neighbour-dependent-span";
        if fallback.is_none() && seen.iter().any(|o| o.unsafe_reasons.contains(reason)) {
            fallback = made();
        }
    }
    Ok((
        combining.ok_or("no all-paths-safe combining sequence")?,
        fallback.ok_or("no neighbour-dependent-span sequence")?,
    ))
}

/// Unicode combining class > 0 for nonspacing marks: first and last of each run. Not a width function and not a cluster list.
const MARKS: [u32; 68] = [
    0x0300, 0x036F, 0x0483, 0x0489, 0x0591, 0x05BD, 0x05BF, 0x05BF, 0x05C1, 0x05C2, 0x05C4, 0x05C5,
    0x05C7, 0x05C7, 0x0610, 0x061A, 0x064B, 0x065F, 0x0670, 0x0670, 0x06D6, 0x06DC, 0x06DF, 0x06E4,
    0x06E7, 0x06E8, 0x06EA, 0x06ED, 0x0711, 0x0711, 0x0730, 0x074A, 0x07A6, 0x07B0, 0x07EB, 0x07F3,
    0x0816, 0x0819, 0x081B, 0x0823, 0x0825, 0x0827, 0x0829, 0x082D, 0x0859, 0x085B, 0x0898, 0x089F,
    0x08CA, 0x08E1, 0x08E3, 0x0903, 0x093A, 0x093C, 0x094D, 0x094D, 0x0951, 0x0954, 0x0962, 0x0963,
    0x1AB0, 0x1ACE, 0x1DC0, 0x1DFF, 0x20D0, 0x20F0, 0xFE20, 0xFE2F,
];

fn combining_mark(c: char) -> bool {
    MARKS
        .chunks(2)
        .any(|run| (run[0]..=run[1]).contains(&u32::from(c)))
}

// ---- What a clause sees. Every clause has one form: a look before (the whole state, known), the act, a look after, and
// every row of it compared with what the classifier's spans, the look before and the host's own rows say it must be.

/// Nothing came to the terminal for this long: what it shows is what the user sees.
const QUIET: Duration = Duration::from_millis(120);

/// The screens at one settled moment: the outer terminal, and on a tmux path the pane.
struct Look {
    screen: vt100::Screen,
    pane: Option<Vec<String>>,
    /// The bytes and the sizes it was made of.
    at: usize,
    sized: usize,
    /// What only the clause's own text has: it stands in no row but the ones the test computed.
    marks: Rc<[String]>,
    /// The last whole print of the clause's cluster so far: the byte behind it, and the screen there.
    print: Option<Rc<(usize, vt100::Screen)>>,
    /// The rows [`judge`] has found to be what the test computed.
    computed: RefCell<BTreeSet<u16>>,
}

/// The outer terminal of one client. It gets the bytes that arrived there once, in their order, and has at each of them
/// the size the test had given it by then.
struct Eyes {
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
    fn new(rows: u16, cols: u16) -> R<Self> {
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
    fn feed(&mut self, stream: &[u8]) -> R<bool> {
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

    fn look(&self, pane: Option<Vec<String>>) -> Look {
        Look {
            screen: self.parser.screen().clone(),
            pane,
            at: self.fed,
            sized: self.sized,
            marks: self.marks.clone(),
            print: self.print.clone(),
            computed: RefCell::default(),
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
        Ok(other.look(look.pane.clone()))
    }
}

impl Look {
    fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.screen.size();
        (rows.get(), cols.get())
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
        if at != (y, end) || !cells.chunks(2).all(wide) || !holds(&cells, &pieces(&item.text)) {
            return Err(format!(
                "behind {item:?} printed at {:?} the cursor is at {at:?}, the cells are {cells:?}",
                (y, x)
            ));
        }
        Ok(())
    }

    /// The row's text: each cell's, a wide one's once.
    fn text(&self, y: u16) -> String {
        let cells = self.cells(y);
        let texts = cells.iter().map(|cell| match cell {
            Cell::One(text) | Cell::Wide(text) => text,
            Cell::Rest => "",
            Cell::Never => " ",
        });
        texts.collect::<String>().trim_end_matches(' ').to_owned()
    }

    fn texts(&self, rows: std::ops::Range<u16>) -> Vec<String> {
        rows.map(|y| self.text(y)).collect()
    }

    /// Where the cursor is shown.
    fn cursor(&self) -> Option<(u16, u16)> {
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

/// Texts one behind the other, each with its columns.
type Pieces = Vec<(String, u16)>;

/// What a row must be, from its first column to its last.
#[derive(Clone)]
enum Row<'a> {
    /// These pieces from column 0, each whole in its columns, and blanks behind them.
    Is(Pieces),
    /// The row of an earlier look, cell by cell: one the test computed there, or one with nothing of the clause in it.
    As(&'a Look, u16),
    /// This text with other numbers in it: hoh's clock and counters. Nothing of the clause.
    Counts(String),
    /// A row of hoh's own in the first look of a size: nothing of the clause, and the pane shows the same.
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
fn uncounted(text: &str) -> String {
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

/// Every row of `look`, outer and pane, and the outer cursor, `None` when it must be hidden.
fn judge(look: &Look, want: &[Row], cursor: Option<(u16, u16)>) -> Result<(), String> {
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
        let computed = match row {
            Row::Is(_) => true,
            Row::As(other, at) => other.computed.borrow().contains(at),
            Row::Counts(_) | Row::Own => false,
        };
        if computed {
            known.insert(y);
        } else if let Some(mark) = look.own(&got) {
            wrong.push(format!(
                "outer row {y} is none the test computed and has {mark:?}: {got:?}"
            ));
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
        if !fits {
            wrong.push(format!("pane row {y} must be {text:?}, is {got:?}"));
        }
        if let (false, Some(mark)) = (computed, look.own(got)) {
            wrong.push(format!(
                "pane row {y} is none the test computed and has {mark:?}: {got:?}"
            ));
        }
    }
    if look.cursor() != cursor {
        let is = look.cursor();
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

type Judge<'a> = dyn Fn(&Look) -> Result<(), String> + 'a;

/// A client and the eyes on its terminal.
struct Seat {
    client: Client,
    eyes: Eyes,
}

impl Seat {
    fn open(fixture: &Fixture, label: &str, marks: Vec<String>) -> R<Self> {
        let mut client =
            Client::launch_client(&fixture.world, &fixture.run, label, None, ROWS, COLS, &[])?;
        client.wait_ready(&fixture.run, ROWS, COLS)?;
        let mut eyes = Eyes::new(ROWS, COLS)?;
        eyes.marks = marks.into();
        Ok(Self { client, eyes })
    }

    /// The screens once `there` holds for them and nothing came for [`QUIET`]. `there` is only what the look waits for; it
    /// says nothing of the rest, which is for `judge`: no look is had without one (S3-12). The wait ends with the clause's
    /// limit and shows the last look.
    fn look(&mut self, what: &str, there: impl Fn(&Look) -> bool, judge: &Judge) -> R<Look> {
        let end = Instant::now() + WAIT;
        let mut since = Instant::now();
        loop {
            if self.eyes.feed(&self.client.pty.output())? {
                since = Instant::now();
            }
            let late = Instant::now() >= end;
            if late || since.elapsed() >= QUIET {
                let pane = super::tmux::capture_pane(&self.client)?;
                judge_pane(transport::active_kind().tmux(), pane.as_deref())?;
                let look = self.eyes.look(pane);
                let quiet = self.client.pty.output().len() == look.at;
                if quiet && there(&look) {
                    judge(&look).map_err(|e| format!("{what}: {e}"))?;
                    return Ok(look);
                }
                if late {
                    return Err(
                        format!("{what}: not within {WAIT:?}; the last look:\n{look}").into(),
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The look at an empty composer once hoh shows everything the host has recorded by then.
    fn settled(&mut self, fixture: &Fixture, judge: &Judge) -> R<Look> {
        let there = |look: &Look| {
            let last = fixture.world.query("SELECT max(seq) FROM events");
            let followed = last.map(|seq| format!("已跟到 {seq} "));
            let rows = look.texts(0..look.size().0).join("\n");
            look.composes(">", 2) && followed.is_ok_and(|followed| rows.contains(&followed))
        };
        self.look("every event of the host", there, judge)
    }

    /// Give the terminal, and on a tmux path the pane, another size from the next byte on.
    fn resize(&mut self, rows: u16, cols: u16) -> R {
        if let Some(sup) = &self.client.supervision {
            // `latest` would give the pane its first size back with the client's next SIGWINCH.
            sup.tmux(&["set-option", "-w", "-t", "s3b:0", "window-size", "manual"])?;
        }
        let from = self.client.pty.output().len();
        self.client.pty.resize(rows, cols)?;
        self.eyes.sizes.push((from, rows, cols));
        if let Some(sup) = &self.client.supervision {
            let (x, y) = (cols.to_string(), rows.to_string());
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
        self.client.deliver(bytes)?;
        self.client.wait_draft(draft)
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
        if judge(&wrong).is_ok() {
            return Err(format!("accepted with {outer:?} on it:\n{wrong}").into());
        }
        let mut wrong = self.eyes.altered(&stream, look, "")?;
        judge(&wrong).map_err(|e| format!("the look itself, made again: {e}"))?;
        if let Some(pane) = &mut wrong.pane {
            let row = pane.iter_mut().find(|row| row.contains(old));
            let row = row.ok_or_else(|| format!("no {old:?} in the pane"))?;
            *row = row.replacen(old, new, 1);
            if judge(&wrong).is_ok() {
                return Err(format!("accepted with {new:?} for {old:?} in the pane").into());
            }
        }
        Ok(())
    }
}

/// The four committed raw tables, for the independent classifier.
fn tables() -> &'static [RawCommittedTable] {
    static TABLES: OnceLock<Vec<RawCommittedTable>> = OnceLock::new();
    let read = |path: &&str| -> R<RawCommittedTable> {
        let dir = fixtures()
            .join("terminal-width")
            .join(transport::platform_id()?);
        let raw = std::fs::read(dir.join(format!("{path}.json")))?;
        Ok(RawCommittedTable::from_json_bytes(&raw))
    };
    TABLES.get_or_init(|| {
        let tables: R<Vec<_>> = hoh_terminal_width::PATHS.iter().map(read).collect();
        tables.unwrap_or_else(|e| panic!("the committed width tables: {e}"))
    })
}

/// `text` as it must be drawn, each piece with its columns, by the independent classifier (`tools/width-oracle`): a grapheme
/// whole, or its fallback (CR-028 section 4 rule 4) a character at a time. A line break has no column.
fn pieces(text: &str) -> Pieces {
    thread_local! {
        static DRAWN: RefCell<BTreeMap<String, Pieces>> = RefCell::default();
    }
    let drawn = |g: &str| {
        let points: Vec<u32> = g.chars().map(u32::from).collect();
        match verdict(&points, tables()) {
            _ if g == "\n" => vec![(g.to_owned(), 0)],
            IndependentVerdict::Rule3Safe(n) | IndependentVerdict::Decision2Eligible(n) => {
                vec![(g.to_owned(), n)]
            }
            IndependentVerdict::Fallback => {
                let hex: Vec<String> = points.iter().map(|p| format!("U+{p:04X}")).collect();
                let drawn = format!("<{}>", hex.join(" "));
                drawn.chars().map(|c| (c.to_string(), 1)).collect()
            }
        }
    };
    let known = |g: &str| {
        DRAWN.with_borrow_mut(|known| {
            let pieces = known.entry(g.to_owned()).or_insert_with(|| drawn(g));
            pieces.clone()
        })
    };
    text.graphemes(true).flat_map(known).collect()
}

fn text_of(pieces: &Pieces) -> String {
    let text: String = pieces.iter().map(|(text, _)| text.as_str()).collect();
    text.trim_end_matches(' ').to_owned()
}

/// A row the test computed.
fn words(text: &str) -> Row<'static> {
    Row::Is(pieces(text))
}

/// `pieces` in rows of `width` columns, as hoh breaks them: before a word that does not fit, and in a word longer than a
/// row where the row is full. A blank that no longer fits is gone.
fn wrapped(pieces: Pieces, width: u16) -> Vec<Pieces> {
    let blank = |(text, _): &(String, u16)| text == " " || text == "\n";
    let (mut rows, mut x) = (vec![Pieces::new()], 0);
    for (i, piece) in pieces.iter().enumerate() {
        let begins = !blank(piece) && (i == 0 || blank(&pieces[i - 1]));
        let word = pieces[i..].iter().take_while(|piece| !blank(piece));
        let due: u16 = match begins {
            true => word.map(|(_, span)| span).sum(),
            false => piece.1,
        };
        if x > 0 && x + due > width {
            rows.push(Pieces::new());
            x = 0;
            if blank(piece) {
                continue;
            }
        }
        if let (1.., Some(row)) = (piece.1, rows.last_mut()) {
            row.push(piece.clone());
            x += piece.1;
        }
    }
    rows
}

/// `text` in one row of `width` columns: whole, or the longest beginning that leaves room for the `…` behind it.
fn cut(text: &str, width: u16) -> Pieces {
    let (all, mark) = (pieces(text), pieces("…"));
    let columns = |pieces: &[(String, u16)]| pieces.iter().map(|(_, span)| span).sum::<u16>();
    if columns(&all) <= width {
        return all;
    }
    let fits = |n: &usize| columns(&all[..*n]) + columns(&mark) <= width;
    let kept = (0..all.len()).rev().find(fits).unwrap_or(0);
    [&all[..kept], &mark].concat()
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
fn timeline(look: &Look) -> Result<std::ops::Range<u16>, String> {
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

/// What the host knows of the one input sent: its card, before its turn ends without an answer and then, and the rows of the events since `seq`.
struct Sent {
    cards: [String; 2],
    events: Vec<String>,
    /// The last of them.
    seq: String,
}

const RECEIPT: &str = "已排队 · 已接受";
const UNANSWERED: &str = "输入未应用：empty_answer";

impl Sent {
    /// Once the host has recorded the last of it.
    fn of(fixture: &Fixture, since: &str) -> R<Self> {
        let delivered = "SELECT count(*) FROM events WHERE kind='input.delivered'";
        fixture.world.wait(delivered, "1", WAIT)?;
        let id = fixture.world.query("SELECT input_id FROM input_queue")?;
        let sql =
            format!("SELECT seq, kind, payload_json FROM events WHERE seq > {since} ORDER BY seq");
        let rows = fixture.world.rows(&sql)?;
        // The input's move is its card, and its own text the echo.
        let own = |row: &&Value| {
            let payload = row["payload_json"].as_str().unwrap_or_default();
            let text = row["kind"] == "public.message" && payload.contains(&id);
            row["kind"] != "input.moved" && !text
        };
        let seq = rows.last().ok_or("no event of the input")?["seq"].to_string();
        let rows = rows.iter().filter(own);
        let events = rows.map(|row| {
            let kind = row["kind"].as_str().ok_or("an event's kind")?;
            Ok(format!("#{} {kind}", row["seq"]))
        });
        Ok(Self {
            cards: [("DELIVERED", ""), ("REJECTED", " reason=empty_answer")].map(|(now, why)| {
                format!("输入 {id} QUEUED→{now} role=commander epoch=1 boundary=无{why}")
            }),
            events: events.collect::<R<_>>()?,
            seq,
        })
    }

    /// The card as `look` must show it, whole or cut to its row.
    fn card(&self, look: &Look) -> Pieces {
        let ended = look.has(|text| text == UNANSWERED);
        cut(&self.cards[usize::from(ended)], look.size().1)
    }

    /// The timeline up to the input: what it was in `before`, and the host's new events.
    fn known<'a>(&self, before: &'a Look) -> Result<Vec<Row<'a>>, String> {
        let there = timeline(before)?;
        let last = there.clone().rfind(|y| !before.text(*y).is_empty());
        let last = last.ok_or("nothing in the timeline before the input")?;
        let mut rows: Vec<Row> = (there.start..=last).map(|y| Row::As(before, y)).collect();
        rows.extend(self.events.iter().map(|event| words(event)));
        Ok(rows)
    }

    /// The whole timeline: the `known` rows, the `echo` and the receipt. Two seconds after the input the host gives its
    /// Commander a turn (`supervise::QUIET`), which the scripted one leaves without an answer. Only once the host has
    /// recorded more, rows of hoh's own stand in between, as many as `shown` has there, and it says that there was no answer.
    fn rows<'a>(
        &self,
        fixture: &Fixture,
        shown: &[String],
        mut known: Vec<Row<'a>>,
        echo: &[Row<'a>],
    ) -> Result<Vec<Row<'a>>, String> {
        let mut tail = echo.to_vec();
        let last = fixture.world.query("SELECT max(seq) FROM events");
        if last.map_err(|e| e.to_string())? != self.seq {
            if shown.iter().any(|row| row == UNANSWERED) {
                tail.push(words(UNANSWERED));
            }
            let used = shown.iter().rposition(|row| !row.is_empty());
            let end = used.unwrap_or(0).saturating_sub(tail.len());
            let last = match known.last() {
                Some(Row::Is(pieces)) => text_of(pieces),
                _ => return Err("no known row before the echo".to_owned()),
            };
            let from = shown[..end].iter().rposition(|row| *row == last);
            known.resize(known.len() + end - from.map_or(0, |at| at + 1), Row::Own);
        }
        tail.push(words(RECEIPT));
        Ok([known, tail].concat())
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
        // The composer's row is where it was.
        want[usize::from(before.editor())] = words("> ");
        Ok(want)
    }

    /// `after` is `before` and the input in it, drawn as `echo`.
    fn judge<'a>(
        &self,
        fixture: &Fixture,
        before: &'a Look,
        after: &Look,
        echo: &[Row<'a>],
    ) -> Result<(), String> {
        let shown = self.shown(after, timeline(after)?);
        let rows = self.rows(fixture, &shown, self.known(before)?, echo)?;
        judge(
            after,
            &self.screen(before, after, rows, false)?,
            before.cursor(),
        )
    }

    /// The timeline's `rows` in `look`, without the card.
    fn shown(&self, look: &Look, rows: std::ops::Range<u16>) -> Vec<String> {
        let mut rows = look.texts(rows);
        let card = text_of(&self.card(look));
        rows.retain(|row| *row != card);
        rows
    }

    /// The lines that stand broken into the timeline's rows of `look`, without the card. A row that does not begin as a line
    /// of hoh's does goes on the one above it; breaking the lines again must give the same rows.
    fn lines(&self, look: &Look) -> Result<Vec<String>, String> {
        let rows = self.shown(look, timeline(look)?);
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

fn docs_paragraph() -> R<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/03-ux.md");
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let digest = world::sha256_hex(&bytes);
    if digest != DOCS_SHA256 {
        return Err(format!("docs/03-ux.md sha256 {digest}, the literal is {DOCS_SHA256}").into());
    }
    let text = String::from_utf8(bytes)?;
    let mut lines = text.lines();
    if !lines.any(|line| line == "## 默认 Workspace") {
        return Err("docs/03-ux.md has no heading 默认 Workspace".into());
    }
    lines
        .find(|line| !line.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "no body paragraph under 默认 Workspace".into())
}

fn ui_glyphs() -> R<Vec<String>> {
    let path = fixtures().join("terminal-width/ui-glyphs.json");
    let doc: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let list = doc["glyphs"].as_array().ok_or("glyphs")?;
    let mut glyphs = Vec::with_capacity(list.len());
    for glyph in list {
        let text = glyph["glyph"].as_str().ok_or("glyph")?.to_owned();
        if text.is_ascii() {
            return Err(format!("ui glyph {text:?} is ASCII").into());
        }
        // U+FEFF is a BOM in hoh-core literals, not a drawn UI or border glyph. The width oracle
        // excludes that one source and still requires every other glyph to be drawn as itself.
        if text == "\u{feff}" {
            let sources = glyph["sources"].as_array().ok_or("FEFF sources")?;
            if sources.len() != 1 || sources[0] != "literal:hoh-core" {
                return Err(format!("U+FEFF sources changed: {sources:?}").into());
            }
            continue;
        }
        glyphs.push(text);
    }
    if glyphs.is_empty() {
        return Err("ui-glyphs list is empty".into());
    }
    Ok(glyphs)
}

/// Send the draft and look once the host has it and hoh shows it: `before`, and the input in it, drawn as `echo`.
fn send(
    seat: &mut Seat,
    fixture: &Fixture,
    text: &str,
    before: &Look,
    echo: &[Row<'static>],
) -> R<(Look, Sent)> {
    let since = shown_seq(before)?;
    seat.client.deliver(b"\r")?;
    seat.client.wait_draft("")?;
    seat.client.bound_count(1)?;
    fixture.sent(text, 1)?;
    let sent = Sent::of(fixture, &since)?;
    let after = seat.settled(fixture, &|look| sent.judge(fixture, before, look, echo))?;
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

/// The characters of `items` that hoh's own words do not have.
fn scalars(items: &[&Item]) -> Vec<String> {
    let chars = items.iter().flat_map(|item| item.text.chars());
    chars.filter(|c| !c.is_ascii()).map(String::from).collect()
}

fn docs() -> R {
    const SIZE: (u16, u16) = (100, 200);
    let paragraph = docs_paragraph()?;
    let glyphs = ui_glyphs()?;
    let body = format!("{paragraph}\n{}", glyphs.concat());
    // hoh's own words have some of these characters too, but no four of them in this order.
    let chars: Vec<char> = body.chars().collect();
    let runs = chars.windows(4);
    let marks = runs.filter(|run| run.iter().all(|c| !c.is_ascii()));
    let marks = marks.map(String::from_iter).collect();
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-docs", marks)?;
    // Tall and wide enough for the paragraph and the whole glyph list on one screen.
    seat.resize(SIZE.0, SIZE.1)?;
    let before = seat.settled(&fixture, &bare)?;
    seat.key(format!("\x1b[200~{body}\x1b[201~").as_bytes(), &body)?;
    let echo = echo_rows(&body, SIZE.1);
    let (after, sent) = send(&mut seat, &fixture, &body, &before, &echo)?;
    let check = |look: &Look| sent.judge(&fixture, &before, look, &echo);
    let first: String = paragraph.chars().take(1).collect();
    seat.refuses(&after, "\x1b[1;1H|", (&first, "|"), &check)?;
    seat.client.close()
}

fn paste_two_crlf() -> R {
    let fixture = Fixture::new()?;
    let marks = ["line1", "line2"].map(str::to_owned).to_vec();
    let mut seat = Seat::open(&fixture, "s3-paste", marks)?;
    let before = seat.settled(&fixture, &bare)?;
    let editor = before.editor();
    seat.client.no_bound_commands()?;
    // CR LF inside a paste joins as LF.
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
    let check = |look: &Look| sent.judge(&fixture, &before, look, &echo);
    seat.refuses(&after, "\x1b[1;1H|", ("line2", "line2 line2"), &check)?;
    seat.client.close()
}

fn backspace_wide() -> R {
    let cluster = &picked()?.wide;
    let (glyph, span) = (cluster.text.as_str(), cluster.span);
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-bs", scalars(&[cluster]))?;
    let empty = seat.settled(&fixture, &bare)?;
    let editor = empty.editor();
    let whole = format!("ab{glyph}");
    let typed = seat.edit(&empty, &whole, &whole, 4 + span)?;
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
    seat.client.close()
}

/// Text typed, sent, its bytes copied from the block the host has with `y`; the time from that key to the receipt.
/// With `idle` there is no `y`: the block is folded instead, and hoh stays open that long and then ends (S3-14).
fn submit_bytes(idle: Option<Duration>) -> R<Duration> {
    let items = picked()?;
    let clusters = [&items.wide, &items.combining, &items.fallback];
    let typed: String = clusters.iter().map(|item| item.text.as_str()).collect();
    // The typed line is not a copyable block: the scripted team records no public.message for it. The host serves one.
    let original = format!("{typed}\n{COPY_TAIL}");
    let fixture = Fixture::new()?;
    let block = serve_assistant_block(&fixture, &original)?;
    let mut marks = scalars(&clusters);
    marks.push(COPY_TAIL.to_owned());
    let mut seat = Seat::open(&fixture, "s3-submit", marks)?;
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
    let full = |look: &Look| judge(look, &want, end);
    seat.look("the typed line", |look| look.cursor() == end, &full)?;
    let echo = echo_rows(&typed, COLS);
    let (_, sent) = send(&mut seat, &fixture, &typed, &before, &echo)?;

    // In the list the block's row has `mark`, and `under` stands below it.
    let last = "> 焦点 list";
    let list = |look: &Look, mark: &str, under: &[Row<'static>]| -> Result<(), String> {
        let mut known = sent.known(&before)?;
        let at = known.len() - sent.events.len() - 1;
        let block = std::iter::once(Row::Is(title(mark, &served)));
        known.splice(at..=at, block.chain(under.iter().cloned()));
        let mut shown = sent.shown(look, timeline(look)?);
        shown.truncate(shown.iter().position(|row| row == last).unwrap_or(0));
        let mut rows = sent.rows(&fixture, &shown, known, &echo)?;
        rows.push(words(last));
        judge(look, &sent.screen(&before, look, rows, true)?, None)
    };
    // The served block selected in the list, then open: the two states before the key.
    seat.client.deliver(b"\t")?;
    let there = |look: &Look| look.has(|text| text == last);
    seat.look("the list", there, &|look| list(look, "", &[]))?;
    seat.client.deliver(b"\x1b[A")?;
    let there = |look: &Look| look.has(|text| text.starts_with("> 助手 developer"));
    seat.look("the served block", there, &|look| list(look, "> ", &[]))?;
    let sha = world::sha256_hex(original.as_bytes());
    let exports = fixture.world.project().join(".hoh/exports");
    let file = exports.join(format!("{sha}.txt")).display().to_string();
    let head = format!("  展开 message {block} · Space 折叠 · Esc 返回");
    let open = [&head, &format!("  {typed}"), &format!("  {COPY_TAIL}")].map(|row| words(row));
    // The viewport breaks at the last blank that fits.
    let receipt = [
        format!("  copied to file {file}"),
        format!("  sha256 {sha}"),
        format!("  bytes {}", original.len()),
    ];
    let receipt = receipt.iter().flat_map(|row| wrapped(pieces(row), COLS));
    let copied = [&open[..], &receipt.map(Row::Is).collect::<Vec<_>>()].concat();
    seat.client.deliver(b"\r")?;
    let there = |look: &Look| look.has(|text| text == head);
    let opened = seat.look("the open block", there, &|look| list(look, "> ", &open))?;
    // Known before the key: the block is selected and open, nothing says that it was copied, and there is no export.
    exported(&exports, None)?;
    let key = Instant::now();
    if let Some(idle) = idle {
        seat.client.deliver(b" ")?;
        // The block is folded: its row alone, until the host's later events push it out.
        let folded = |look: &Look| {
            let alone = look.has(|text| text.starts_with("> 助手 developer"));
            (alone || look.has(|text| text == UNANSWERED)) && !look.has(|text| text == head)
        };
        while key.elapsed() < idle {
            seat.look("the folded block", folded, &|look| list(look, "> ", &[]))?;
            exported(&exports, None)?;
        }
        seat.client.deliver(b"\x03")?;
        seat.client.leave(b"\r")?;
        seat.client.finish_exit(0)?;
        exported(&exports, None)?;
        // Nor was there a receipt between two looks.
        if copied_since(&opened, &seat.client.pty.output())? {
            return Err("a receipt without its key".into());
        }
        return Ok(idle);
    }
    seat.client.deliver(b"y")?;
    let there = |look: &Look| look.has(|text| text.starts_with("  bytes "));
    let done = seat.look("the receipt", there, &|look| list(look, "> ", &copied))?;
    let took = key.elapsed();
    // And after it: the receipt, and one file with these bytes.
    exported(&exports, Some((&file, original.as_bytes())))?;
    if !copied_since(&opened, &seat.client.pty.output())? {
        return Err("a receipt is not found in the bytes".into());
    }
    if list(&done, "> ", &open).is_ok() || list(&opened, "> ", &copied).is_ok() {
        return Err("the receipt makes no difference to the judge".into());
    }
    let path = transport::active_kind().id();
    let bytes = original.len();
    eprintln!("S3_CAPTURE submit {path} y {block} {bytes} bytes sha256 {sha} after {took:?}");
    seat.client.close()?;
    Ok(took)
}

/// Whether any screen `stream` made after `look`, at a terminal of the first size, had a receipt.
fn copied_since(look: &Look, stream: &[u8]) -> R<bool> {
    let mut eyes = Eyes::new(ROWS, COLS)?;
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

/// S3-14: `y` is what copies. The same run without it, open three times as long as `y` needed, has no export and no receipt.
/// A product that copies by itself later than that is not found out here (ADR-041).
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
    if found != due {
        return Err(format!("the exports are {found:?}, due are {due:?}").into());
    }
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

fn move_resize() -> R {
    let cluster = &picked()?.wide;
    let (glyph, span) = (cluster.text.as_str(), cluster.span);
    let line = format!("{}{glyph}", "a".repeat(60));
    let mut marks = scalars(&[cluster]);
    marks.push("a".repeat(9));
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-move", marks)?;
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
    let at_first = |look: &Look| sent.judge(&fixture, &before, look, &echo);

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
        let shown = sent.shown(look, here.clone());
        let rows = sent.rows(&fixture, &shown, known.clone(), &broken)?;
        want.extend(placed(rows, &here, Some((at, card)))?);
        want.extend(["> ", "输入 / Ctrl+C退出"].map(words));
        judge(look, &want, Some((last - 1, 2)))
    };
    seat.resize(NARROW.0, NARROW.1)?;
    let echoed = |look: &Look| look.composes(">", 2) && look.has(|text| text.starts_with("你："));
    let narrow = seat.look("the line in two rows", echoed, &at_narrow)?;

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
    for (look, known, judge) in looks {
        let row = look.row("a known row", |text| text.contains(known))?;
        for (y, x) in [(row + 1, 27), (row, 30), (3, 30)] {
            let pane = (known, &*format!("{known}          {half}"));
            seat.refuses(look, &format!("\x1b[{y};{x}H{half}"), pane, judge)?;
        }
    }
    seat.client.close()
}

/// The application's session on the active path under a shell that outlives it.
struct Retained {
    /// First: the shell is released before the client is waited for.
    release: transport::Release,
    seat: Seat,
    dir: PathBuf,
    /// On a tmux path what the pane was given.
    tap: Option<PathBuf>,
    /// Last: the host outlives the client.
    fixture: Fixture,
}

impl Retained {
    fn open(panic: bool) -> R<Self> {
        let fixture = Fixture::start("[ui]\nmouse = true\n", false)?;
        let label = if panic { "s3-panic" } else { "s3-quit" };
        let dir = fixture.world.root().join(format!("{label}-retain"));
        std::fs::create_dir_all(&dir)?;
        let guard = transport::RetainGuard::enter(&dir);
        let tap = transport::active_kind()
            .tmux()
            .then(|| fixture.world.root().join(format!("{label}.tap")));
        let extra = &[("HOH_DEBUG_TUI_PANIC", "1")][..usize::from(panic)];
        let client = Client::launch_client(
            &fixture.world,
            &fixture.run,
            label,
            tap.as_deref(),
            ROWS,
            COLS,
            extra,
        )?;
        drop(guard);
        Ok(Self {
            release: transport::Release::on_drop(&dir),
            seat: Seat {
                client,
                eyes: Eyes::new(ROWS, COLS)?,
            },
            dir,
            tap,
            fixture,
        })
    }

    /// hoh ends as asked for; the shell above it has said so.
    fn ended(&mut self, panic: bool) -> R {
        let seat = &mut self.seat;
        if !panic {
            seat.client.wait_ready(&self.fixture.run, ROWS, COLS)?;
            held("running")?;
            seat.client.deliver(b"\x03")?;
            let menu = |look: &Look| look.has(|text| text.contains("脱离"));
            seat.look("the menu Ctrl+C opens", menu, &bare)?;
            seat.client.leave(b"\r")?;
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
        release,
        seat,
        dir,
        tap,
        ..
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
    let own = match tap {
        Some(tap) => to_the_end("the pane's tap", || Ok(std::fs::read(&*tap)?))?,
        None => seat.client.pty.output(),
    };
    let before = std::fs::read_to_string(dir.join("stty-before"))?;
    let after = std::fs::read_to_string(dir.join("stty-after"))?;
    judge_stty(&before, &after)?;
    let status = std::fs::read_to_string(dir.join("shell-status"))?;
    if status.trim() != code.to_string() {
        return Err(format!("the shell saw status {status:?}, expected {code}").into());
    }
    modes(&own)?;
    let pane = (SENTINEL_AFTER, "S3SENTINEL-AFTER S3SENTINEL-AFTER");
    seat.refuses(&waiting, "\x1b[1;1H|", pane, &shell)?;

    release.now()?;
    seat.client.finish_exit(code)?;
    seat.eyes.feed(&seat.client.pty.output())?;
    let last = seat.eyes.look(None);
    let left = |look: &Look| {
        all_off(look)?;
        match tmux {
            true => said_only(look, &[OUTER_BEFORE, "[exited]"]),
            false => shell(look),
        }
    };
    left(&last)?;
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

/// Every mode vt100 can be asked for is off, and the cursor is shown.
fn all_off(look: &Look) -> Result<(), String> {
    let screen = &look.screen;
    let mouse = screen.mouse_protocol_mode();
    let encoding = screen.mouse_protocol_encoding();
    let plain = vt100::MouseProtocolEncoding::Default;
    let on = [
        ("the alternate screen", screen.alternate_screen()),
        ("bracketed paste", screen.bracketed_paste()),
        ("the mouse", mouse != vt100::MouseProtocolMode::None),
        ("the mouse encoding", encoding != plain),
        ("application cursor keys", screen.application_cursor()),
        ("the application keypad", screen.application_keypad()),
        ("a hidden cursor", screen.hide_cursor()),
    ];
    let on = on.iter().filter_map(|(name, on)| on.then_some(*name));
    let on: Vec<&str> = on.collect();
    if on.is_empty() {
        return Ok(());
    }
    Err(format!("left on: {on:?}"))
}

/// What `read` gives once it gives something, within the clause's limit.
fn until<T>(what: &str, read: impl Fn() -> R<Option<T>>) -> R<T> {
    let end = Instant::now() + WAIT;
    loop {
        match read().map_err(|e| format!("{what}: {e}"))? {
            Some(got) => return Ok(got),
            None if Instant::now() >= end => {
                return Err(format!("{what}: not within {WAIT:?}").into());
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// What `read` gives once the shell's last word is in it (S3-11). The shell says it after hoh has ended, on the same
/// terminal, so nothing of the session comes later; that hoh has left the screen, or that the shell is ready, does not say
/// that the rest has arrived. A source that cannot be read is an error at once.
fn to_the_end(what: &str, read: impl Fn() -> R<Vec<u8>>) -> R<Vec<u8>> {
    until(&format!("{SENTINEL_AFTER} in {what}"), || {
        let bytes = read()?;
        let said = String::from_utf8_lossy(&bytes).contains(SENTINEL_AFTER);
        Ok(said.then_some(bytes))
    })
}

/// The private modes hoh sets with the mouse on, in the order `terminal.rs` `open_with` sets them and `close` takes them back.
const OPENED: [u16; 5] = [1049, 2004, 1000, 1002, 1006];
const CLOSED: [u16; 5] = [1006, 1002, 1000, 2004, 1049];
/// What `reset_private_modes` takes back before the first of them, whoever set it; then it shows the cursor.
const RESET: [u16; 5] = [1000, 1002, 1003, 1006, 2004];
const CURSOR: u16 = 25;

/// The private modes set (`h`) and taken back (`l`) in `bytes`, in order. hoh sends no other kind of control sequence than
/// these, `H`, `J` and `m`; one that is there would be a mode nobody looks at.
fn private_modes(bytes: &[u8]) -> Result<Vec<(u16, bool)>, String> {
    let mut modes = Vec::new();
    for part in bytes.split(|b| *b == 0x1b).skip(1) {
        let shown = String::from_utf8_lossy(&part[..part.len().min(12)]);
        let other = || format!("ESC {shown:?} is no sequence of hoh's");
        let rest = part.strip_prefix(b"[").ok_or_else(other)?;
        let end = rest
            .iter()
            .position(|b| (0x40..0x7f).contains(b))
            .ok_or_else(other)?;
        let text = std::str::from_utf8(&rest[..end]).map_err(|_| other())?;
        match (text.strip_prefix('?'), rest[end]) {
            (Some(numbers), b'h' | b'l') => {
                for n in numbers.split(';') {
                    modes.push((n.parse().map_err(|_| other())?, rest[end] == b'h'));
                }
            }
            (None, b'H' | b'J' | b'm')
                if text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b";:".contains(&b)) => {}
            _ => return Err(other()),
        }
    }
    Ok(modes)
}

/// The modes over the whole session: the start's reset, each mode opened once while closed and closed once while open, all in
/// the product's order, and nothing else is said of any; from the opening on every hidden cursor is shown again, the last one
/// too; and a terminal that got these bytes has every mode off.
fn modes(bytes: &[u8]) -> Result<(), String> {
    let list = |modes: &[u16], on| modes.iter().map(|mode| (*mode, on)).collect::<Vec<_>>();
    let due = [
        list(&RESET, false),
        list(&[CURSOR], true),
        list(&OPENED, true),
        list(&CLOSED, false),
    ];
    let mut due = due.concat().into_iter().peekable();
    let mut open: Vec<u16> = Vec::new();
    let (mut entered, mut hides, mut shows, mut cursor) = (false, 0, 0, false);
    let name = |(mode, on): (u16, bool)| format!("{mode}{}", if on { 'h' } else { 'l' });
    for (mode, on) in private_modes(bytes)? {
        let next = due.peek().copied();
        if mode == CURSOR && entered {
            cursor = on;
            hides += usize::from(!on);
            shows += usize::from(on && hides > 0);
        } else if next == Some((mode, on)) {
            due.next();
            entered |= mode == OPENED[0];
            open.retain(|other| *other != mode);
            if on && entered {
                open.push(mode);
            }
        } else {
            let next = next.map_or("nothing".to_owned(), name);
            return Err(format!(
                "{} where {next} is due; open are {open:?}",
                name((mode, on))
            ));
        }
    }
    if let Some(next) = due.next() {
        return Err(format!(
            "it ends where {} is due; open are {open:?}",
            name(next)
        ));
    }
    if !cursor {
        return Err("the cursor is not shown at the end".to_owned());
    }
    if hides != shows {
        return Err(format!(
            "the cursor is hidden {hides} times and shown {shows}"
        ));
    }
    let mut eyes = Eyes::new(ROWS, COLS).map_err(|e| e.to_string())?;
    eyes.feed(bytes).map_err(|e| e.to_string())?;
    all_off(&eyes.look(None))
}

pub(crate) fn run(clause: &str) -> R {
    let started = Instant::now();
    let result = match clause {
        "docs03" => docs(),
        "paste_two_crlf" => paste_two_crlf(),
        "backspace_wide" => backspace_wide(),
        "submit_bytes" => submit_bytes(None).map(drop),
        "move_resize" => move_resize(),
        "panic_exit" => retained(true),
        "stty_while_alive" => retained(false),
        other => Err(format!("unknown S3 clause {other}").into()),
    };
    eprintln!(
        "S3_SECONDS {clause} {} {:.3}",
        transport::active_kind().id(),
        started.elapsed().as_secs_f64()
    );
    result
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

/// S3-18 (T07S3-R-206), and the others: one mode alone left on is named.
#[test]
fn t07s4b2c_judge_negative_a_mode_left_on() -> R {
    all_off(&shown(3, 20, "x")?.1)?;
    for (on, name) in [
        ("\x1b[?1006h", "the mouse encoding"),
        ("\x1b[?1000h", "the mouse"),
        ("\x1b[?2004h", "bracketed paste"),
        ("\x1b[?25l", "a hidden cursor"),
    ] {
        let err = all_off(&shown(3, 20, on)?.1).expect_err(name);
        assert_eq!(err, format!("left on: [{name:?}]"));
    }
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

/// A session as hoh writes it, `old` replaced by `new`.
#[cfg(test)]
fn session(old: &str, new: &str) -> Vec<u8> {
    let modes = |list: &[u16], end| -> String {
        list.iter()
            .map(|mode| format!("\x1b[?{mode}{end}"))
            .collect()
    };
    let good = [
        "BEFORE\r\n",
        &modes(&RESET, 'l'),
        "\x1b[?25h",
        &modes(&OPENED, 'h'),
        "\x1b[?25l\x1b[H\x1b[1;38;5;6mhoh\x1b[m",
        &modes(&CLOSED, 'l'),
        "\x1b[?25h\r\nAFTER\r\n",
    ]
    .concat();
    assert_eq!(modes_text(&good), Ok(()));
    assert_eq!(good.matches(old).count(), 1, "{old:?}");
    good.replace(old, new).into_bytes()
}

#[cfg(test)]
fn modes_text(text: &str) -> Result<(), String> {
    modes(text.as_bytes())
}

#[test]
fn t07s4b2c_judge_negative_unclosed_paste() {
    let end = "\x1b[?2004l\x1b[?1049l";
    let wrong = [
        ("\x1b[?1049l", "1049l where 2004l is due"),
        // R-103: a count of openings and closings finds these two in order.
        (
            "\x1b[?2004l\x1b[?2004l\x1b[?2004h\x1b[?1049l",
            "2004l where 1049l is due",
        ),
        (
            "\x1b[?2004l\x1b[?2004h\x1b[?2004l\x1b[?1049l",
            "2004h where 1049l is due",
        ),
        (
            "\x1b[?2004l\x1b[?1049l\x1b[?2004l",
            "2004l where nothing is due",
        ),
        ("\x1b[?2004l", "it ends where 1049l is due"),
    ];
    for (new, why) in wrong {
        let err = modes(&session(end, new)).expect_err(new);
        assert!(err.contains(why), "{new:?}: {err}");
    }
}

#[test]
fn t07s4b2c_judge_negative_cut_span() -> R {
    let cluster = picked()?.wide;
    let glyph = &cluster.text;
    let (_, before) = shown(3, 20, "> ")?;
    let want = || but(&before, 0, pieces(&format!("> {glyph}")));
    let (_, whole) = shown(3, 20, &format!("> {glyph}"))?;
    judge(&whole, &want(), Some((0, 2 + cluster.span)))?;
    // Written over its second column, its last scalar gone, a column further right, in one column too many.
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

fn judge_stty(before: &str, after: &str) -> Result<(), String> {
    let before = before.trim();
    let after = after.trim();
    if before.is_empty() || after.is_empty() {
        return Err(format!(
            "stty -g is empty:\nbefore {before:?}\nafter  {after:?}"
        ));
    }
    if before != after {
        return Err(format!(
            "stty while the session is alive:\nbefore {before}\nafter  {after}"
        ));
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
fn t07s4b2c_judge_negative_nothing_opened() {
    let reset = "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h";
    for (bytes, due) in [("", "1000l"), (reset, "1049h")] {
        let err = modes_text(bytes).expect_err("a session that opened nothing must be refused");
        assert!(
            err.contains(&format!("it ends where {due} is due")),
            "{err}"
        );
    }
    // Opened twice, out of order; the start's reset with one twice, missing, in another order, without the cursor (S3-16); a
    // cursor left hidden, hidden once more than shown; sequences hoh does not send.
    for (old, new, why) in [
        (
            "\x1b[?1049h",
            "\x1b[?1049h\x1b[?1049h",
            "1049h where 2004h is due",
        ),
        ("\x1b[?1002h", "", "1006h where 1002h is due"),
        (
            "\x1b[?1003l",
            "\x1b[?1003l\x1b[?1003l",
            "1003l where 1006l is due",
        ),
        ("\x1b[?1003l", "", "1006l where 1003l is due"),
        (
            "\x1b[?1000l\x1b[?1002l",
            "\x1b[?1002l\x1b[?1000l",
            "1002l where 1000l is due",
        ),
        (
            "\x1b[?25h\x1b[?1049h",
            "\x1b[?1049h",
            "1049h where 25h is due",
        ),
        (
            "\x1b[?25l\x1b[H",
            "\x1b[?25l\x1b[?25l\x1b[H",
            "hidden 2 times and shown 1",
        ),
        (
            "\x1b[?25h\r\nAFTER",
            "\x1b[?25l\r\nAFTER",
            "the cursor is not shown",
        ),
        ("\x1b[H", "\x1b[>1u", "no sequence of hoh's"),
        ("\x1b[H", "\x1b=", "no sequence of hoh's"),
    ] {
        let err = modes(&session(old, new)).expect_err(new);
        assert!(err.contains(why), "{new:?}: {err}");
    }
}

#[test]
fn t07s4b2c_judge_negative_missing_tap() {
    let none = Path::new("t07s3f1-no-tap-file");
    let missing = to_the_end("the pane's tap", || Ok(std::fs::read(none)?)).expect_err("no tap");
    assert!(missing.to_string().contains("tap"), "{missing}");
}

#[test]
fn t07s4b2c_judge_negative_1003_opened() {
    // 1003 is opened and later closed. Pairing alone must not accept it.
    let opened = "\x1b[?1006h\x1b[?25l\x1b[H";
    let wrong = session(opened, "\x1b[?1006h\x1b[?1003h\x1b[H\x1b[?1003l");
    let err = modes(&wrong).expect_err("1003 opened must be refused");
    assert!(err.contains("1003h where 1006l is due"), "{err}");
}

#[test]
fn t07s4b2c_judge_negative_empty_stty() {
    let err = judge_stty("", "").expect_err("empty stty -g must be refused");
    assert!(err.contains("stty") || err.contains("empty"), "{err}");
    let blank = judge_stty("  ", "  ").expect_err("blank stty -g must be refused");
    assert!(blank.contains("empty"), "{blank}");
    assert!(judge_stty("500", "500").is_ok());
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
    all_off(&look)?;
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

/// S3-11: hoh has left the screen before the shell above it has said its last word, and both arrive here later than the
/// shell's `shell-ready`. What is judged ends with that word.
#[test]
fn t07s4b2c_the_session_ends_with_the_shell_s_last_word() -> R {
    let dir = tempfile::tempdir()?;
    let tap = dir.path().join("late.tap");
    let left = format!("{SENTINEL_BEFORE}\r\n\x1b[?1049h\x1b[?1049l");
    std::fs::write(&tap, &left)?;
    let rest = format!("\x1b[?2004h{SENTINEL_AFTER}\r\n");
    let late = {
        let (tap, rest) = (tap.clone(), rest.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&tap, format!("{left}{rest}"))
        })
    };
    let got = to_the_end("the tap", || Ok(std::fs::read(&tap)?))?;
    late.join().map_err(|_| "the late writer")??;
    let said = String::from_utf8_lossy(&got);
    assert!(said.ends_with(&rest), "judged before the end: {said:?}");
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

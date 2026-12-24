//! M4-T07 S4b-2 2b-2 S3: the then-clauses of AC-015-01 that the last column (2b-1), regeneration and
//! the corpus draw do not cover. Each clause runs on the four paths. Clusters come from the classifier
//! output (`tests/fixtures/tui-matrix/<platform>.clusters.json`) or are chosen by the same walk of the
//! committed width tables. A cluster is judged by its cells, each by its kind, in a row compared whole: a cursor read
//! after ratatui's absolute MoveTo says where hoh put it, not how wide the cluster is.

use super::corpus::Cell;
use super::transport::OUTER_BEFORE;
use super::{COLS, Client, Fixture, ROWS, WAIT, transport, world};
use crate::pty::R;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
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
    let mut tables = Vec::new();
    for path in hoh_terminal_width::PATHS {
        let name = format!("{path}.json");
        let table = root.join("terminal-width").join(&platform).join(&name);
        let raw = std::fs::read(&table).map_err(|e| format!("{}: {e}", table.display()))?;
        if doc["tables_sha256"][&name] != json!(world::sha256_hex(&raw)) {
            return Err(format!("{}: not made from this {name}", file.display()).into());
        }
        tables.push(serde_json::from_slice::<Value>(&raw)?);
    }
    let wide_doc = &doc["clusters"]["safe4"];
    let wide = Item {
        text: wide_doc["text"].as_str().ok_or("safe4 text")?.to_owned(),
        span: u16::try_from(wide_doc["span"].as_u64().ok_or("safe4 span")?)?,
    };
    let (combining, fallback) = walk_tables(&tables)?;
    Ok(Picked {
        wide,
        combining,
        fallback,
    })
}

/// First all-paths-safe one-grapheme sequence that contains a combining mark, and the first
/// one-grapheme sequence whose unsafe reasons include `neighbour-dependent-span`. Table order.
fn walk_tables(tables: &[Value]) -> R<(Item, Item)> {
    let direct = tables[0]["sequences"].as_array().ok_or("sequences")?;
    let mut combining = None;
    let mut fallback = None;
    for (index, seq) in direct.iter().enumerate() {
        let item = seq["item"].as_array().ok_or("item")?;
        let mut text = String::new();
        for n in item {
            let cp = u32::try_from(n.as_u64().ok_or("code point")?)?;
            text.push(char::from_u32(cp).ok_or("code point")?);
        }
        if text.graphemes(true).count() != 1 {
            continue;
        }
        let mut obs = Vec::with_capacity(tables.len());
        for doc in tables {
            let seq = &doc["sequences"][index];
            if seq["item"] != json!(item) {
                return Err("width tables disagree on sequence order".into());
            }
            let at = usize::try_from(seq["observation"].as_u64().ok_or("observation")?)?;
            obs.push(doc["observations"].get(at).ok_or("observation index")?);
        }
        let has_reason = |o: &&Value, needle: &str| {
            o["unsafe_reasons"]
                .as_array()
                .is_some_and(|list| list.iter().any(|r| r.as_str() == Some(needle)))
        };
        let safe = obs.iter().all(|o| {
            o["unsafe_reasons"]
                .as_array()
                .is_some_and(|list| list.is_empty())
        });
        if combining.is_none() && safe && text.chars().any(combining_mark) {
            let span = obs[0]["cells"].as_u64().ok_or("combining cells")?;
            combining = Some(Item {
                text: text.clone(),
                span: u16::try_from(span)?,
            });
        }
        if fallback.is_none()
            && obs
                .iter()
                .any(|o| has_reason(o, "neighbour-dependent-span"))
        {
            let span = obs
                .iter()
                .find_map(|o| o["cells"].as_u64())
                .ok_or("fallback cells")?;
            fallback = Some(Item {
                text,
                span: u16::try_from(span)?,
            });
        }
        if combining.is_some() && fallback.is_some() {
            break;
        }
    }
    Ok((
        combining.ok_or("no all-paths-safe combining sequence")?,
        fallback.ok_or("no neighbour-dependent-span sequence")?,
    ))
}

/// Unicode combining class > 0 for nonspacing marks. Not a width function and not a cluster list.
fn combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{0483}'..='\u{0489}'
            | '\u{0591}'..='\u{05BD}'
            | '\u{05BF}'
            | '\u{05C1}'..='\u{05C2}'
            | '\u{05C4}'..='\u{05C5}'
            | '\u{05C7}'
            | '\u{0610}'..='\u{061A}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{06D6}'..='\u{06DC}'
            | '\u{06DF}'..='\u{06E4}'
            | '\u{06E7}'..='\u{06E8}'
            | '\u{06EA}'..='\u{06ED}'
            | '\u{0711}'
            | '\u{0730}'..='\u{074A}'
            | '\u{07A6}'..='\u{07B0}'
            | '\u{07EB}'..='\u{07F3}'
            | '\u{0816}'..='\u{0819}'
            | '\u{081B}'..='\u{0823}'
            | '\u{0825}'..='\u{0827}'
            | '\u{0829}'..='\u{082D}'
            | '\u{0859}'..='\u{085B}'
            | '\u{0898}'..='\u{089F}'
            | '\u{08CA}'..='\u{08E1}'
            | '\u{08E3}'..='\u{0903}'
            | '\u{093A}'..='\u{093C}'
            | '\u{094D}'
            | '\u{0951}'..='\u{0954}'
            | '\u{0962}'..='\u{0963}'
            | '\u{1AB0}'..='\u{1ACE}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20F0}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn capture(name: &str, value: &Value) {
    eprintln!("S3_CAPTURE {name} {value}");
    let Some(root) = std::env::var_os("HOH_S3_CAPTURE") else {
        return;
    };
    let dir = PathBuf::from(root);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("{name}.json")), value.to_string());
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
        })
    }

    /// Show what is new in `stream`; whether anything was.
    fn feed(&mut self, stream: &[u8]) -> R<bool> {
        let before = self.fed;
        while let Some((from, rows, cols)) = self.sizes.get(self.sized).copied() {
            if from > stream.len() {
                break;
            }
            self.parser.process(&stream[self.fed..from]);
            self.fed = from;
            let (rows, cols) = (cells_of(rows)?, cells_of(cols)?);
            self.parser.screen_mut().set_size(rows, cols);
            self.sized += 1;
        }
        self.parser.process(&stream[self.fed..]);
        self.fed = stream.len();
        Ok(self.fed > before)
    }

    fn look(&self, pane: Option<Vec<String>>) -> Look {
        Look {
            screen: self.parser.screen().clone(),
            pane,
            at: self.fed,
            sized: self.sized,
        }
    }

    /// `look` with `more` written to the outer terminal behind it, for the judge to refuse.
    fn altered(&self, stream: &[u8], look: &Look, more: &str) -> R<Look> {
        let (_, rows, cols) = self.sizes[0];
        let mut other = Self::new(rows, cols)?;
        other.sizes = self.sizes[..look.sized].to_vec();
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

    /// No character of `cluster` stands anywhere: one that does later is the act's.
    fn lacks(&self, cluster: &Item) -> Result<(), String> {
        let shown = self.to_string();
        match cluster.text.chars().find(|c| shown.contains(*c)) {
            Some(c) => Err(format!("{c:?} before the act\n{self}")),
            None => Ok(()),
        }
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
    /// The row of that look, cell by cell.
    As(&'a Look, u16),
    /// This text with other numbers in it: hoh's clock and counters.
    Counts(String),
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
    let mut wrong = Vec::new();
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
        };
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
    }
    if look.cursor() != cursor {
        let is = look.cursor();
        wrong.push(format!("the cursor must be at {cursor:?}, is at {is:?}"));
    }
    if wrong.is_empty() {
        return Ok(());
    }
    Err(format!("{}\n{look}", wrong.join("\n")))
}

/// Whether the rows `shown` are the end of the text `all` (rows of another width), glyph by glyph in its order, and whether
/// they are the whole of it. Blanks count but for those a row begins or ends with: there the text was broken.
fn the_end_of(all: &[String], shown: &[String]) -> Result<bool, String> {
    let flat = |rows: &[String]| -> Vec<char> { rows.join("\n").chars().rev().collect() };
    let (all, shown) = (flat(all), flat(shown));
    let edge = |c: Option<&char>| c.is_none_or(|c| *c == '\n');
    let skip = |text: &[char], mut i: usize| {
        while text.get(i).is_some_and(|c| *c == ' ' || *c == '\n') {
            i += 1;
        }
        i
    };
    let (mut a, mut s) = (0, 0);
    loop {
        if edge(all.get(a)) || edge(shown.get(s)) {
            (a, s) = (skip(&all, a), skip(&shown, s));
        }
        match (all.get(a), shown.get(s)) {
            (_, None) => return Ok(a == all.len()),
            (Some(x), Some(y)) if x == y => (a, s) = (a + 1, s + 1),
            (x, y) => {
                let behind: String = shown[..s].iter().rev().take(40).collect();
                return Err(format!("{y:?} stands before {behind:?}, due is {x:?}"));
            }
        }
    }
}

type Judge<'a> = dyn Fn(&Look) -> Result<(), String> + 'a;

/// A client and the eyes on its terminal.
struct Seat {
    client: Client,
    eyes: Eyes,
}

impl Seat {
    fn open(fixture: &Fixture, label: &str) -> R<Self> {
        let mut client =
            Client::launch_client(&fixture.world, &fixture.run, label, None, ROWS, COLS, &[])?;
        client.wait_ready(&fixture.run, ROWS, COLS)?;
        Ok(Self {
            client,
            eyes: Eyes::new(ROWS, COLS)?,
        })
    }

    /// The screens once `there` holds for them and nothing came for [`QUIET`]. `there` is only what the look waits for; it
    /// says nothing of the rest, which is for the judge. The wait ends with the clause's limit and shows the last look.
    fn look(&mut self, what: &str, there: impl Fn(&Look) -> bool) -> R<Look> {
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

    /// The look at an empty composer once hoh shows everything the host has recorded.
    fn settled(&mut self, fixture: &Fixture) -> R<Look> {
        let last = || fixture.world.query("SELECT max(seq) FROM events");
        let end = Instant::now() + WAIT;
        loop {
            let seq = last()?;
            let followed = format!("已跟到 {seq} ");
            let look = self.look("every event of the host", |look| {
                look.composes(">", 2) && look.texts(0..look.size().0).join("\n").contains(&followed)
            })?;
            if last()? == seq {
                // On a tmux path the pane shows what the outer terminal does.
                let own: Vec<Row> = (0..look.size().0).map(|y| Row::As(&look, y)).collect();
                judge(&look, &own, look.cursor())?;
                return Ok(look);
            }
            if Instant::now() >= end {
                return Err("the host records without end".into());
            }
        }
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
    fn edit(&mut self, before: &Look, key: &str, draft: &str, column: u16, c: &Item) -> R<Look> {
        self.key(key.as_bytes(), draft)?;
        let (text, at) = (format!("> {draft}"), before.editor());
        let look = self.look(&text, |look| look.composes(text.trim_end(), column))?;
        let want = but(before, at, pieces(&text, &[c]));
        judge(&look, &want, Some((at, column)))?;
        Ok(look)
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

/// `text` with the columns of each piece: `clusters` in their spans, ASCII and `·` in one, the few other characters of hoh's
/// own words used here in two.
fn pieces(text: &str, clusters: &[&Item]) -> Pieces {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let cluster = clusters.iter().find(|item| rest.starts_with(&item.text));
        let (piece, span) = match cluster {
            Some(item) => (item.text.clone(), item.span),
            None if c.is_ascii() || matches!(c, '·' | '→') => (c.to_string(), 1),
            None => (c.to_string(), 2),
        };
        rest = &rest[piece.len()..];
        out.push((piece, span));
    }
    out
}

/// A row of hoh's own words.
fn words(text: &str) -> Row<'static> {
    Row::Is(pieces(text, &[]))
}

/// `pieces` in rows of `width` columns: a piece that does not fit goes whole to the next row.
fn wrapped(pieces: Pieces, width: u16) -> Vec<Pieces> {
    let mut rows = vec![Pieces::new()];
    let mut col = 0;
    for (text, span) in pieces {
        if col + span > width {
            rows.push(Pieces::new());
            col = 0;
        }
        col += span;
        if let Some(row) = rows.last_mut() {
            row.push((text, span));
        }
    }
    rows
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

/// What the host knows of the one input sent: its card, and the rows of the events since `seq`.
struct Sent {
    card: String,
    events: Vec<String>,
}

const RECEIPT: &str = "已排队 · 已接受";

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
        let rows = rows.iter().filter(own);
        let events = rows.map(|row| {
            let kind = row["kind"].as_str().ok_or("an event's kind")?;
            Ok(format!("#{} {kind}", row["seq"]))
        });
        Ok(Self {
            card: format!("输入 {id} QUEUED→DELIVERED role=commander epoch=1 boundary=无"),
            events: events.collect::<R<_>>()?,
        })
    }

    /// The timeline after the input: what it was in `before`, the host's new events, the `echo` and its receipt.
    fn rows<'a>(&self, before: &'a Look, echo: Vec<Row<'a>>) -> Result<Vec<Row<'a>>, String> {
        let there = timeline(before)?;
        let last = there.clone().rfind(|y| !before.text(*y).is_empty());
        let last = last.ok_or("nothing in the timeline before the input")?;
        let mut rows: Vec<Row> = (there.start..=last).map(|y| Row::As(before, y)).collect();
        rows.extend(self.events.iter().map(|event| words(event)));
        rows.extend(echo);
        rows.push(words(RECEIPT));
        Ok(rows)
    }

    /// The screen `after`, from the one `before` it at the same size: as much of the end of `rows` as there is room for, the
    /// input's card on one row of it (or, `pushed` out by them, on none); the composer empty; all else as it was, but for
    /// hoh's counters.
    fn screen<'a>(
        &self,
        before: &'a Look,
        after: &Look,
        mut rows: Vec<Row<'a>>,
        pushed: bool,
    ) -> Result<Vec<Row<'a>>, String> {
        let here = timeline(after)?;
        let card = match after.row("the input's card", |text| text == self.card) {
            Err(_) if pushed && !after.to_string().contains(&self.card) => None,
            card => Some(card?),
        };
        let room = here.len() - usize::from(card.is_some());
        let mut rows = rows.split_off(rows.len().saturating_sub(room));
        // Fewer than there is room for: blank rows below them.
        rows.resize_with(room, || words(""));
        if let Some(card) = card {
            if !here.contains(&card) {
                return Err(format!("the card is on row {card}, not in {here:?}"));
            }
            rows.insert(usize::from(card - here.start), words(&self.card));
        }
        let mut want: Vec<Row> = (0..here.start).map(|y| Row::As(before, y)).collect();
        want.extend(rows);
        want.extend((here.end..after.size().0).map(|y| Row::Counts(before.text(y))));
        // The composer's row is where it was.
        want[usize::from(before.editor())] = words("> ");
        Ok(want)
    }

    /// `after` is `before` and the input in it, drawn as `echo`.
    fn judge<'a>(&self, before: &'a Look, after: &Look, echo: Vec<Row<'a>>) -> Result<(), String> {
        let want = self.screen(before, after, self.rows(before, echo)?, false)?;
        judge(after, &want, before.cursor())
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

/// Send the draft and look once the host has it and hoh shows it.
fn send(seat: &mut Seat, fixture: &Fixture, text: &str, before: &Look) -> R<(Look, Sent)> {
    let since = shown_seq(before)?;
    seat.client.deliver(b"\r")?;
    seat.client.wait_draft("")?;
    seat.client.bound_count(1)?;
    fixture.sent(text, 1)?;
    let sent = Sent::of(fixture, &since)?;
    seat.settled(fixture).map(|after| (after, sent))
}

/// The last event `look` shows as followed.
fn shown_seq(look: &Look) -> R<String> {
    let row = look.row("the followed event", |text| text.contains("已跟到 "))?;
    let text = look.text(row);
    let (_, rest) = text.split_once("已跟到 ").ok_or("the followed event")?;
    Ok(rest.chars().take_while(char::is_ascii_digit).collect())
}

/// The rows from `你：` to the receipt are the lines of `text`, each character once and in its place, whatever row it is on.
fn docs_rows(look: &Look, text: &str) -> Result<std::ops::Range<u16>, String> {
    let from = look.row("你：", |text| text.starts_with("你："))?;
    let to = look.row("the receipt", |text| text == RECEIPT)?;
    let all: Vec<String> = format!("你：{text}").lines().map(str::to_owned).collect();
    let whole = the_end_of(&all, &look.texts(from..to))?;
    let short = || format!("the text does not begin at 你：\n{look}");
    whole.then_some(from..to).ok_or_else(short)
}

fn docs() -> R {
    let paragraph = docs_paragraph()?;
    let glyphs = ui_glyphs()?;
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-docs")?;
    // Tall and wide enough for the paragraph and the whole glyph list on one screen.
    seat.resize(100, 200)?;
    let before = seat.settled(&fixture)?;
    let body = format!("{paragraph}\n{}", glyphs.concat());
    seat.key(format!("\x1b[200~{body}\x1b[201~").as_bytes(), &body)?;
    let (after, sent) = send(&mut seat, &fixture, &body, &before)?;
    let check = |look: &Look| -> Result<(), String> {
        let echo = docs_rows(look, &body)?;
        // Which column each of the glyphs has is the corpus's to prove; the pane shows the same rows.
        let echo = echo.map(|y| Row::As(look, y)).collect();
        sent.judge(&before, look, echo)
    };
    check(&after)?;
    let first: String = paragraph.chars().take(1).collect();
    seat.refuses(&after, "\x1b[1;1H|", (&first, "|"), &check)?;
    seat.client.close()
}

fn paste_two_crlf() -> R {
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-paste")?;
    let before = seat.settled(&fixture)?;
    let editor = before.editor();
    seat.client.no_bound_commands()?;
    // CR LF inside a paste joins as LF.
    seat.key(b"\x1b[200~line1\r\nline2\x1b[201~", "line1\nline2")?;
    // The composer has one row and shows the line the cursor is on.
    let pasted = seat.look("the pasted lines", |look| look.composes("> line2", 7))?;
    seat.client.no_bound_commands()?;
    let want = but(&before, editor, pieces("> line2", &[]));
    judge(&pasted, &want, Some((editor, 7)))?;
    let (after, sent) = send(&mut seat, &fixture, "line1\nline2", &before)?;
    // The timeline of today draws a text's lines one behind the other (`canvas::rows` has no row for a line break); that
    // the break is in the text sent is what `Fixture::sent` has asked the host.
    let echo = || vec![words("你：line1line2")];
    let check = |look: &Look| sent.judge(&before, look, echo());
    check(&after)?;
    seat.refuses(&after, "\x1b[1;1H|", ("line2", "line2 line2"), &check)?;
    seat.client.close()
}

fn backspace_wide() -> R {
    let cluster = &picked()?.wide;
    let (glyph, span) = (cluster.text.as_str(), cluster.span);
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-bs")?;
    let empty = seat.settled(&fixture)?;
    empty.lacks(cluster)?;
    let editor = empty.editor();
    let whole = format!("ab{glyph}");
    let typed = seat.edit(&empty, &whole, &whole, 4 + span, cluster)?;
    let deleted = seat.edit(&typed, "\x7f", "ab", 4, cluster)?;
    let want = || but(&typed, editor, pieces("> ab", &[]));
    let left = |look: &Look| judge(look, &want(), Some((editor, 4)));
    left(&deleted)?;
    // What a deletion may leave behind: a blank of two columns where the cluster was, a half of it, another row's cell.
    let half: String = glyph.chars().skip(1).collect();
    for outer in [
        format!("\x1b[{};5H\u{3000}", editor + 1),
        format!("\x1b[{};5H{half}", editor + 1),
        format!("\x1b[{editor};27H{half}"),
    ] {
        seat.refuses(&deleted, &outer, ("> ab", "> ab\u{3000}"), &left)?;
    }
    let cleared = seat.edit(&deleted, "\x03", "", 2, cluster)?;
    let whole = format!("{glyph}ab");
    let typed = seat.edit(&cleared, &whole, &whole, 4 + span, cluster)?;
    // Delete starts from a look in which the cluster stands whole behind the cursor.
    let home = seat.edit(&typed, "\x1b[H", &whole, 2, cluster)?;
    seat.edit(&home, "\x1b[3~", "ab", 2, cluster)?;
    seat.client.close()
}

fn open(fixture: &Fixture, label: &str, rows: u16, cols: u16) -> R<Client> {
    let tap = tap_path(fixture, label);
    let mut client = Client::launch_client(
        &fixture.world,
        &fixture.run,
        label,
        Some(&tap),
        rows,
        cols,
        &[],
    )?;
    client.wait_ready(&fixture.run, rows, cols)?;
    Ok(client)
}

/// Every path has a tap file. tmux fills it with `pipe-pane` before hoh starts. Direct and ssh
/// leave it for the test to fill from the pty after the shell is ready.
fn tap_path(fixture: &Fixture, label: &str) -> PathBuf {
    fixture.world.root().join(format!("{label}.tap"))
}

fn screen_rows(bytes: &[u8], rows: u16, cols: u16) -> R<Vec<String>> {
    let mut parser = vt100::Parser::new(cells_of(rows)?, cells_of(cols)?, 0);
    parser.process(bytes);
    Ok((0..rows)
        .map(|y| {
            (0..cols)
                .map(|x| cell_contents(parser.screen(), y, x))
                .collect::<String>()
        })
        .collect())
}

fn cell_contents(screen: &vt100::Screen, y: u16, x: u16) -> String {
    screen
        .cell(y, x)
        .map(|cell| cell.contents().to_owned())
        .unwrap_or_default()
}

fn joined_rows(rows: &[String]) -> String {
    rows.iter().map(|row| row.trim_end()).collect()
}

fn submit_bytes() -> R {
    let items = picked()?;
    let typed = format!(
        "{}{}{}",
        items.wide.text, items.combining.text, items.fallback.text
    );
    // The typed line is not a copyable block. A `speaker=user` public.message whose input_id is
    // the local exchange is that exchange's row (crates/hoh-client/src/tui/tests.rs:1872). Copy
    // needs an anchored block (crates/hoh-client/src/tui/app/blocks.rs:4248). This scripted team
    // records no public.message (crates/hoh-app/tests/keyboard/mod.rs:112). The host serves an
    // assistant message instead; the typed half below is unchanged.
    let original = format!("{typed}\n{COPY_TAIL}");
    let fixture = Fixture::new()?;
    let block = serve_assistant_block(&fixture, &original)?;
    let mut client = open(&fixture, "s3-submit", ROWS, COLS)?;
    client.send(typed.as_bytes())?;
    assert_eq!(client.draft()?.as_bytes(), typed.as_bytes());
    client.no_bound_commands()?;
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent(&typed, 1)?;
    let copy = prove_copy(&mut client, &fixture, &items, &original, &block)?;
    capture(
        &format!("submit-{}", transport::active_kind().id()),
        &json!({
            "typed": typed,
            "wide": items.wide.text,
            "combining": items.combining.text,
            "fallback": items.fallback.text,
            "copy": copy,
        }),
    );
    client.close()?;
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

fn debug_json(client: &Client) -> R<Value> {
    Ok(serde_json::from_slice(&std::fs::read(&client.draft)?)?)
}

fn debug_block(client: &Client) -> R<String> {
    match debug_json(client)?.get("block").and_then(Value::as_str) {
        Some(id) => Ok(id.to_owned()),
        None => Ok(String::new()),
    }
}

fn screen_text(client: &Client, rows: u16, cols: u16) -> String {
    match screen_rows(&client.pty.output(), rows, cols) {
        Ok(lines) => lines.join("\n"),
        Err(error) => format!("the screen could not be read: {error}"),
    }
}

/// Focus the served block, require its drawn form on the screen, press `y`, and read the export.
fn prove_copy(
    client: &mut Client,
    fixture: &Fixture,
    items: &Picked,
    original: &str,
    block_id: &str,
) -> R<Value> {
    client.send(b"\t")?;
    let end = Instant::now() + WAIT;
    loop {
        let flat = screen_text(client, ROWS, COLS);
        if flat.contains("> 焦点 list") {
            break;
        }
        if Instant::now() >= end {
            return Err(format!("Tab did not focus the list\n{flat}").into());
        }
        client.fence()?;
    }
    let mut focused = false;
    for direction in [b"\x1b[B".as_slice(), b"\x1b[A".as_slice()] {
        for _ in 0..120 {
            let now = debug_block(client)?;
            if now == block_id {
                focused = true;
                break;
            }
            client.send(direction)?;
            let next = debug_block(client)?;
            if next == now && !now.is_empty() {
                break;
            }
        }
        if focused {
            break;
        }
    }
    if !focused {
        return Err(format!(
            "the served block {block_id} is not the list focus\n{}",
            screen_text(client, ROWS, COLS)
        )
        .into());
    }
    let layers = debug_json(client)?["block_layers"].to_string();
    if !layers.contains("expand") {
        client.send(b"\r")?;
    }
    let form = hoh_client::width::fallback(&items.fallback.text);
    let drawn_end = Instant::now() + WAIT;
    loop {
        let rows = screen_rows(&client.pty.output(), ROWS, COLS)?;
        let flat = joined_rows(&rows);
        let raw_left = flat.replace(&form, "");
        if flat.contains(&form)
            && flat.contains(&items.wide.text)
            && flat.contains(&items.combining.text)
            && flat.contains(COPY_TAIL)
            && !raw_left.contains(&items.fallback.text)
        {
            break;
        }
        if Instant::now() >= drawn_end {
            return Err(format!(
                "the served block is not drawn (fallback form {form:?}, tail {COPY_TAIL})\n{}",
                rows.join("\n")
            )
            .into());
        }
        client.fence()?;
    }
    client.send(b"y")?;
    let sha = world::sha256_hex(original.as_bytes());
    // The product publishes by rename onto this name (CR-028 D7). A temporary `.export-*.tmp`
    // is not the proof: reading it mid-write would compare a short file and fail a good copy.
    let path = fixture
        .world
        .project()
        .join(".hoh/exports")
        .join(format!("{sha}.txt"));
    let file_end = Instant::now() + WAIT;
    let bytes = loop {
        let flat = screen_text(client, ROWS, COLS);
        if path.is_file() {
            let got = std::fs::read(&path)?;
            judge_export(original.as_bytes(), Some(&got)).map_err(|e| {
                format!(
                    "{e}\noriginal {}\nexport   {}\n{flat}",
                    hex_bytes(original.as_bytes()),
                    hex_bytes(&got)
                )
            })?;
            if flat.contains("copied to file") && flat.contains(&sha) {
                break got;
            }
        }
        if Instant::now() >= file_end {
            let why = match judge_export(original.as_bytes(), None) {
                Err(error) => error,
                Ok(()) => "the copy was not proven".to_owned(),
            };
            return Err(format!("{why}\n{flat}").into());
        }
        client.fence()?;
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("export file name")?;
    Ok(json!({
        "action": "list.copy",
        "key": "y",
        "block": block_id,
        "bytes": original.len(),
        "sha256": sha,
        "file": name,
        "original_hex": hex_bytes(original.as_bytes()),
        "export_hex": hex_bytes(&bytes),
    }))
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

fn move_resize() -> R {
    let cluster = &picked()?.wide;
    let (glyph, span) = (cluster.text.as_str(), cluster.span);
    let fixture = Fixture::new()?;
    let mut seat = Seat::open(&fixture, "s3-move")?;
    let empty = seat.settled(&fixture)?;
    empty.lacks(cluster)?;
    // The cluster's first and last column before the move and after it: [`holds`] counts them from the row's first.
    let typed = seat.edit(&empty, glyph, glyph, 2 + span, cluster)?;
    let home = seat.edit(&typed, "\x1b[H", glyph, 2, cluster)?;
    let moved = seat.edit(&home, "x", &format!("x{glyph}"), 3, cluster)?;
    seat.edit(&moved, "\x03", "", 2, cluster)?;

    const WIDE: (u16, u16) = (40, 100);
    const NARROW: (u16, u16) = (30, 40);
    let line = format!("{}{glyph}", "a".repeat(60));
    seat.resize(WIDE.0, WIDE.1)?;
    let before = seat.settled(&fixture)?;
    seat.key(format!("\x1b[200~{line}\x1b[201~").as_bytes(), &line)?;
    let (first, sent) = send(&mut seat, &fixture, &line, &before)?;
    let echo = |cols: u16| wrapped(pieces(&format!("你：{line}"), &[cluster]), cols);
    let editor = before.editor();
    let at_first = |look: &Look| {
        let echo = echo(WIDE.1).into_iter().map(Row::Is).collect();
        sent.judge(&before, look, echo)
    };
    at_first(&first)?;

    // Narrower than the line. hoh shows its small frame: a title, the timeline, the composer, a hint.
    seat.resize(NARROW.0, NARROW.1)?;
    let echoed = |text: &str| text.starts_with("你：");
    let narrow = seat.look("the line in two rows", |look| {
        look.composes(">", 2) && look.has(echoed)
    })?;
    let at_narrow = |look: &Look| -> Result<(), String> {
        let last = NARROW.0 - 1;
        // The input's card is cut to the row in the small frame; it is the one row that is.
        let cut = |text: &str| {
            text.strip_suffix('…')
                .is_some_and(|text| text.starts_with("输入 ") && sent.card.starts_with(text))
        };
        let card = look.row("the input's card", cut)?;
        let without = |look: &Look, rows: std::ops::Range<u16>, card: u16| -> Vec<String> {
            rows.filter(|y| *y != card).map(|y| look.text(y)).collect()
        };
        let wide_card = first.row("the input's card", |text| text == sent.card)?;
        let all = without(&first, timeline(&first)?, wide_card);
        the_end_of(&all, &without(look, 1..last - 1, card)).map_err(|e| format!("{e}\n{look}"))?;
        // The rows above the echo are the ones just compared.
        let mut want: Vec<Row> = (0..=last).map(|y| Row::As(look, y)).collect();
        want[0] = words("窗口过小");
        let mut tail: Vec<Row> = echo(NARROW.1).into_iter().map(Row::Is).collect();
        tail.extend([RECEIPT, "> ", "输入 / Ctrl+C退出"].map(words));
        want.splice(want.len() - tail.len().., tail);
        judge(look, &want, Some((last - 1, 2)))
    };
    at_narrow(&narrow)?;

    seat.resize(WIDE.0, WIDE.1)?;
    let again = seat.settled(&fixture)?;
    let at_last = |look: &Look| {
        at_first(look)?;
        let want = but(&first, editor, pieces("> ", &[]));
        judge(look, &want, Some((editor, 2)))
    };
    at_last(&again)?;

    // What a resize may leave behind: a half of the cluster on the row below, where the narrow line ended, or beside it.
    let half: String = glyph.chars().skip(1).collect();
    let looks: [(&Look, &Judge); 3] = [
        (&first, &at_first),
        (&narrow, &at_narrow),
        (&again, &at_last),
    ];
    for (look, judge) in looks {
        let receipt = look.row("the receipt", |text| text == RECEIPT)?;
        for (y, x) in [(receipt + 1, 27), (receipt, 30), (3, 30)] {
            let pane = (RECEIPT, &*format!("{RECEIPT}          {half}"));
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
            seat.look("the menu Ctrl+C opens", |look| {
                look.has(|text| text.contains("脱离"))
            })?;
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
    // The last word has reached both readers before anything is judged.
    let waiting = seat.look("the shell's last word", |look| {
        look.texts(0..ROWS).contains(&SENTINEL_AFTER.to_owned())
    })?;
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
    // The shell's screen is as it was before hoh, but for what was said since.
    let own_line = &[OUTER_BEFORE][usize::from(tmux)..];
    let said = &PANIC[..if panic { PANIC.len() } else { 0 }];
    let lines = [own_line, &[SENTINEL_BEFORE], said, &[SENTINEL_AFTER]].concat();
    let shell = |look: &Look| said_only(look, &lines);
    shell(&waiting)?;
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
    let on = [
        ("the alternate screen", screen.alternate_screen()),
        ("bracketed paste", screen.bracketed_paste()),
        ("the mouse", mouse != vt100::MouseProtocolMode::None),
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
/// What `open_with` takes back before the first of them, once each, whoever set it.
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

/// The modes over the whole session: each is opened once while closed and closed once while open, in the product's order, and
/// nothing else is said of any; at the end the cursor is shown and a terminal that got these bytes has every mode off.
fn modes(bytes: &[u8]) -> Result<(), String> {
    let mut resets = RESET.to_vec();
    let opened = OPENED.iter().map(|mode| (*mode, true));
    let mut due = opened
        .chain(CLOSED.iter().map(|mode| (*mode, false)))
        .peekable();
    let mut open: Vec<u16> = Vec::new();
    let mut cursor = false;
    let name = |(mode, on): (u16, bool)| format!("{mode}{}", if on { 'h' } else { 'l' });
    for (mode, on) in private_modes(bytes)? {
        let next = due.peek().copied();
        if mode == CURSOR {
            cursor = on;
        } else if let (true, false, Some(at)) = (
            next == Some((OPENED[0], true)),
            on,
            resets.iter().position(|reset| *reset == mode),
        ) {
            resets.remove(at);
        } else if next == Some((mode, on)) {
            due.next();
            open.retain(|other| *other != mode);
            if on {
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
        "submit_bytes" => submit_bytes(),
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

/// Permanent negatives: the judge rejects a broken screen, a cut cluster, a scalar deletion and an
/// unclosed bracketed-paste mode. They pass when the judge refuses; they do not open a PTY.
/// A look at a terminal of this size that got `stream`.
#[cfg(test)]
fn shown(rows: u16, cols: u16, stream: &str) -> R<(Eyes, Look)> {
    let mut eyes = Eyes::new(rows, cols)?;
    eyes.feed(stream.as_bytes())?;
    let look = eyes.look(None);
    Ok((eyes, look))
}

#[test]
fn test_015_01_judge_negative_fallback_marker() -> R {
    let (_, good) = shown(4, 40, &format!("你：顶部◇\r\n{RECEIPT}"))?;
    docs_rows(&good, "顶部\n◇")?;
    let (_, look) = shown(4, 40, &format!("你：顶部<U+25C7>\r\n{RECEIPT}"))?;
    let err = docs_rows(&look, "顶部\n◇").expect_err("a fallback marker must be refused");
    assert!(err.contains("due is Some('◇')"), "{err}");
    Ok(())
}

#[test]
fn test_015_01_judge_negative_joined_paragraph() -> R {
    // Short, twice, and with a character of its own that stands on another row (R-108).
    for rows in ["你：顶部", "你：顶部：顶部：项目", "你：顶部：项目\r\n部"] {
        let (_, look) = shown(6, 40, &format!("{rows}\r\n{RECEIPT}"))?;
        let err = docs_rows(&look, "顶部：项目").expect_err("another text must be refused");
        assert!(err.contains("due is") || err.contains("begin"), "{err}");
    }
    let (_, broken) = shown(6, 40, &format!("你：顶部：\r\n项目\r\n{RECEIPT}"))?;
    docs_rows(&broken, "顶部：项目")?;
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
fn test_015_01_judge_negative_unclosed_paste() {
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
fn test_015_01_judge_negative_cut_span() -> R {
    let cluster = picked()?.wide;
    let glyph = &cluster.text;
    let (_, before) = shown(3, 20, "> ")?;
    let want = || but(&before, 0, pieces(&format!("> {glyph}"), &[&cluster]));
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
fn test_015_01_judge_negative_scalar_deletion() -> R {
    // The cluster is the classifier's safe4, not a hand-written span. A deletion that keeps one
    // scalar of it is not the line with the whole cluster gone.
    let cluster = picked()?.wide;
    let (_, before) = shown(3, 20, &format!("> ab{}\r\nrow", cluster.text))?;
    let want = || but(&before, 0, pieces("> ab", &[]));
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

/// A copy is proven only by the export's bytes. No file, or any other bytes, is a failure.
fn judge_export(original: &[u8], exported: Option<&[u8]>) -> Result<(), String> {
    let Some(got) = exported else {
        return Err("no export file; the copy is not proven".into());
    };
    if got != original {
        return Err(format!(
            "export is {} bytes, the original is {} bytes",
            got.len(),
            original.len()
        ));
    }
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
fn test_015_01_judge_negative_copy_unproven() {
    let err = judge_export(b"original", None).expect_err("no export file must be refused");
    assert!(err.contains("export") || err.contains("proven"), "{err}");
    let drawn = judge_export(b"A", Some(b"<U+0041>")).expect_err("drawn text must be refused");
    assert!(drawn.contains("bytes"), "{drawn}");
    assert!(judge_export(b"A", Some(b"A")).is_ok());
}

#[test]
fn test_015_01_judge_negative_nothing_opened() {
    for bytes in [
        &b""[..],
        b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h",
    ] {
        let err = modes(bytes).expect_err("a session that opened nothing must be refused");
        assert!(err.contains("it ends where 1049h is due"), "{err}");
    }
    // Opened twice, out of order, taken back twice before it, a cursor left hidden, sequences hoh does not send.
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
            "1003l where 1049h is due",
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
fn test_015_01_judge_negative_missing_tap() {
    let none = Path::new("t07s3f1-no-tap-file");
    let missing = to_the_end("the pane's tap", || Ok(std::fs::read(none)?)).expect_err("no tap");
    assert!(missing.to_string().contains("tap"), "{missing}");
}

#[test]
fn test_015_01_judge_negative_1003_opened() {
    // 1003 is opened and later closed. Pairing alone must not accept it.
    let opened = "\x1b[?1006h\x1b[?25l\x1b[H";
    let wrong = session(opened, "\x1b[?1006h\x1b[?1003h\x1b[H\x1b[?1003l");
    let err = modes(&wrong).expect_err("1003 opened must be refused");
    assert!(err.contains("1003h where 1006l is due"), "{err}");
}

#[test]
fn test_015_01_judge_negative_empty_stty() {
    let err = judge_stty("", "").expect_err("empty stty -g must be refused");
    assert!(err.contains("stty") || err.contains("empty"), "{err}");
    let blank = judge_stty("  ", "  ").expect_err("blank stty -g must be refused");
    assert!(blank.contains("empty"), "{blank}");
    assert!(judge_stty("500", "500").is_ok());
}

#[test]
fn test_015_01_judge_negative_pane_unread() {
    let err = judge_pane(true, None).expect_err("a tmux path with no pane capture must be refused");
    assert!(err.contains("pane"), "{err}");
    assert!(judge_pane(false, None).is_ok());
    assert!(judge_pane(true, Some(&["row".to_owned()])).is_ok());
}

#[test]
fn test_015_01_judge_negative_sentinel_count() -> R {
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

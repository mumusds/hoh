//! M4-T07 S4b-2 2b-2, S2 (AC-015-01; DC-T07S4B2-STEP2 Amendment 3): every item of the committed corpus drawn by hoh's
//! canvas on each of the four paths and judged by the terminal's own report. Run by `tui_matrix` as
//! `test_015_01_corpus_<path>` in the tui-pty check only.
//!
//! The test writes the list of slots; a debug build of `hoh` started with `HOH_DEBUG_TUI_CORPUS` draws them, a frame of
//! 48 rows at a time, through the product's canvas and backend (`tui/corpus.rs` in hoh-client), asking `CSI 6n` before
//! every `MoveTo` and at the end of a frame. The expected spans are the independent classifier's (`tools/width-oracle`)
//! from the four committed raw tables, computed once per run; nothing here measures a text. Per item:
//! - (a) the bytes hoh sent at the slot are the item's, or its ASCII fallback's, and the ruler's;
//! - (b) three numbers from three places agree: the classifier's span, the columns hoh's canvas claimed for the item, as
//!   hoh wrote them down from the frame it drew, and the terminal's report after it. The ruler alone would show nothing: ratatui-crossterm sends an absolute `MoveTo` after a head of several columns, so a
//!   ruler behind one stands where hoh put it, whatever the terminal did;
//! - (c) the cells show it whole in its span, the ruler behind it and blanks everywhere else: every cell of the outer
//!   terminal (vt100) by its kind ([`Cell`]) and its cursor, and on the tmux paths also every row of the pane
//!   (`capture-pane`, once a frame).
//!
//! What is judged is the state after each frame, as a user sees it (Amendment 8). What a terminal shows on the way there
//! is not: tmux may write a cluster in the wrong place and again in the right one within a frame, and the frame passes.
//! Only a redraw of tmux's whole screen, which would hide how it drew the frame, fails it.
//!
//! On the direct and ssh paths the terminal is this test's vt100 and answers the reports, and the bytes are those that
//! arrived at it. On the tmux paths tmux answers, and the bytes are hoh's own record of what it wrote to the pane.
//!
//! An item whose grapheme the ruler would join is drawn without one inside, found per item ([`Item::of`]).
//! Every wide, verbatim item appears twice in its frame. Its second copy ends at the screen edge. Its ruler is a
//! separate canvas slot at the beginning of the following row, before any interior slot (CR048-001).

use super::transport::{self, Kind, Launched, Slave};
use super::{WAIT, evidence};
use crate::pty::R;
use hoh_width_oracle::{IndependentVerdict, RawCommittedTable, verdict};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const ROWS: u16 = 48;
const COLUMNS: u16 = 180;
/// Where the slots of a row start, never at column 0; each holds the longest fallback (76 columns) and the ruler.
const STARTS: [u16; 2] = [4, 92];
const SLOT: u16 = 80;
const RULER: &str = "|";
/// What the terminal is asked.
const ASK: &str = "\x1b[6n";
/// tmux asks the terminal it is on what it is and, unanswered for five seconds, draws its whole screen once more. That
/// would hide what its own drawing of a frame did, so the first frame waits until it is over.
const UNANSWERED: Duration = Duration::from_secs(6);
/// What tmux's drawing of its whole screen has in every row, and its drawing of a frame of hoh's never.
const REDRAWN: &str = "\x1b[K";
/// Failures printed; the rest are counted.
const SHOWN: usize = 20;
/// A wrapper may still be drawing a frame hoh has finished; a screen nothing came to for this long is what it is.
const QUIET: Duration = Duration::from_secs(1);

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/terminal-width")
}

/// One corpus item and what must be drawn for it.
#[derive(Clone, Debug, PartialEq)]
struct Item {
    /// Upper case hex code points joined by `-`.
    key: String,
    text: String,
    /// The item, or its ASCII fallback.
    shown: String,
    span: u16,
    /// False when the ruler would join the item's grapheme.
    ruler: bool,
}

impl Item {
    fn of(points: &[u32], tables: &[RawCommittedTable]) -> R<Self> {
        let text = points
            .iter()
            .map(|p| char::from_u32(*p).ok_or_else(|| format!("U+{p:04X} is no character")))
            .collect::<Result<String, _>>()?;
        let hex: Vec<String> = points.iter().map(|p| format!("{p:04X}")).collect();
        let (shown, span) = match verdict(points, tables) {
            IndependentVerdict::Rule3Safe(n) | IndependentVerdict::Decision2Eligible(n) => {
                (text.clone(), n)
            }
            // CR-028 section 4, rule 4: `<U+XXXX U+YYYY>`, one column a character.
            IndependentVerdict::Fallback => {
                let ascii = format!("<U+{}>", hex.join(" U+"));
                let span = u16::try_from(ascii.len())?;
                (ascii, span)
            }
        };
        let joined = format!("{text}{RULER}");
        Ok(Item {
            key: hex.join("-"),
            ruler: joined.graphemes(true).next() == Some(text.as_str()),
            text,
            shown,
            span,
        })
    }

    fn needs_edge(&self) -> bool {
        self.span >= 2 && !self.fallback()
    }

    fn fallback(&self) -> bool {
        self.shown != self.text
    }
}

struct Corpus {
    items: Vec<Item>,
    /// The classifier's time over all of them.
    seconds: f64,
}

/// `corpus.json` expanded: every single code point of its ranges, then every sequence.
fn expand(doc: &Value) -> R<Vec<Vec<u32>>> {
    let point =
        |v: &Value| -> R<u32> { Ok(u32::from_str_radix(v.as_str().ok_or("a code point")?, 16)?) };
    let mut out = Vec::new();
    for range in doc["single_code_point_ranges"].as_array().ok_or("ranges")? {
        out.extend((point(&range[0])?..=point(&range[1])?).map(|p| vec![p]));
    }
    for sequence in doc["sequences"].as_array().ok_or("sequences")? {
        let points = sequence["code_points"].as_array().ok_or("code_points")?;
        out.push(points.iter().map(point).collect::<R<_>>()?);
    }
    Ok(out)
}

/// The corpus file's items and every platform's four committed raw tables.
struct Source {
    points: Vec<Vec<u32>>,
    tables: Vec<RawCommittedTable>,
}

fn read_source() -> R<Source> {
    let read = |path: PathBuf| std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()));
    let doc: Value = serde_json::from_slice(&read(fixtures().join("corpus.json"))?)?;
    let points = expand(&doc)?;
    let unique: BTreeSet<&[u32]> = points.iter().map(Vec::as_slice).collect();
    if unique.len() != points.len() || json!(points.len()) != doc["counts"]["items"] {
        return Err(format!(
            "corpus.json: {} items, {} unique, its count {}",
            points.len(),
            unique.len(),
            doc["counts"]["items"]
        )
        .into());
    }
    let manifest: Value = serde_json::from_slice(&read(fixtures().join("manifest.json"))?)?;
    let platforms = manifest["measurements"].as_object().ok_or("platforms")?;
    if !platforms.contains_key(&transport::platform_id()?) {
        return Err("no measurements for this platform".into());
    }
    let mut tables = Vec::new();
    for (platform, entry) in platforms {
        let paths = entry["tables"].as_object().ok_or("path tables")?;
        if paths.len() != hoh_terminal_width::PATHS.len() {
            return Err(format!("{platform}: expected the four path tables").into());
        }
        for path in hoh_terminal_width::PATHS {
            let file = fixtures().join(platform).join(format!("{path}.json"));
            let bytes = read(file)?;
            if entry["tables"][path]["sha256"] != crate::world::sha256_hex(&bytes) {
                return Err(format!("{platform}/{path}: missing table or wrong digest").into());
            }
            tables.push(RawCommittedTable::from_json_bytes(&bytes));
        }
    }
    Ok(Source { points, tables })
}

pub(super) fn classify(text: &str) -> R<IndependentVerdict> {
    let points: Vec<_> = text.chars().map(u32::from).collect();
    Ok(verdict(&points, &source()?.tables))
}

fn source() -> R<&'static Source> {
    static SOURCE: OnceLock<Result<Source, String>> = OnceLock::new();
    SOURCE
        .get_or_init(|| read_source().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| e.as_str().into())
}

fn build() -> R<Corpus> {
    let Source { points, tables } = source()?;
    let started = Instant::now();
    let threads = std::thread::available_parallelism()?.get();
    let part = points.len().div_ceil(threads);
    let items = std::thread::scope(|scope| {
        let workers: Vec<_> = points
            .chunks(part)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|p| Item::of(p, tables).map_err(|e| e.to_string()))
                        .collect::<Result<Vec<_>, _>>()
                })
            })
            .collect();
        let mut items = Vec::with_capacity(points.len());
        for worker in workers {
            items.extend(worker.join().map_err(|_| "the classifier panicked")??);
        }
        Ok::<_, String>(items)
    })?;
    Ok(Corpus {
        items,
        seconds: started.elapsed().as_secs_f64(),
    })
}

/// Every item, classified once per run.
fn corpus() -> R<&'static Corpus> {
    static CORPUS: OnceLock<Result<Corpus, String>> = OnceLock::new();
    CORPUS
        .get_or_init(|| build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| e.as_str().into())
}

/// An item and the slot it must be seen in.
#[derive(Clone, Debug)]
struct Placed {
    row: u16,
    column: u16,
    item: Item,
}

impl Placed {
    fn edge(&self) -> bool {
        self.column + self.item.span == COLUMNS
    }

    fn inside(&self) -> bool {
        STARTS.contains(&self.column)
    }

    fn width(&self) -> u16 {
        if self.inside() { SLOT } else { self.item.span }
    }

    fn contains(&self, row: u16, column: u16) -> bool {
        row == self.row && (self.column..self.column + self.width()).contains(&column)
    }
}

/// What hoh is told to draw: a slot, code points and whether the ruler follows.
#[derive(Clone, Debug)]
struct Slot {
    row: u16,
    column: u16,
    width: u16,
    key: String,
    ruler: bool,
}

impl Slot {
    fn of(placed: &Placed) -> Self {
        Slot {
            row: placed.row,
            column: placed.column,
            width: placed.width(),
            key: if placed.column == 0 {
                "007C".into()
            } else {
                placed.item.key.clone()
            },
            ruler: placed.item.ruler,
        }
    }
}

fn place(items: &[Item]) -> Vec<Vec<Placed>> {
    items
        .chunks(usize::from(ROWS) * STARTS.len())
        .map(|frame| {
            let at = (0..ROWS).flat_map(|row| STARTS.map(|column| (row, column)));
            at.zip(frame)
                .map(|((row, column), item)| Placed {
                    row,
                    column,
                    item: item.clone(),
                })
                .collect()
        })
        .collect()
}

/// Keep the ordinary pair of interior slots for narrow items and fallbacks. For a wide item the second slot
/// instead ends at C. Its ruler gets the first column of the next row to itself, including on the last row.
fn with_edges(items: &[Item]) -> Vec<Vec<Placed>> {
    let (wide, ordinary): (Vec<_>, _) = items.iter().cloned().partition(Item::needs_edge);
    let mut frames = place(&ordinary);
    for chunk in wide.chunks(usize::from(ROWS - 1)) {
        let mut frame = Vec::with_capacity(chunk.len() * 3);
        for (row, item) in (0..).zip(chunk) {
            frame.push(Placed {
                row,
                column: STARTS[0],
                item: item.clone(),
            });
            frame.push(Placed {
                row,
                column: COLUMNS - item.span,
                item: Item {
                    ruler: false,
                    ..item.clone()
                },
            });
            frame.push(Placed {
                row: row + 1,
                column: 0,
                item: Item {
                    key: item.key.clone(),
                    text: RULER.into(),
                    shown: RULER.into(),
                    span: 1,
                    ruler: false,
                },
            });
        }
        frames.push(frame);
    }
    frames
}

/// The list hoh reads: `frame row column width key ruler` a line.
fn list<'a>(frames: impl Iterator<Item = &'a [Slot]>) -> R<String> {
    let mut out = String::new();
    for (n, frame) in frames.enumerate() {
        for slot in frame {
            let Slot {
                row,
                column,
                width,
                key,
                ruler,
            } = slot;
            writeln!(out, "{n} {row} {column} {width} {key} {}", u8::from(*ruler))?;
        }
    }
    Ok(out)
}

/// A fault of the terminal itself, for the negative cases.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    /// Its answer while the cursor is at `at`: none, one column further, or given twice.
    Silent {
        at: (u16, u16),
    },
    OneMore {
        at: (u16, u16),
    },
    Twice {
        at: (u16, u16),
    },
    /// The frame's question `missing` is not answered and `doubled` twice: as many answers as questions.
    Swapped {
        missing: usize,
        doubled: usize,
    },
    /// hoh's canvas one column further behind the first head of the slot at `at`, its bytes and the terminal right.
    Claimed {
        at: (u16, u16),
    },
    /// Answers nobody can read, and one nobody asked for after the frame's own.
    Garbled,
    Late,
    /// In hoh's record of its bytes: another item of as many columns, a letter among the blanks. In the terminal's: a byte.
    Sent,
    Blanked,
    Received,
    /// In hoh's record: the ruler in one run with the wide item before it, and no answer between the two.
    Joined {
        at: (u16, u16),
    },
    /// With every answer right: the cell at `at` empty on the outer screen; `cell` there in the judge's copy, as vt100
    /// never lets one half of a wide cell stand; its cursor one further.
    Cell {
        at: (u16, u16),
    },
    Copy {
        at: (u16, u16),
        cell: Cell<'static>,
    },
    Cursor,
    /// With every answer right: the last cell of a row in the pane lost; the row's second slot one column to the side;
    /// a letter instead of a blank.
    Pane {
        row: u16,
    },
    Beside {
        row: u16,
        right: bool,
    },
    Stray {
        at: (u16, u16),
    },
    /// A tmux that draws its whole screen during the frame.
    Redrawn,
}

impl Fault {
    /// What a finding says that comes from the one comparison this fault is for.
    fn said(self) -> &'static str {
        match self {
            Fault::Silent { .. } | Fault::Twice { .. } => "the first that does not fit",
            Fault::OneMore { .. } | Fault::Swapped { .. } => "the terminal reports",
            Fault::Garbled => "not a report",
            Fault::Claimed { .. } => "hoh's canvas",
            Fault::Late => "more than the reports asked for",
            Fault::Sent | Fault::Joined { .. } => "hoh sent",
            Fault::Blanked => "hoh blanked the frame with",
            Fault::Received => "the terminal received other bytes",
            Fault::Cell { .. } | Fault::Copy { .. } => "the outer terminal's cells",
            Fault::Cursor => "the outer cursor",
            Fault::Pane { .. } | Fault::Beside { .. } | Fault::Stray { .. } => "the pane's row",
            Fault::Redrawn => "drew its whole screen",
        }
    }
}

/// The outer terminal's answers to `CSI 6n`, waiting to be sent.
#[derive(Default)]
struct Answers {
    replies: Vec<u8>,
    fault: Option<Fault>,
    /// The questions of this frame so far.
    asked: usize,
}

impl vt100::Callbacks for Answers {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i1.is_some() || i2.is_some() || c != 'n' || params != [&[6][..]] {
            return;
        }
        let (row, column) = screen.cursor_position();
        let here = Some((row, column));
        let (mut times, mut said) = (1, column + 1);
        match self.fault {
            Some(Fault::Silent { at }) if Some(at) == here => times = 0,
            Some(Fault::Twice { at }) if Some(at) == here => times = 2,
            Some(Fault::OneMore { at }) if Some(at) == here => said += 1,
            Some(Fault::Swapped { missing, .. }) if missing == self.asked => times = 0,
            Some(Fault::Swapped { doubled, .. }) if doubled == self.asked => times = 2,
            _ => {}
        }
        self.asked += 1;
        let swapped = matches!(self.fault, Some(Fault::Swapped { .. }));
        if !swapped && (times != 1 || said != column + 1) {
            self.fault = None;
        }
        for _ in 0..times {
            self.replies
                .extend_from_slice(format!("\x1b[{};{said}R", row + 1).as_bytes());
        }
    }
}

/// On tmux paths it is the pane that answers hoh. Watch the outer cursor as the bytes arrive too, before
/// tmux can move it away. A prefix at column C is insufficient: all the cluster's cells must already be there.
struct AtEdge {
    column: u16,
    text: String,
    pending: bool,
    ruled: bool,
}

impl AtEdge {
    fn whole(&self, screen: &vt100::Screen, row: u16) -> bool {
        let mut rest = self.text.as_str();
        let mut x = self.column;
        while x < COLUMNS {
            let (text, span) = match Cell::at(screen, row, x) {
                Cell::One(text) => (text, 1),
                Cell::Wide(text)
                    if x + 1 < COLUMNS && Cell::at(screen, row, x + 1) == Cell::Rest =>
                {
                    (text, 2)
                }
                _ => return false,
            };
            let Some(tail) = rest.strip_prefix(text) else {
                return false;
            };
            rest = tail;
            x += span;
        }
        rest.is_empty()
    }
}

/// The outer terminal: a PTY whose master this test reads itself, frame by frame, into a vt100 that answers.
struct Wire {
    master: std::fs::File,
    slave: OwnedFd,
    parser: vt100::Parser<Answers>,
    edges: Vec<AtEdge>,
    /// Bytes read since the last step, on the paths where hoh's own bytes arrive here.
    received: Vec<u8>,
}

impl Slave for Wire {
    fn stdio(&self) -> R<Stdio> {
        Ok(Stdio::from(self.slave.try_clone()?))
    }
}

impl Wire {
    fn new(columns: u16) -> R<Self> {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        let name = ptsname(&master, Vec::new())?;
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
        let slave = rustix::fs::open(name.as_c_str(), flags, Mode::empty())?;
        let size = rustix::termios::Winsize {
            ws_row: ROWS,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        rustix::termios::tcsetwinsize(&slave, size)?;
        let cells = |n: u16| std::num::NonZeroU16::new(n).ok_or("a terminal has a size");
        Ok(Wire {
            master: std::fs::File::from(master),
            slave,
            parser: vt100::Parser::new_with_callbacks(
                cells(ROWS)?,
                cells(columns)?,
                0,
                Answers::default(),
            ),
            received: Vec::new(),
            edges: Vec::new(),
        })
    }

    /// Read what comes within `limit`, show it and answer; whether anything came.
    fn pump(&mut self, limit: Duration) -> R<bool> {
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: limit.subsec_nanos().into(),
        };
        if poll(&mut [PollFd::new(&self.master, PollFlags::IN)], Some(&tick))? == 0 {
            return Ok(false);
        }
        let mut chunk = [0u8; 16384];
        let n = self.master.read(&mut chunk)?;
        if self.edges.is_empty() {
            self.parser.process(&chunk[..n]);
        } else {
            // A wide cluster ends in UTF-8, the mark in ASCII. Splitting here also works across read boundaries.
            for part in chunk[..n].split_inclusive(|b| b & 0xc0 == 0x80 || *b == b'|') {
                self.parser.process(part);
                let screen = self.parser.screen();
                let (row, column) = screen.cursor_position();
                if column == COLUMNS
                    && part.last().is_some_and(|b| b & 0xc0 == 0x80)
                    && let Some(edge) = self.edges.get_mut(usize::from(row))
                    && edge.whole(screen, row)
                    && matches!(Cell::at(screen, row + 1, 0), Cell::Never | Cell::One(" "))
                {
                    edge.pending = true;
                }
                if column == 1
                    && row > 0
                    && part.ends_with(b"|")
                    && let Some(edge) = self.edges.get_mut(usize::from(row - 1))
                {
                    edge.ruled = edge.pending
                        && edge.whole(screen, row - 1)
                        && Cell::at(screen, row, 0) == Cell::One(RULER);
                }
            }
        }
        self.received.extend_from_slice(&chunk[..n]);
        let replies = std::mem::take(&mut self.parser.callbacks_mut().replies);
        self.master.write_all(&replies)?;
        Ok(n > 0)
    }

    fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
}

/// What hoh's canvas claimed for one slot: its row and column, then each head with its columns, as hoh wrote them down
/// from the frame it had just drawn.
type Claim = (u16, u16, Vec<(String, u16)>);

/// What hoh wrote down of one frame: what it sent to blank the frame before, then the frame, what its canvas claimed for
/// each slot, and what it read back.
#[derive(Debug, Default)]
pub(super) struct Record {
    pub(super) clear: String,
    pub(super) items: String,
    heads: Vec<Claim>,
    pub(super) reports: String,
}

/// hoh drawing a list on the active path.
pub(super) struct Session {
    launched: Launched,
    wire: Wire,
    columns: u16,
    kind: Kind,
    frames: PathBuf,
    /// How much of `frames` was read, and what is not a whole line yet.
    file: Option<std::fs::File>,
    pending: Vec<u8>,
    /// hoh's `VmHWM`, looked at after each frame.
    peak_kib: u64,
    /// Last: the processes above end before their directory goes.
    _dir: tempfile::TempDir,
}

impl Session {
    pub(super) fn open(list: &str, columns: u16) -> R<Self> {
        Self::open_with_tables(list, columns, None)
    }

    fn open_with_tables(list: &str, columns: u16, tables: Option<&Value>) -> R<Self> {
        let dir = tempfile::Builder::new().prefix("m4t07-s4b-").tempdir()?;
        let root = std::fs::canonicalize(dir.path())?;
        let (work, project) = (root.join("corpus"), root.join("p"));
        std::fs::create_dir_all(&work)?;
        std::fs::create_dir_all(project.join(".hoh"))?;
        // No other entry of hoh gets past this file (exit 78), so nothing here can look for or start a host.
        std::fs::write(project.join(".hoh/config.toml"), "not a configuration\n")?;
        std::fs::write(work.join("slots"), list)?;
        if let Some(sets) = tables {
            std::fs::write(work.join("tables.json"), serde_json::to_vec(sets)?)?;
        }
        let wire = Wire::new(columns)?;
        let env = [(
            "HOH_DEBUG_TUI_CORPUS".to_owned(),
            work.display().to_string(),
        )];
        let launched = transport::launch_alone(&wire, &root, &project, &env)?;
        let mut session = Session {
            launched,
            wire,
            columns,
            kind: transport::active_kind(),
            frames: work.join("frames"),
            file: None,
            pending: Vec::new(),
            peak_kib: 0,
            _dir: dir,
        };
        let line = session.next_line()?;
        if line != json!({"ready": true}) {
            return Err(format!("hoh is not ready: {line}").into());
        }
        let ready = Instant::now();
        while session.kind.tmux() && ready.elapsed() < UNANSWERED {
            session.wire.pump(Duration::from_millis(20))?;
        }
        session.step()?;
        Ok(session)
    }

    /// How many rows tmux drew in a redraw of its whole screen since the last step.
    fn redrawn(&self) -> usize {
        let got = String::from_utf8_lossy(&self.wire.received);
        got.matches(REDRAWN).count()
    }

    /// hoh's next line, the terminal served meanwhile.
    fn next_line(&mut self) -> R<Value> {
        let end = Instant::now() + WAIT;
        loop {
            if self.file.is_none() {
                self.file = std::fs::File::open(&self.frames).ok();
            }
            if let Some(file) = &mut self.file {
                file.read_to_end(&mut self.pending)?;
            }
            if let Some(at) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=at).collect();
                return Ok(serde_json::from_slice(&line)?);
            }
            let served = self.wire.pump(Duration::from_millis(1));
            let ended = self.launched.child.0.try_wait()?;
            if ended.is_some() || Instant::now() >= end {
                let screen = self.wire.screen().contents();
                return Err(format!(
                    "hoh drew no frame (its exit: {ended:?}, the terminal: {served:?}); the screen:\n{}",
                    screen.trim_end()
                )
                .into());
            }
            // A closed terminal is an ended program; the exit status above says which.
            if served.is_err() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Frame `n`, and what hoh read after the reports of the frame before.
    pub(super) fn frame(&mut self, n: usize) -> R<(Record, String)> {
        let mut line = self.next_line()?;
        let text = |name: &str| -> R<String> {
            Ok(line[name]
                .as_str()
                .ok_or_else(|| format!("no {name}: {line}"))?
                .to_owned())
        };
        let columns = self.columns;
        if line["frame"] != json!(n) || line["size"] != json!([columns, ROWS]) {
            return Err(format!(
                "frame {n} of {columns}x{ROWS} expected, hoh drew frame {} of {}",
                line["frame"], line["size"]
            )
            .into());
        }
        let late = text("late")?;
        let record = Record {
            clear: text("clear")?,
            items: text("items")?,
            reports: text("reports")?,
            heads: serde_json::from_value(line["heads"].take())?,
        };
        Ok((record, late))
    }

    /// Everything of the frame was seen: hoh may draw the next one. Whatever hoh reads before this key is a report.
    pub(super) fn step(&mut self) -> R {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.launched.app_pid));
        let peak = status.unwrap_or_default().lines().find_map(|l| {
            let kib = l.strip_prefix("VmHWM:")?.trim().strip_suffix(" kB")?;
            kib.parse().ok()
        });
        self.peak_kib = self.peak_kib.max(peak.unwrap_or(0));
        self.wire.received.clear();
        self.wire.master.write_all(b"\n")?;
        Ok(())
    }

    /// The pane's rows, trailing blanks kept; `None` only where there is no tmux.
    fn pane(&self) -> R<Option<Vec<String>>> {
        if !self.kind.tmux() {
            return Ok(None);
        }
        let sup = self.launched.supervision.as_ref();
        let sup = sup.ok_or("a tmux path without its tmux")?;
        let rows = sup.tmux(&["capture-pane", "-p", "-N", "-t", "s3b:0.0"])?;
        let rows = rows.ok_or("tmux printed no pane")?;
        Ok(Some(rows.lines().map(str::to_owned).collect()))
    }

    /// After a finding: tmux does not know what the outer terminal shows wrong and would leave it there, in the slots of
    /// the frames to come. It draws its whole screen again, so that every finding is its own item's.
    fn repair(&mut self) -> R {
        let Some(sup) = self
            .launched
            .supervision
            .as_ref()
            .filter(|_| self.kind.tmux())
        else {
            return Ok(());
        };
        sup.tmux(&["refresh-client"])?;
        // All of it, or the rest would come to the next frame.
        let want = self.redrawn() + usize::from(ROWS);
        let end = Instant::now() + WAIT;
        while self.redrawn() < want {
            if Instant::now() >= end {
                return Err("tmux did not draw its screen again".into());
            }
            self.wire.pump(Duration::from_millis(1))?;
        }
        Ok(())
    }

    /// The end: what came after the last frame's reports, and hoh's exit.
    pub(super) fn close(mut self) -> R<String> {
        let line = self.next_line()?;
        let late = line["late"].as_str().ok_or("no late")?.to_owned();
        if line["end"] != json!(true) {
            return Err(format!("hoh drew more than the list: {line}").into());
        }
        // The terminal is served until hoh has left it.
        let end = Instant::now() + WAIT;
        let status = loop {
            let _ = self.wire.pump(Duration::from_millis(5));
            if let Some(status) = self.launched.child.0.try_wait()? {
                break status;
            }
            if Instant::now() >= end {
                return Err("hoh did not leave after the last frame".into());
            }
        };
        let code = match &self.launched.status_file {
            Some(file) => std::fs::read_to_string(file)?,
            None => status.code().map_or("none".into(), |c| c.to_string()),
        };
        if code != "0" {
            return Err(format!("hoh's exit status: {code}").into());
        }
        Ok(late)
    }
}

/// One `MoveTo` and the text after it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run {
    pub(super) row: u16,
    pub(super) column: u16,
    pub(super) text: String,
}

/// The runs of what hoh sent for one draw. It asks before each `MoveTo` and at the end, and nowhere else; colours and the
/// hidden cursor are the only other sequences.
pub(super) fn runs(sent: &str) -> Result<Vec<Run>, String> {
    let pieces: Vec<&str> = sent.split(ASK).collect();
    let [first, middle @ .., last] = &pieces[..] else {
        return Err(format!("hoh asked nothing in {sent:?}"));
    };
    if !plain(first)?.is_empty() || !last.is_empty() {
        return Err(format!("text outside every run in {sent:?}"));
    }
    middle
        .iter()
        .map(|piece| {
            let at = piece
                .strip_prefix("\x1b[")
                .and_then(|p| p.split_once('H'))
                .and_then(|(at, text)| {
                    let (row, column) = at.split_once(';')?;
                    Some((row.parse::<u16>().ok()?, column.parse::<u16>().ok()?, text))
                });
            match at {
                Some((row @ 1.., column @ 1.., text)) => Ok(Run {
                    row: row - 1,
                    column: column - 1,
                    text: plain(text)?,
                }),
                _ => Err(format!("no MoveTo after a question: {piece:?}")),
            }
        })
        .collect()
}

/// `text` without colours, attributes and the cursor's visibility; any other sequence is an error.
fn plain(text: &str) -> Result<String, String> {
    let mut parts = text.split('\x1b');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(0);
        let (sequence, rest) = part.split_at((end + 1).min(part.len()));
        let known = sequence == "[?25l"
            || sequence
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix('m'))
                .is_some_and(|s| s.chars().all(|c| c.is_ascii_digit() || c == ';'));
        if !known {
            return Err(format!("an unexpected sequence {sequence:?} in {text:?}"));
        }
        out.push_str(rest);
    }
    Ok(out)
}

/// The answers to `CSI 6n`, `(row, column)` from zero.
pub(super) fn reports(read: &str) -> Result<Vec<(u16, u16)>, String> {
    let mut out = Vec::new();
    for piece in read.split_inclusive('R') {
        let at = piece
            .strip_prefix("\x1b[")
            .and_then(|p| p.strip_suffix('R'))
            .and_then(|p| p.split_once(';'))
            .and_then(|(row, column)| {
                Some((row.parse::<u16>().ok()?, column.parse::<u16>().ok()?))
            });
        match at {
            Some((row @ 1.., column @ 1..)) => out.push((row - 1, column - 1)),
            _ => return Err(format!("not a report: {piece:?}")),
        }
    }
    Ok(out)
}

/// One item (or, with no key, one frame) that is not as it must be.
#[derive(Debug)]
struct Finding {
    key: Option<String>,
    what: String,
}

/// Whose a finding without a key is.
const FRAME: &str = "(the frame)";

impl Finding {
    fn of(&self) -> &str {
        self.key.as_deref().unwrap_or(FRAME)
    }
}

/// What one column of the outer terminal holds. A written blank and a cell nothing was written to look the same and are
/// not, and neither is the second half of a wide cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Cell<'a> {
    Never,
    /// Text of one column, a written blank too.
    One(&'a str),
    /// Text of two columns, and the second of them.
    Wide(&'a str),
    Rest,
}

impl<'a> Cell<'a> {
    pub(super) fn at(screen: &'a vt100::Screen, row: u16, column: u16) -> Self {
        match screen.cell(row, column) {
            Some(cell) if cell.is_wide_continuation() => Cell::Rest,
            Some(cell) if cell.is_wide() => Cell::Wide(cell.contents()),
            Some(cell) if cell.has_contents() => Cell::One(cell.contents()),
            _ => Cell::Never,
        }
    }
}

/// The outer terminal after a frame, its cells row by row.
struct Outer<'a> {
    screen: &'a vt100::Screen,
    cells: Vec<Cell<'a>>,
}

impl<'a> Outer<'a> {
    fn of(screen: &'a vt100::Screen) -> Self {
        let at = (0..ROWS).flat_map(|row| (0..COLUMNS).map(move |column| (row, column)));
        let cells = at
            .map(|(row, column)| Cell::at(screen, row, column))
            .collect();
        Outer { screen, cells }
    }

    fn row(&self, row: u16) -> &[Cell<'a>] {
        &self.cells[usize::from(row) * usize::from(COLUMNS)..][..usize::from(COLUMNS)]
    }
}

/// What the frames before left behind.
struct Before {
    /// Where the cursor stayed.
    cursor: (u16, u16),
    /// The cells hoh wrote a blank to since it entered the screen, row by row, by its own bytes. Every other cell holds
    /// an item or nothing.
    blanked: Vec<bool>,
}

impl Before {
    /// Before the first frame: the terminal is new, nothing is written to it before hoh, and what hoh sends to enter the
    /// screen moves no cursor.
    fn first() -> Self {
        Before {
            cursor: (0, 0),
            blanked: vec![false; usize::from(ROWS) * usize::from(COLUMNS)],
        }
    }

    /// With the blanks hoh sent over the frame before.
    fn blank(&mut self, clear: &str) {
        for run in runs(clear).unwrap_or_default() {
            let at = usize::from(run.row) * usize::from(COLUMNS) + usize::from(run.column);
            let cells = self.blanked.iter_mut().skip(at);
            cells.take(run.text.len()).for_each(|cell| *cell = true);
        }
    }
}

struct Seen<'a> {
    record: &'a Record,
    before: &'a Before,
    outer: &'a Outer<'a>,
    pane: Option<&'a [String]>,
    edges: &'a [AtEdge],
}

/// The columns of a row whose blanks are the slot's at `column`.
fn around(column: u16) -> std::ops::Range<u16> {
    if column == 0 {
        0..1
    } else if column < STARTS[1] {
        1..STARTS[1]
    } else {
        STARTS[1]..COLUMNS
    }
}

/// The first of `columns` that does not hold the blank it must: one hoh wrote, or none.
fn stray(seen: &Seen, row: u16, mut columns: impl Iterator<Item = u16>) -> Option<u16> {
    let blanked = &seen.before.blanked[usize::from(row) * usize::from(COLUMNS)..];
    let cells = seen.outer.row(row);
    columns.find(|x| {
        let x = usize::from(*x);
        let blank = if blanked[x] {
            Cell::One(" ")
        } else {
            Cell::Never
        };
        cells[x] != blank
    })
}

/// The heads hoh's canvas put into the slot, each with the columns it claimed.
fn heads<'a>(claims: &'a [Claim], placed: &Placed) -> Vec<(&'a str, u16)> {
    let here = |claim: &&Claim| placed.contains(claim.0, claim.1);
    let heads = claims.iter().filter(here).flat_map(|claim| &claim.2);
    heads.map(|(text, n)| (text.as_str(), *n)).collect()
}

/// Whether those are the item, as one head or for a fallback one a character, in the item's columns, and the ruler in one.
fn claim_problem(heads: &[(&str, u16)], item: &Item) -> Option<String> {
    let own = heads.len().saturating_sub(item.ruler.into());
    let (own, ruler) = heads.split_at(own);
    let texts: Vec<&str> = if item.fallback() {
        item.shown.split_inclusive(|_| true).collect()
    } else {
        vec![&item.shown]
    };
    let columns: u16 = own.iter().map(|(_, n)| n).sum();
    let holds = own.iter().map(|(text, _)| *text).eq(texts)
        && columns == item.span
        && (!item.ruler || *ruler == [(RULER, 1)]);
    (!holds).then(|| format!("hoh's canvas claimed {columns} columns: {heads:?}"))
}

/// The slot's cells on the outer terminal: blank before it, the item whole in its span, the ruler, blank after it. Whole
/// is one text of the item's columns, a wide one with its second half behind it, or for a cluster vt100 spreads several
/// such texts, and no column of the span without one.
fn outer_problem(seen: &Seen, placed: &Placed) -> Option<String> {
    let Placed { row, column, item } = placed;
    let cells = seen.outer.row(*row);
    let cell = |x: u16| cells[usize::from(x)];
    let end = column + item.span;
    let after = end + u16::from(item.ruler);
    let (mut x, mut held) = (*column, String::new());
    while x < end {
        let (text, columns) = match cell(x) {
            Cell::One(text) => (text, 1),
            Cell::Wide(text) if x + 1 < end && cell(x + 1) == Cell::Rest => (text, 2),
            _ => break,
        };
        held.push_str(text);
        x += columns;
    }
    let whole = x == end && held == item.shown;
    let ruler = !item.ruler || cell(end) == Cell::One(RULER);
    let blanks = around(*column).filter(|x| !(*column..after).contains(x));
    let stray = stray(seen, *row, blanks);
    (!whole || !ruler || stray.is_some()).then(|| {
        let cells = &cells[usize::from(*column)..usize::from((after + 2).min(COLUMNS))];
        format!("the outer terminal's cells from column {column}: {cells:?}, a stray at {stray:?}")
    })
}

/// Every row of the pane, filled up to its width, against the text of all its columns: blanks, each item in the slot's
/// columns by its span, the ruler. A row is the text of its cells, a wide one once, so an item in another place, or of
/// another span, has another number of blanks around it. Each problem is that of the slots whose text is not where it
/// belongs; if all are, of the slot the wrong blank is behind; in a row without a slot, the frame's.
fn pane_problems(pane: &[String], frame: &[Placed]) -> Vec<(Option<usize>, String)> {
    let mut out = Vec::new();
    for row in 0..ROWS {
        let (mut want, mut used, mut texts) = (String::new(), 0, Vec::new());
        let blanks = |n: u16| " ".repeat(n.into());
        for (i, placed) in frame.iter().enumerate().filter(|(_, p)| p.row == row) {
            let Placed { column, item, .. } = placed;
            want += &blanks(column - used);
            let start = want.chars().count();
            want += &item.shown;
            want += if item.ruler { RULER } else { "" };
            texts.push((i, start..want.chars().count()));
            used = column + item.span + u16::from(item.ruler);
        }
        want += &blanks(COLUMNS - used);
        let Some(got) = pane.get(usize::from(row)) else {
            out.push((None, format!("the pane's row {row} is missing")));
            continue;
        };
        let missing = want.chars().count().saturating_sub(got.chars().count());
        if want.strip_suffix(&blanks(missing as u16)) == Some(got) {
            continue;
        }
        let what = format!("the pane's row {row}: {got:?}");
        let (want, got): (Vec<char>, Vec<char>) = (want.chars().collect(), got.chars().collect());
        let moved = |(_, at): &&(usize, std::ops::Range<usize>)| {
            got.get(at.clone()) != want.get(at.clone())
        };
        let mut whose: Vec<Option<usize>> = texts.iter().filter(moved).map(|t| Some(t.0)).collect();
        if whose.is_empty() {
            let differs = want.iter().zip(&got).take_while(|(a, b)| a == b).count();
            let behind = texts.iter().rev().find(|(_, at)| at.start <= differs);
            whose.push(behind.or(texts.first()).map(|t| t.0));
        }
        out.extend(whose.into_iter().map(|slot| (slot, what.clone())));
    }
    out
}

/// Where the cursor must be when a question is answered, if that is known, and in whose slot that is.
type Due = (Option<(u16, u16)>, Option<usize>);

/// What was found of a frame, whether every item of it could be judged, and where the cursor stayed.
struct Judged {
    findings: Vec<Finding>,
    whole: bool,
    cursor: (u16, u16),
}

/// Every slot of `frame` on every layer; at most one finding an item. Without a finding every item of it is as it must be.
fn judge(frame: &[Placed], seen: &Seen) -> Judged {
    let broken = |what: String| vec![Finding { key: None, what }];
    let outer_cursor = seen.outer.screen.cursor_position();
    let (clear, items, answers) = match (
        runs(&seen.record.clear),
        runs(&seen.record.items),
        reports(&seen.record.reports),
    ) {
        (Ok(clear), Ok(items), Ok(answers)) => (clear, items, answers),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            return Judged {
                findings: broken(e),
                whole: false,
                cursor: outer_cursor,
            };
        }
    };
    // Index this frame once. Both the output runs and the canvas claims may be split within a slot.
    let mut slots = [[None; 3]; ROWS as usize];
    let region = |x| usize::from(x != 0) + usize::from(x >= STARTS[1]);
    for (i, p) in frame.iter().enumerate() {
        let old = slots[usize::from(p.row)][region(p.column)].replace(i);
        assert!(old.is_none(), "overlapping slots at {p:?}");
    }
    let slot_at = |row: u16, col| {
        slots.get(usize::from(row))?[region(col)].filter(|i| frame[*i].contains(row, col))
    };
    let slot_of = |run: &Run| slot_at(run.row, run.column);
    // The first question comes before any text: the cursor is where the frame before left it. Blanks are one column each.
    let mut due: Vec<Due> = vec![(Some(seen.before.cursor), None)];
    let after = |run: &Run, columns: usize| (run.row, run.column + columns as u16);
    for run in &clear {
        due.push((Some(after(run, run.text.len())), slot_of(run)));
    }
    // There is no text between the last question of the blanking and the first of the items: of these two, one answer missing
    // and the other given twice are the same bytes as each given once.
    due.push((due[due.len() - 1].0, None));
    // Assign each run once. In a packed frame, searching every slot again for every item would be cubic.
    let mut by_slot = vec![Vec::new(); frame.len()];
    let mut findings = Vec::new();
    let mut claims = vec![Vec::new(); frame.len()];
    for (y, x, heads) in &seen.record.heads {
        if let Some(i) = slot_at(*y, *x) {
            claims[i].extend(heads.iter().map(|(text, n)| (text.as_str(), *n)));
        } else {
            findings.extend(broken(format!(
                "canvas claim outside every slot at ({y}, {x})"
            )));
        }
    }
    for (j, run) in items.iter().enumerate() {
        let slot = slot_of(run);
        if let Some(i) = slot {
            by_slot[i].push(run);
            if frame[i].edge()
                && !items
                    .get(j + 1)
                    .is_some_and(|r| r.row == run.row + 1 && r.column == 0 && r.text == RULER)
            {
                findings.extend(broken(format!(
                    "no separate ruler immediately after {run:?}"
                )));
            }
        } else {
            findings.extend(broken(format!("hoh drew outside every slot: {run:?}")));
        }
        let columns = slot.and_then(|i| {
            let Placed { column, item, .. } = &frame[i];
            let span = usize::from(item.span);
            match run.text.strip_prefix(item.shown.as_str()) {
                Some("") if run.column == *column => Some(span),
                Some(RULER) if run.column == *column => Some(span + 1),
                _ if run.text == RULER => Some(1),
                _ => None,
            }
        });
        due.push((columns.map(|n| after(run, n)), slot));
    }
    let mut problems: Vec<Vec<String>> = vec![Vec::new(); frame.len()];
    let counted = answers.len() == due.len();
    let wrong = due
        .iter()
        .enumerate()
        .filter(|(i, (at, _))| at.is_some() && answers.get(*i) != at.as_ref());
    if counted {
        for (i, (at, slot)) in wrong {
            let what = format!("the terminal reports {:?}, expected {at:?}", answers[i]);
            match slot {
                Some(slot) => problems[*slot].push(what),
                None => findings.push(Finding { key: None, what }),
            }
        }
    } else {
        // Every later answer is out of step: only the first that does not fit says where one is missing or too many.
        let first = { wrong }.next();
        let slot = first.and_then(|(_, (_, slot))| *slot);
        let what = format!(
            "{} reports for {} questions; the first that does not fit is number {:?}",
            answers.len(),
            due.len(),
            first.map(|(i, _)| i)
        );
        match slot {
            Some(slot) => problems[slot].push(what),
            None => findings.push(Finding { key: None, what }),
        }
    }
    if let Some(last) = answers
        .last()
        .filter(|last| counted && **last != outer_cursor)
    {
        let what = format!("the outer cursor is at {outer_cursor:?}, the last report is {last:?}");
        findings.extend(broken(what));
    }
    for run in &clear {
        if !run.text.chars().all(|c| c == ' ') {
            findings.extend(broken(format!("hoh blanked the frame with {run:?}")));
        }
    }
    for (row, column) in
        (0..ROWS).flat_map(|row| [0, STARTS[0], STARTS[1]].map(|column| (row, column)))
    {
        if slots[usize::from(row)][region(column)].is_none()
            && let Some(x) = stray(seen, row, around(column))
        {
            let what =
                format!("the outer terminal's cells of row {row}, without a slot: a stray at {x}");
            findings.extend(broken(what));
        }
    }
    for (slot, what) in seen
        .pane
        .map_or(Vec::new(), |pane| pane_problems(pane, frame))
    {
        match slot {
            Some(slot) => problems[slot].push(what),
            None => findings.extend(broken(what)),
        }
    }
    for (i, placed) in frame.iter().enumerate() {
        let Placed { column, item, .. } = placed;
        let sent = &by_slot[i];
        let heads = &claims[i];
        // (a), and the column hoh puts the ruler at when it sends a `MoveTo` to it. In one run the bytes do not say where
        // hoh is; its canvas's columns below do. Behind a wider head the ruler has a `MoveTo` of its own, and so the head
        // an answer of its own.
        let expected = format!("{}{}", item.shown, if item.ruler { RULER } else { "" });
        let next = match &sent[..] {
            [head]
                if head.text == expected
                    && (!item.ruler || item.span == 1 || item.shown.is_ascii()) =>
            {
                Some(None)
            }
            [head, ruler] if item.ruler && head.text == item.shown && ruler.text == RULER => {
                Some(Some(ruler.column))
            }
            _ => None,
        };
        match next {
            _ if sent.first().is_some_and(|head| head.column != *column) => {
                problems[i].push(format!("hoh starts at {:?}", sent[0]));
            }
            None => problems[i].push(format!("hoh sent {sent:?}, expected {expected:?}")),
            Some(Some(next)) if next != column + item.span => problems[i].push(format!(
                "hoh goes on at column {next}, the item ends at {}",
                column + item.span
            )),
            Some(_) => {}
        }
        // (b), hoh's part of it.
        problems[i].extend(claim_problem(heads, item));
        // (c)
        problems[i].extend(outer_problem(seen, placed));
        if placed.edge()
            && !seen
                .edges
                .get(usize::from(placed.row))
                .is_some_and(|edge| edge.pending && edge.ruled)
        {
            problems[i].push("the outer cursor did not show the whole item at pending wrap followed by the ruler at column 1".into());
        }
    }
    for (placed, problems) in frame.iter().zip(problems) {
        if !problems.is_empty() {
            findings.push(Finding {
                key: Some(placed.item.key.clone()),
                what: format!(
                    "row {} column {}, {:?} in {} columns: {}",
                    placed.row,
                    placed.column,
                    placed.item.shown.escape_unicode().to_string(),
                    placed.item.span,
                    problems.join("; ")
                ),
            });
        }
    }
    // A run of unknown width was found above; then the cursor is where the terminal said.
    let end = due.last().and_then(|(at, _)| *at);
    Judged {
        findings,
        whole: counted,
        cursor: end.or(answers.last().copied()).unwrap_or(outer_cursor),
    }
}

/// The bytes, reports and rows of one item, for the record.
fn sample(placed: &Placed, seen: &Seen) -> Value {
    let row = usize::from(placed.row);
    let sent: Vec<String> = runs(&seen.record.items)
        .unwrap_or_default()
        .iter()
        .filter(|r| placed.contains(r.row, r.column))
        .map(|r| format!("MoveTo({},{}) {:?}", r.row, r.column, r.text))
        .collect();
    let answers: Vec<(u16, u16)> = reports(&seen.record.reports)
        .unwrap_or_default()
        .into_iter()
        .filter(|(y, x)| {
            *y == placed.row && *x > placed.column && *x <= placed.column + placed.width()
        })
        .collect();
    json!({
        "key": placed.item.key, "shown": placed.item.shown, "span": placed.item.span,
        "ruler": placed.item.ruler, "slot": [placed.row, placed.column],
        "hoh": sent, "canvas": heads(&seen.record.heads, placed), "reports_in_slot": answers,
        "outer_row": seen.outer.screen.rows(0, COLUMNS).nth(row),
        "pane_row": seen.pane.and_then(|p| p.get(row)),
    })
}

#[derive(Default)]
struct Outcome {
    findings: Vec<(usize, Finding)>,
    /// The items of the frames every comparison of which was made.
    judged: Vec<String>,
    /// Interior slots with actual canvas heads. Count exact fits and their rulers separately.
    drawn: usize,
    edges: Vec<String>,
    drawn_edges: usize,
    drawn_rulers: usize,
    asked: usize,
    answered: usize,
    /// Raw replies in wire order, including any late bytes after the first frame.
    answers: Vec<u8>,
    samples: Vec<Value>,
    /// The first [`SHOWN`] frames with a finding: hoh's bytes, the reports, the terminal's bytes and both screens.
    wrong: Vec<Value>,
    peak_kib: u64,
}

/// Draw `drawn` on the active path and judge each frame by `expected`. `fault` is the terminal's, by frame; `tamper`
/// changes what was read back before it is judged. A screen that may still be drawing is looked at again until its
/// findings are `settled`.
fn run(
    expected: &[Vec<Placed>],
    drawn: &[Vec<Slot>],
    samples: &[&str],
    fault: impl Fn(usize) -> Option<Fault>,
    tamper: impl Fn(usize, &mut Record),
    settled: impl Fn(usize, &[Finding]) -> bool,
) -> R<Outcome> {
    let mut session = Session::open(&list(drawn.iter().map(Vec::as_slice))?, COLUMNS)?;
    let mut out = Outcome::default();
    let mut before = Before::first();
    let recording = evidence::recording("TEST-015-01");
    let late = |n: usize, late: &str, out: &mut Outcome| {
        if !late.is_empty() {
            if recording {
                out.answers.extend_from_slice(late.as_bytes());
            }
            let what = format!("more than the reports asked for came back: {late:?}");
            out.findings.push((n, Finding { key: None, what }));
        }
    };
    for (n, frame) in expected.iter().enumerate() {
        session.wire.edges = frame
            .iter()
            .filter(|p| p.edge())
            .map(|p| AtEdge {
                column: p.column,
                text: p.item.shown.clone(),
                pending: false,
                ruled: false,
            })
            .collect();
        let answers = session.wire.parser.callbacks_mut();
        (answers.fault, answers.asked) = (fault(n), 0);
        let (mut record, rest) = session.frame(n)?;
        if n > 0 {
            late(n - 1, &rest, &mut out);
        }
        if recording {
            out.answers.extend_from_slice(record.reports.as_bytes());
        }
        if fault(n) == Some(Fault::Received) {
            session.wire.received.push(b' ');
        }
        let own = format!("{}{}", record.clear, record.items);
        if !session.kind.tmux() {
            // The terminal's own copy of hoh's bytes; before the first frame hoh also enters the screen.
            let got = &session.wire.received;
            if !(got == own.as_bytes() || n == 0 && got.ends_with(own.as_bytes())) {
                let what = "the terminal received other bytes than hoh wrote down".to_owned();
                out.findings.push((n, Finding { key: None, what }));
            }
        }
        tamper(n, &mut record);
        match fault(n) {
            Some(Fault::Redrawn) => session.repair()?,
            Some(Fault::Cell { at: (row, column) }) => {
                // Behind everything the terminal still gets of this frame.
                while session.wire.pump(Duration::from_millis(100))? {}
                let blank = format!("\x1b7\x1b[{};{}H \x1b8", row + 1, column + 1);
                session.wire.parser.process(blank.as_bytes());
            }
            Some(Fault::Cursor) => {
                while session.wire.pump(Duration::from_millis(100))? {}
                session.wire.parser.process(b"\x1b[C");
            }
            _ => {}
        }
        for (_, x, _) in record.heads.iter().filter(|c| !c.2.is_empty()) {
            if *x == 0 {
                out.drawn_rulers += 1;
            } else if STARTS.contains(x) {
                out.drawn += 1;
            } else {
                out.drawn_edges += 1;
            }
        }
        out.asked += own.matches(ASK).count();
        out.answered += record.reports.matches('R').count();
        before.blank(&record.clear);
        let mut quiet = Instant::now();
        let (mut findings, whole, cursor) = loop {
            let mut pane = session.pane()?;
            match (&mut pane, fault(n)) {
                (Some(pane), Some(Fault::Pane { row })) => {
                    let row = &mut pane[usize::from(row)];
                    row.truncate(row.trim_end().len().saturating_sub(1));
                }
                (Some(pane), Some(Fault::Beside { row, right })) => {
                    let row = &mut pane[usize::from(row)];
                    let second = row.trim_end().rfind(' ').ok_or("a second slot")? + 1;
                    if right {
                        row.insert(second, ' ');
                        row.truncate(row.len() - usize::from(row.ends_with(' ')));
                    } else {
                        row.remove(second - 1);
                        row.push(' ');
                    }
                }
                (Some(pane), Some(Fault::Stray { at: (row, x) })) => {
                    let row = &mut pane[usize::from(row)];
                    let mut text: Vec<char> = row.chars().collect();
                    text.resize(text.len().max(usize::from(x) + 1), ' ');
                    text[usize::from(x)] = 'x';
                    *row = text.into_iter().collect();
                }
                _ => {}
            }
            let mut outer = Outer::of(session.wire.screen());
            if let Some(Fault::Copy { at, cell }) = fault(n) {
                outer.cells[usize::from(at.0 * COLUMNS + at.1)] = cell;
            }
            let seen = Seen {
                record: &record,
                before: &before,
                outer: &outer,
                pane: pane.as_deref(),
                edges: &session.wire.edges,
            };
            let Judged {
                findings,
                whole,
                cursor,
            } = judge(frame, &seen);
            // The frame is out and answered; a wrapper may still be on its way to the outer screen with it.
            let tick = Duration::from_millis(2);
            if settled(n, &findings) || !session.kind.wrapped() || quiet.elapsed() >= QUIET {
                if !findings.is_empty() && out.wrong.len() < SHOWN {
                    out.wrong.push(json!({
                        "frame": n, "hoh": own, "reports": record.reports,
                        "terminal_received": String::from_utf8_lossy(&session.wire.received),
                        "outer": outer.screen.rows(0, COLUMNS).collect::<Vec<_>>(), "pane": seen.pane,
                    }));
                }
                let wanted = frame
                    .iter()
                    .filter(|p| samples.contains(&p.item.key.as_str()));
                out.samples.extend(wanted.map(|p| sample(p, &seen)));
                break (findings, whole, cursor);
            }
            if session.wire.pump(tick)? {
                quiet = Instant::now();
            }
        };
        if fault(n) == Some(Fault::Cursor) {
            session.wire.parser.process(b"\x1b[D");
        }
        if session.kind.tmux() && session.redrawn() > 0 {
            let what = "tmux drew its whole screen over the frame, which hides how it drew the frame itself";
            findings.push(Finding {
                key: None,
                what: what.to_owned(),
            });
        }
        before.cursor = cursor;
        if whole {
            out.judged.extend(
                frame
                    .iter()
                    .filter(|p| p.inside())
                    .map(|p| p.item.key.clone()),
            );
            out.edges.extend(
                frame
                    .iter()
                    .filter(|p| p.edge())
                    .map(|p| p.item.key.clone()),
            );
        }
        if !findings.is_empty() {
            session.repair()?;
        }
        out.findings.extend(findings.drain(..).map(|f| (n, f)));
        if fault(n) == Some(Fault::Late) {
            session.wire.master.write_all(b"\x1b[1;1R")?;
        }
        session.step()?;
    }
    out.peak_kib = session.peak_kib;
    let last = expected.len().saturating_sub(1);
    let rest = session.close()?;
    late(last, &rest, &mut out);
    Ok(out)
}

/// At most [`SHOWN`] of the findings, each with its path, and how many there are.
fn say(path: &str, findings: &[(usize, Finding)]) -> String {
    let mut out = format!("{path}: {} findings", findings.len());
    for (n, finding) in findings.iter().take(SHOWN) {
        let (key, what) = (finding.of(), &finding.what);
        let _ = write!(out, "\n  {key} on {path}, frame {n}: {what}");
    }
    out
}

/// Whether `judged` is every key of `corpus` once; the first ones that are not, by name.
fn accounted(corpus: &[Item], judged: &[String]) -> Result<(), String> {
    let want: BTreeSet<&str> = corpus.iter().map(|i| i.key.as_str()).collect();
    let mut got = BTreeSet::new();
    let twice: Vec<&String> = judged.iter().filter(|k| !got.insert(k.as_str())).collect();
    let missing: Vec<&&str> = want.difference(&got).collect();
    let foreign: Vec<&&str> = got.difference(&want).collect();
    if twice.is_empty() && missing.is_empty() && foreign.is_empty() && judged.len() == want.len() {
        return Ok(());
    }
    Err(format!(
        "{} items judged, the corpus has {}: {} missing {:?}, {} twice {:?}, {} not of it {:?}",
        judged.len(),
        want.len(),
        missing.len(),
        &missing[..missing.len().min(SHOWN)],
        twice.len(),
        &twice[..twice.len().min(SHOWN)],
        foreign.len(),
        &foreign[..foreign.len().min(SHOWN)],
    ))
}

/// The first item among the `candidates` of the corpus file that is `like` by the classifier's verdict.
fn first(what: &str, candidates: impl Fn(&[u32]) -> bool, like: impl Fn(&Item) -> bool) -> R<Item> {
    let Source { points, tables } = source()?;
    for points in points.iter().filter(|p| candidates(p)) {
        let item = Item::of(points, tables)?;
        if like(&item) {
            return Ok(item);
        }
    }
    Err(format!("the corpus has no {what}").into())
}

/// An ideograph of two columns, a sequence of four, a combining sequence of one, a fallback, and one the ruler joins.
fn kinds() -> R<[Item; 5]> {
    let own = |i: &Item| !i.fallback();
    Ok([
        first(
            "wide ideograph",
            |p| matches!(p, [0x4E00..=0x9FFF]),
            |i| own(i) && i.span == 2,
        )?,
        first(
            "sequence of four columns",
            |p| p.len() > 1 && p[0] > 0xFFFF || p[0] == 0x270A,
            |i| own(i) && i.span == 4,
        )?,
        first(
            "combining sequence",
            |p| p.len() > 1 && p[1] == 0x0301,
            |i| own(i) && i.span == 1,
        )?,
        first(
            "fallback",
            |p| p.len() == 1 && p[0] >= 0x0300,
            |i| i.fallback() && i.ruler,
        )?,
        first(
            "item the ruler joins",
            |p| p.len() == 1 && p[0] >= 0x0600,
            |i| !i.ruler,
        )?,
    ])
}

/// The whole corpus on the active path, recorded for the gate.
pub(crate) fn run_corpus() -> R {
    let path = transport::active_kind().id();
    let kept = evidence::case("TEST-015-01", path, "corpus", "product");
    let Corpus { items, seconds } = corpus()?;
    evidence::input(format!(
        "terminal-width/corpus.json: {} items at {COLUMNS}x{ROWS}",
        items.len()
    ));
    let kinds = kinds()?;
    let samples: Vec<&str> = kinds.iter().map(|i| i.key.as_str()).collect();
    let started = Instant::now();
    let expected = with_edges(items);
    let wide: Vec<_> = items.iter().filter(|i| i.needs_edge()).cloned().collect();
    assert!(
        !wide.is_empty(),
        "the independent classifier found no wide item"
    );
    for frame in &expected {
        for (i, p) in frame.iter().enumerate().filter(|(_, p)| p.edge()) {
            let inside = &frame[i - 1];
            assert!(inside.inside());
            assert_eq!((inside.row, &inside.item.key), (p.row, &p.item.key));
            let mark = &frame[i + 1];
            assert_eq!(
                (mark.row, mark.column, mark.item.shown.as_str()),
                (p.row + 1, 0, RULER)
            );
            assert_eq!(p.item.key, mark.item.key);
        }
    }
    let drawn: Vec<Vec<Slot>> = expected
        .iter()
        .map(|frame| frame.iter().map(Slot::of).collect())
        .collect();
    evidence::action(format!(
        "draw {} frames and compare heads, terminal replies, cells and cursors",
        expected.len()
    ));
    let out = run(
        &expected,
        &drawn,
        &samples,
        |_| None,
        |_, _| {},
        |_, found| found.is_empty(),
    )?;
    let unique: BTreeSet<&String> = out.judged.iter().collect();
    let status = std::fs::read_to_string("/proc/self/status")?;
    let own_peak = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    let counts = json!({
        "path": path, "wrong_frames": out.wrong,
        "corpus": {
            "items": items.len(),
            "planned": expected.iter().flatten().filter(|p| p.inside()).count(),
            "drawn": out.drawn,
            "judged": out.judged.len(),
            "unique": unique.len(),
            "findings": out.findings.len(),
            "seconds": started.elapsed().as_secs_f64(),
        },
        "exact_fit": {
            "columns": COLUMNS, "planned": wide.len(), "drawn": out.drawn_edges,
            "rulers": out.drawn_rulers, "judged": out.edges.len(),
        },
        "classifier_seconds": seconds,
        "frames": expected.len(),
        "reports_asked": out.asked,
        "reports_received": out.answered,
        "fallback_items": items.iter().filter(|i| i.fallback()).count(),
        "items_without_ruler": items.iter().filter(|i| !i.ruler).count(),
        "hoh_vmhwm_kib": out.peak_kib,
        "test_vmhwm": own_peak.map(str::trim),
        "samples": out.samples,
    });
    if evidence::recording("TEST-015-01") {
        // Keep the complete list, even on a failed run. Only the expensive frame
        // captures and the human-readable diagnostic are limited to SHOWN.
        let problems: Vec<_> = out
            .findings
            .iter()
            .map(|(frame, finding)| json!({"frame":frame, "key":finding.of(), "what":finding.what}))
            .collect();
        evidence::file("corpus.json", counts.to_string());
        evidence::file("findings.json", serde_json::to_vec(&problems)?);
        // The recorder hashes the actual replies, so the digest can be checked again.
        evidence::file("answers.pty.bin", out.answers);
    }
    transport::record_width(&counts)?;
    evidence::compared("findings", &out.findings.len(), &0, out.findings.is_empty());
    if !out.findings.is_empty() {
        return Err(say(path, &out.findings).into());
    }
    for (what, corpus, judged) in [
        ("each item once", items.as_slice(), &out.judged),
        ("each exact fit once", wide.as_slice(), &out.edges),
    ] {
        let result = accounted(corpus, judged);
        evidence::compared(what, &result, &Ok::<(), String>(()), result.is_ok());
        result?;
    }
    evidence::assert_eq!(out.answered, out.asked);
    evidence::assert_eq!(out.drawn, items.len());
    evidence::assert_eq!(out.drawn_edges, wide.len());
    evidence::assert_eq!(out.drawn_rulers, wide.len());
    kept.done()?;
    Ok(())
}

/// The negative cases on the active path: the same small frame again and again, one thing wrong in each but the first and
/// the last, and the judge names the one item.
fn reds(kind: Kind) -> R {
    transport::enforce();
    let _scope = transport::PathScope::enter();
    transport::install(kind)?;
    let [wide, four, combining, fallback, joins] = kinds()?;
    let joined = joins.key.clone();
    let narrow = first("letter", |p| p == [0x41], |_| true)?;
    let base = place(&[
        narrow,
        combining,
        fallback.clone(),
        wide.clone(),
        joins,
        four.clone(),
    ])
    .remove(0);
    let slots: Vec<Slot> = base.iter().map(Slot::of).collect();
    let (w, f) = (3, 5);
    let (row, column) = (base[w].row, base[w].column);
    // The question after the wide item is asked with the cursor behind it.
    let at = (row, column + wide.span);
    let direct = matches!(kind, Kind::Direct);

    type Change<'a> = Box<dyn Fn(&mut Vec<Placed>, &mut Vec<Slot>) + 'a>;
    let same = || -> Change { Box::new(|_, _| {}) };
    let claimed = |i: usize| {
        let at = (base[i].row, base[i].column);
        Some(Fault::Claimed { at })
    };
    let mut cases: Vec<(&str, Option<&str>, Change, Option<Fault>)> = vec![
        // The first frame of all: nothing was drawn before it, and its first two questions have no text between them.
        (
            "in the first frame one report missing and the next one twice",
            Some(FRAME),
            same(),
            Some(Fault::Swapped {
                missing: 1,
                doubled: 2,
            }),
        ),
        ("nothing wrong", None, same(), None),
        (
            "in a later frame one report missing and the next one twice",
            Some(FRAME),
            same(),
            Some(Fault::Swapped {
                missing: 0,
                doubled: 1,
            }),
        ),
        (
            "reports nobody can read",
            Some(FRAME),
            same(),
            Some(Fault::Garbled),
        ),
        (
            "hoh's own columns one too many for an item the ruler joins",
            Some(&joined),
            same(),
            claimed(4),
        ),
        (
            "hoh's own columns one too many for a fallback",
            Some(&fallback.key),
            same(),
            claimed(2),
        ),
        (
            "other bytes in hoh's own record",
            Some(&wide.key),
            same(),
            Some(Fault::Sent),
        ),
        (
            "the ruler sent in one run with a wide item, without the item's own report",
            Some(&wide.key),
            same(),
            Some(Fault::Joined { at }),
        ),
        (
            "a letter where hoh blanks the frame before",
            Some(FRAME),
            same(),
            Some(Fault::Blanked),
        ),
        (
            "an expected span one too large",
            Some(&wide.key),
            Box::new(|expected, _| expected[w].item.span += 1),
            None,
        ),
        (
            "an expected span one too small",
            Some(&wide.key),
            Box::new(|expected, _| expected[w].item.span -= 1),
            None,
        ),
        (
            "other bytes for a wide item",
            Some(&wide.key),
            Box::new(|_, slots| slots[w].key = "4E2D".into()),
            None,
        ),
        (
            "a cluster drawn in two parts, in the same cells",
            Some(&four.key),
            Box::new(|_, slots| {
                let (head, rest) = four.key.split_once('-').unwrap_or_default();
                slots[f].key = head.into();
                slots[f].ruler = false;
                slots[f].width = 2;
                let mut tail = slots[f].clone();
                (tail.column, tail.width) = (tail.column + 2, SLOT - 2);
                (tail.key, tail.ruler) = (rest.into(), true);
                slots.push(tail);
            }),
            None,
        ),
        (
            "an item missing from hoh's list",
            Some(&wide.key),
            Box::new(|_, slots| {
                slots.remove(w);
            }),
            None,
        ),
        // The terminal's own faults: this test is the terminal on the direct path; tmux's answers are changed after hoh
        // read them, below.
        (
            "a report that never comes",
            Some(&wide.key),
            same(),
            Some(Fault::Silent { at }),
        ),
        (
            "a report too many",
            Some(&wide.key),
            same(),
            Some(Fault::Twice { at }),
        ),
        (
            "a terminal that is one column further, every cell in its place",
            Some(&wide.key),
            same(),
            Some(Fault::OneMore { at }),
        ),
    ];
    cases.push((
        "a cell of the outer screen that is empty, every report right",
        Some(&wide.key),
        same(),
        Some(Fault::Cell { at }),
    ));
    // The cells `wide` holds, the blanks behind it and a row without a slot.
    let copy = |at, cell| Some(Fault::Copy { at, cell });
    cases.extend([
        (
            "a blank for the second half of a wide cell",
            Some(wide.key.as_str()),
            same(),
            copy((row, column + 1), Cell::One(" ")),
        ),
        (
            "nothing for the second half of a wide cell",
            Some(&wide.key),
            same(),
            copy((row, column + 1), Cell::Never),
        ),
        (
            "a blank hoh never wrote",
            Some(&wide.key),
            same(),
            copy((row, column + 40), Cell::One(" ")),
        ),
        (
            "a letter where no slot is",
            Some(FRAME),
            same(),
            copy((ROWS - 1, 7), Cell::One("x")),
        ),
    ]);
    cases.push((
        "the outer cursor one column further, every cell and report right",
        Some(FRAME),
        same(),
        Some(Fault::Cursor),
    ));
    if direct {
        cases.push((
            "a byte the terminal received and hoh did not write down",
            Some(FRAME),
            same(),
            Some(Fault::Received),
        ));
        cases.push((
            "a report after the last one asked for",
            Some(FRAME),
            same(),
            Some(Fault::Late),
        ));
    }
    if !direct {
        cases.push((
            "a letter in a row of the pane without a slot",
            Some(FRAME),
            same(),
            Some(Fault::Stray { at: (ROWS - 1, 0) }),
        ));
        cases.push((
            "a letter in the pane behind an item",
            Some(&wide.key),
            same(),
            Some(Fault::Stray {
                at: (row, column + 40),
            }),
        ));
        for right in [true, false] {
            cases.push((
                if right {
                    "the pane's second slot one column to the right"
                } else {
                    "the pane's second slot one column to the left"
                },
                Some(&wide.key),
                same(),
                Some(Fault::Beside { row, right }),
            ));
        }
        cases.push((
            "a row of the pane without its last cell, every report right",
            Some(&wide.key),
            same(),
            Some(Fault::Pane { row }),
        ));
        cases.push((
            "a frame tmux drew over",
            Some(FRAME),
            same(),
            Some(Fault::Redrawn),
        ));
    }
    cases.push(("nothing wrong again", None, same(), None));

    let (mut expected, mut drawn) = (Vec::new(), Vec::new());
    for (_, _, change, _) in &cases {
        let (mut frame, mut slots) = (base.clone(), slots.clone());
        change(&mut frame, &mut slots);
        expected.push(frame);
        drawn.push(slots);
    }
    let faults: Vec<Option<Fault>> = cases.iter().map(|c| c.3).collect();
    let said = |at: (u16, u16)| format!("\x1b[{};{}R", at.0 + 1, at.1 + 1);
    let out = run(
        &expected,
        &drawn,
        &[],
        |n| {
            let answer = |f: &Fault| {
                matches!(
                    f,
                    Fault::Silent { .. }
                        | Fault::OneMore { .. }
                        | Fault::Twice { .. }
                        | Fault::Swapped { .. }
                )
            };
            faults[n].filter(|fault| direct || !answer(fault))
        },
        |n, record| {
            if faults[n] == Some(Fault::Garbled) {
                record.reports = "?".into();
            }
            if let Some(Fault::Claimed { at }) = faults[n] {
                let slot = record.heads.iter_mut().find(|(y, x, _)| (*y, *x) == at);
                if let Some(head) = slot.and_then(|(_, _, heads)| heads.first_mut()) {
                    head.1 += 1;
                }
            }
            if faults[n] == Some(Fault::Sent) {
                record.items = record.items.replacen(&wide.shown, "\u{4e2d}", 1);
            }
            if let Some(Fault::Joined { at }) = faults[n] {
                let apart = format!(
                    "{}\x1b[6n\x1b[{};{}H{RULER}",
                    wide.shown,
                    at.0 + 1,
                    at.1 + 1
                );
                assert_eq!(
                    record.items.matches(&apart).count(),
                    1,
                    "{:?}",
                    record.items
                );
                let joined = format!("{}{RULER}", wide.shown);
                record.items = record.items.replacen(&apart, &joined, 1);
                record.reports = record.reports.replacen(&said(at), "", 1);
            }
            if faults[n] == Some(Fault::Blanked) {
                record.clear = record.clear.replacen("H ", "Hx", 1);
            }
            if !direct && let Some(Fault::Swapped { missing, doubled }) = faults[n] {
                let mut answers: Vec<&str> = record.reports.split_inclusive('R').collect();
                answers[missing] = answers[doubled];
                record.reports = answers.concat();
            }
            if !direct && let Some(fault) = faults[n] {
                let with = match fault {
                    Fault::Silent { .. } => String::new(),
                    Fault::Twice { .. } => said(at).repeat(2),
                    Fault::OneMore { .. } => said((at.0, at.1 + 1)),
                    _ => return,
                };
                record.reports = record.reports.replacen(&said(at), &with, 1);
            }
        },
        // These are said before or after the judge's look at the frame, not by it.
        |n, found| {
            let elsewhere = [Fault::Redrawn, Fault::Received, Fault::Late];
            let want = cases[n]
                .1
                .filter(|_| !faults[n].is_some_and(|f| elsewhere.contains(&f)));
            found.iter().map(Finding::of).eq(want)
        },
    )?;
    println!("{}", say(kind.id(), &out.findings));
    let mut wrong = Vec::new();
    for (n, (name, key, ..)) in cases.iter().enumerate() {
        let found = || out.findings.iter().filter(|(at, _)| *at == n);
        let named: Vec<&str> = found().map(|(_, f)| f.of()).collect();
        let want: Vec<&str> = key.iter().copied().collect();
        if named != want {
            wrong.push(format!("frame {n}, {name}: {named:?}, expected {want:?}"));
        }
        let said = faults[n].map_or("", Fault::said);
        if let Some((_, other)) = found().find(|(_, f)| !f.what.contains(said)) {
            wrong.push(format!("frame {n}, {name}: not by {said:?}: {other:?}"));
        }
    }
    // A frame whose answers could not be read, or were not as many as the questions, was planned and not judged.
    let unread = |f: &&Option<Fault>| {
        matches!(
            f,
            Some(Fault::Garbled | Fault::Silent { .. } | Fault::Twice { .. })
        )
    };
    let judged = (cases.len() - faults.iter().filter(unread).count()) * base.len();
    if out.judged.len() != judged {
        let (path, got) = (kind.id(), out.judged.len());
        wrong.push(format!("{path}: {got} items judged, expected {judged}"));
    }
    assert!(wrong.is_empty(), "{}:\n{}", kind.id(), wrong.join("\n"));
    Ok(())
}

#[test]
fn t07s4b2c_one_wrong_item_is_named_on_the_direct_path() -> R {
    reds(Kind::Direct)
}

#[test]
fn t07s4b2c_one_wrong_item_is_named_in_tmux() -> R {
    reds(Kind::Tmux { mouse: false })
}

/// An item that was not judged, one judged twice and one that is not of the corpus are named.
#[test]
fn t07s4b2c_every_item_is_accounted_for_once() -> R {
    transport::enforce_if_matrix();
    let Corpus { items, seconds } = corpus()?;
    let all: Vec<String> = items.iter().map(|i| i.key.clone()).collect();
    accounted(items, &all)?;
    println!(
        "{} items in {seconds:.1} s, {} fallbacks, {} without a ruler",
        all.len(),
        items.iter().filter(|i| i.fallback()).count(),
        items.iter().filter(|i| !i.ruler).count()
    );
    let mut less = all.clone();
    let gone = less.remove(70_000);
    let mut more = all.clone();
    more.push(gone.clone());
    let mut other = less.clone();
    other.push("10FFFF".into());
    for (judged, want) in [
        (less, format!("1 missing [\"{gone}\"], 0 twice")),
        (more, format!("0 missing [], 1 twice [\"{gone}\"]")),
        (
            other,
            format!("1 missing [\"{gone}\"], 0 twice [], 1 not of it [\"10FFFF\"]"),
        ),
    ] {
        let said = accounted(items, &judged).err().unwrap_or_default();
        assert!(said.contains(&want), "{said:?} does not say {want:?}");
    }
    // A slot is wide enough, and every item is one grapheme of hoh's or the ruler rule could not hold.
    for item in items {
        assert!(item.span + 1 < SLOT && item.span > 0, "{item:?}");
        assert_eq!(item.text.graphemes(true).count(), 1, "{item:?}");
    }
    Ok(())
}

pub(crate) mod table_cases {
    //! AC-015-01, CR-028 §4 rules 3–5. One isolated corpus client per path. For each
    //! table set draw the same neighbour and target, first alone, then with a ruler,
    //! under the committed intersection and the deliberately disagreeing one.

    use super::super::{evidence, width::Checks};
    use super::{COLUMNS, Cell, R, Record, Session, fixtures, reports, runs, source, transport};
    use hoh_width_oracle::{
        IndepCaseResult, IndepCaseResults, IndependentVerdict, RawCommittedTable,
        classify_four_cases, verdict,
    };
    use serde_json::{Value, json};
    use std::fmt::Write as _;
    use std::time::{Duration, Instant};

    const CASES: [(&str, &str); 4] = [
        ("tables-missing", "⌚\u{fe0e}"),
        ("tables-path-span", "界"),
        ("tables-platform-span", "中"),
        ("tables-unsafe-layer", "字"),
    ];
    const NEIGHBOUR: &str = "文";
    const X: u16 = 4;

    fn points(text: &str) -> Vec<u32> {
        text.chars().map(u32::from).collect()
    }

    /// Retain the actual snapshots for printable ASCII, the neighbour and the target.
    /// The disagreement in the unsafe case is *only* the pane's DSR at a non-zero
    /// start. A one-column snapshot uses the table's own generic template for Z.
    fn table(doc: &Value, platform: &str, name: &str, target: &[u32]) -> R<Value> {
        let path = doc["path"].as_str().ok_or("table path")?;
        let ranges = doc["ranges"].as_array().ok_or("ranges")?;
        let observation = |cp: u32| -> R<Value> {
            let r = ranges
                .iter()
                .find(|r| {
                    r["first"].as_u64().is_some_and(|n| n <= cp.into())
                        && r["last"].as_u64().is_some_and(|n| n >= cp.into())
                })
                .ok_or("missing template")?;
            Ok(doc["observations"][r["observation"].as_u64().ok_or("index")? as usize].clone())
        };
        let mut rows = Vec::new();
        let mut snapshots = Vec::new();
        let mut add = |first: u32, last: u32, obs: Value| {
            rows.push(json!({"first":first, "last":last, "observation":snapshots.len()}));
            snapshots.push(obs);
        };
        for r in ranges {
            let first = u32::try_from(r["first"].as_u64().ok_or("first")?)?;
            if first > 126 {
                break;
            }
            let last = u32::try_from(r["last"].as_u64().ok_or("last")?)?;
            add(first, last.min(126), observation(first)?);
        }
        let neighbour = points(NEIGHBOUR)[0];
        add(neighbour, neighbour, observation(neighbour)?);
        let mut sequences = vec![];
        if let [cp] = *target {
            let mut obs = observation(cp)?;
            match (name, path, platform) {
                ("tables-path-span", "ssh", _) | ("tables-platform-span", _, "B") => {
                    obs = observation(u32::from('Z'))?;
                }
                ("tables-unsafe-layer", "tmux", _) => {
                    obs["cases"][1]["before_ruler"]["dsr"] = json!([1, 8]);
                    obs["cells"] = Value::Null;
                    obs["unsafe_reasons"] = json!(["layer-cursors-disagree"]);
                }
                _ => {}
            }
            add(cp, cp, obs);
        } else if path != "ssh-tmux" {
            let seq = doc["sequences"]
                .as_array()
                .ok_or("sequences")?
                .iter()
                .find(|r| r["item"] == json!(target))
                .ok_or("missing sequence")?;
            let index = seq["observation"].as_u64().ok_or("sequence observation")? as usize;
            sequences.push(json!({"item":target, "observation":snapshots.len()}));
            snapshots.push(doc["observations"][index].clone());
        }
        rows.sort_by_key(|r| r["first"].as_u64());
        Ok(json!({
            "schema_version":"1.0", "platform":platform, "path":path,
            "repetitions":doc["repetitions"], "raw_file":doc["raw_file"], "raw_key":doc["raw_key"],
            "observations":snapshots, "ranges":rows, "sequences":sequences
        }))
    }

    fn synthetic(docs: &[Value], name: &str, target: &[u32]) -> R<Value> {
        use IndependentVerdict::{Fallback, Rule3Safe};
        let platforms = if name == "tables-platform-span" {
            &["A", "B"][..]
        } else {
            &["A"][..]
        };
        let mut tables = Vec::new();
        let mut raw = Vec::new();
        for platform in platforms {
            for doc in docs {
                let table = table(doc, platform, name, target)?;
                let one = RawCommittedTable::from_json_bytes(&serde_json::to_vec(&table)?);
                let expected = match (name, table["path"].as_str(), *platform) {
                    ("tables-path-span", Some("ssh"), _) | ("tables-platform-span", _, "B") => {
                        Rule3Safe(1)
                    }
                    ("tables-missing", Some("ssh-tmux"), _) => {
                        assert!(!one.sequences.contains_key(target));
                        Fallback
                    }
                    ("tables-unsafe-layer", Some("tmux"), _) => {
                        // A malformed snapshot would also give Fallback. Require
                        // just the non-zero case to disagree, and for this reason.
                        let index = one
                            .ranges
                            .iter()
                            .find(|r| r.0 == target[0])
                            .ok_or("target range")?
                            .2;
                        let cases = &one.observations[index].cases;
                        use IndepCaseResult::{Safe, Unsafe};
                        assert_eq!(
                            classify_four_cases(one.path, cases, target),
                            Some((
                                None,
                                IndepCaseResults {
                                    start: Safe(2),
                                    non_zero: Unsafe(vec!["layer-cursors-disagree".to_owned()]),
                                    concatenation: Safe(2),
                                    last_column: Safe(2),
                                }
                            ))
                        );
                        Fallback
                    }
                    _ => Rule3Safe(2),
                };
                assert_eq!(
                    verdict(target, std::slice::from_ref(&one)),
                    expected,
                    "{name}/{platform}/{}",
                    table["path"]
                );
                raw.push(one);
                tables.push(table);
            }
        }
        assert_eq!(verdict(target, &raw), Fallback);
        assert_eq!(verdict(&points(NEIGHBOUR), &raw), Rule3Safe(2));
        for c in "<>U+ 0123456789ABCDEF|".chars() {
            assert_eq!(verdict(&[c.into()], &raw), Rule3Safe(1));
        }
        Ok(json!({"platforms":platforms,"tables":tables}))
    }

    pub(crate) fn run() -> R {
        let docs = hoh_terminal_width::PATHS
            .iter()
            .map(|path| -> R<_> {
                let file = fixtures()
                    .join(transport::platform_id()?)
                    .join(format!("{path}.json"));
                Ok(serde_json::from_slice(&std::fs::read(file)?)?)
            })
            .collect::<R<Vec<Value>>>()?;
        let mut list = String::new();
        let mut sets = Vec::new();
        let mut frames = Vec::new();
        for (name, target) in CASES {
            for text in [NEIGHBOUR, target] {
                assert_eq!(
                    verdict(&points(text), &source()?.tables),
                    IndependentVerdict::Rule3Safe(2),
                    "{name} control"
                );
            }
            sets.push(synthetic(&docs, name, &points(target))?);
            let key = points(&format!("{NEIGHBOUR}{target}"))
                .iter()
                .map(|p| format!("{p:04X}"))
                .collect::<Vec<_>>()
                .join("-");
            for set in [None, Some(sets.len() - 1)] {
                for ruler in [0, 1] {
                    let n = frames.len();
                    writeln!(list, "{n} {} {X} 64 {key} {ruler}", n + 1)?;
                    frames.push(set);
                }
            }
        }
        let request = json!({"sets":sets, "frames":frames});
        let mut session = Session::open_with_tables(&list, COLUMNS, Some(&request))?;
        let path = transport::active_kind().id();
        let mut done = Vec::new();
        for (i, (name, target)) in CASES.into_iter().enumerate() {
            let kept = evidence::case("TEST-015-01", path, name, "product");
            for given in [NEIGHBOUR, target, "tables.json"] {
                evidence::input(given);
            }
            let mut check = Comparison::default();
            for (j, action) in [
                "committed",
                "committed with ruler",
                "synthetic",
                "synthetic with ruler",
            ]
            .into_iter()
            .enumerate()
            {
                let n = 4 * i + j;
                evidence::action(action);
                let (record, late) = session.frame(n)?;
                check.checks.frame(n);
                check
                    .checks
                    .equal("no late reports", json!(""), json!(late));
                check.frame(&mut session, &record, n, target, j >= 2, j % 2 == 1)?;
                session.step()?;
            }
            check.checks.verify(&[
                ("tables.json", &sets[i]),
                ("frames.json", &json!(check.raw)),
            ])?;
            kept.done()?;
            done.push(name);
        }
        assert_eq!(session.close()?, "");
        transport::record_width(&json!({"path":path,"table_cases":done}))
    }

    #[derive(Default)]
    struct Comparison {
        checks: Checks,
        raw: Vec<Value>,
    }

    impl Comparison {
        fn frame(
            &mut self,
            session: &mut Session,
            record: &Record,
            n: usize,
            target: &str,
            negative: bool,
            ruler: bool,
        ) -> R {
            let row = u16::try_from(n + 1)?;
            let shown = if negative {
                // CR-028 rule 4, independent of hoh-width and of its classification.
                let hex = points(target)
                    .iter()
                    .map(|cp| format!("U+{cp:04X}"))
                    .collect::<Vec<_>>();
                format!("<{}>", hex.join(" "))
            } else {
                target.to_owned()
            };
            let mut heads = vec![(NEIGHBOUR.to_owned(), 2u16)];
            if negative {
                heads.extend(shown.chars().map(|c| (c.to_string(), 1)));
            } else {
                heads.push((shown.clone(), 2));
            }
            let mark = if ruler {
                heads.push(("|".into(), 1));
                "|"
            } else {
                ""
            };
            let text = format!("{NEIGHBOUR}{shown}{mark}");
            let end = X + heads.iter().map(|(_, span)| span).sum::<u16>();
            self.checks.equal(
                "canvas heads and spans",
                json!([(row, X, &heads)]),
                json!(record.heads),
            );
            let sent = runs(&record.items)?;
            let written: Vec<_> = sent.iter().map(|r| (r.row, r.column, &r.text)).collect();
            let mut expected = vec![(row, X, NEIGHBOUR.to_string()), (row, X + 2, shown.clone())];
            if ruler {
                if negative {
                    expected[1].2.push('|');
                } else {
                    expected.push((row, end - 1, "|".into()));
                }
            }
            self.checks
                .equal("application PTY runs", json!(expected), json!(written));
            let mut after = vec![(row, X + 2), (row, end)];
            if ruler && !negative {
                after.insert(1, (row, end - 1));
            }
            let answers = reports(&record.reports)?;
            let asked =
                record.clear.matches(super::ASK).count() + record.items.matches(super::ASK).count();
            self.checks
                .equal("DSR count", json!(asked), json!(answers.len()));
            self.checks.equal(
                "DSR after each run",
                json!(after),
                json!(answers.get(record.clear.matches(super::ASK).count() + 1..)),
            );
            let deadline = Instant::now() + Duration::from_secs(2);
            while session.wire.screen().cursor_position() != (row, end) && Instant::now() < deadline
            {
                session.wire.pump(Duration::from_millis(5))?;
            }
            let screen = session.wire.screen();
            let cells = (0..COLUMNS)
                .map(|x| Cell::at(screen, row, x))
                .collect::<Vec<_>>();
            // An ASCII space inside a multi-code-point fallback is a
            // written, one-column cell. Only untouched cells are null.
            let held = |cell: &Cell| match cell {
                Cell::Never => Value::Null,
                Cell::One(s) => json!([s, 1]),
                Cell::Wide(s) => json!([s, 2]),
                Cell::Rest => json!("continuation"),
            };
            let mut want = vec![Value::Null; usize::from(COLUMNS)];
            let mut x = usize::from(X);
            for (symbol, span) in &heads {
                want[x] = json!([symbol, span]);
                if *span == 2 {
                    want[x + 1] = json!("continuation");
                }
                x += usize::from(*span);
            }
            self.checks.equal(
                "outer cells",
                json!(want),
                json!(cells.iter().map(held).collect::<Vec<_>>()),
            );
            self.checks.equal(
                "outer cursor",
                json!([row, end]),
                json!(screen.cursor_position()),
            );
            self.checks
                .equal("full-screen redraws", json!(0), json!(session.redrawn()));
            let pane = session.pane()?;
            let mut cursor = None;
            if session.kind.tmux() {
                let sup = session
                    .launched
                    .supervision
                    .as_ref()
                    .ok_or("missing tmux")?;
                cursor = sup.tmux(&[
                    "display-message",
                    "-p",
                    "-t",
                    "s3b:0.0",
                    "#{cursor_y} #{cursor_x}",
                ])?;
                self.checks.equal(
                    "pane cursor",
                    json!(format!("{row} {end}")),
                    json!(cursor.as_deref().map(str::trim)),
                );
                let line = pane
                    .as_ref()
                    .and_then(|r| r.get(usize::from(row)))
                    .ok_or("pane row")?;
                self.checks.equal(
                    "pane cells",
                    json!(format!("{}{text}", " ".repeat(X.into()))),
                    json!(line.trim_end_matches(' ')),
                );
                // capture-pane -N retains initialized blanks, up to the last
                // allocated cell. Its allocation size is not the pane width.
                let blanks = line.len() - line.trim_end_matches(' ').len();
                self.checks.equal(
                    "pane trailing cells fit the row",
                    json!(true),
                    json!(blanks <= usize::from(COLUMNS - end)),
                );
            } else {
                self.checks.equal(
                    "bytes received",
                    json!(format!("{}{}", record.clear, record.items).as_bytes()),
                    json!(session.wire.received),
                );
            }
            self.raw.push(json!({
            "frame":n, "negative":negative, "ruler":ruler,
            "clear":record.clear, "items":record.items,"heads":record.heads,"dsr":record.reports,
            "outer_bytes":session.wire.received, "outer_rows":screen.rows(0,COLUMNS).collect::<Vec<_>>(),
            "cells":cells.iter().map(|c|format!("{c:?}")).collect::<Vec<_>>(),
            "outer_cursor":screen.cursor_position(),"pane":pane,"pane_cursor":cursor,
        }));
            Ok(())
        }
    }
}

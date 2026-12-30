//! M4-T07 S4b-2 2b-1, B3: the last column and the exact fit on the four paths, on the rows a real `hoh` draws
//! (CR-048 decision 2 proof 2; CR048-001). Run by `tui_matrix` as `test_015_01_<path>` in the tui-pty check only.
//!
//! For every width of [`COLUMNS`] one client sends one input whose lines put a cluster
//! - where one column is left (`last-column`): the whole cluster is on the next row and the last column stays empty;
//! - where exactly its span is left (`exact-fit-*`): it takes the row's last cells and what follows starts a new row;
//! - where one column less than its span is left (`one-over-*`): it moves whole to the next row;
//!
//! each without and with the ruler `0123456789` behind it; and where the whole terminal is one column narrower than a
//! cluster's span (`narrow-*`) its ASCII fallback is drawn instead. The clusters and their spans are the independent
//! classifier's choice from the committed tables (`tools/width-oracle`), never a list here or the product's
//! `Intersection`: `width_oracle.rs` in hoh-client makes it and holds the committed file to it, and this module takes
//! that file only for the very tables it was made from. The independent classifier
//! rechecks both selected VS16 clusters across every platform before any draw.
//!
//! What is judged is what the terminal did, not what hoh meant (T07B1-R-150; Amendment 5). The terminal gets one row
//! more, so hoh (and tmux) draws every row again, and those bytes are replayed on a vt100 screen that is full of [`LEFT`]
//! first: a row the frame did not draw shows it. Three layers, each on its own:
//! - the cells: how many the terminal itself holds a cluster in, a wide cell and its continuation being two, and a cell
//!   nobody wrote being none of them;
//! - the cursor directly after the cluster's own bytes, before anything moves it: hoh sends an absolute move before
//!   whatever follows a head of several columns and at the end of a frame, and after that move the cursor says only where
//!   hoh wanted it;
//! - under tmux the pane's rows, column by column (`capture-pane -N`).
//!
//! In the composer the column hoh gives the cursor is compared too: with the classifier's spans, the outer cursor,
//! tmux's, and the pane's answer to `CSI 6n`. All four are read after hoh's own move, so they show that hoh's column is
//! the classifier's and reached every layer, not how wide anything was drawn. What tmux itself answers directly after a
//! cluster is not asked here (that needs a report inside hoh's frame: the acceptance surface of slice 2b-2).

use super::{COLS, Client, Fixture, Stopped, WAIT, transport, world};
use crate::pty::R;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub(super) const COLUMNS: [u16; 3] = [80, 120, 180];
const ROWS: u16 = 50;
const RULER: &str = "0123456789";
const PROMPT: &str = "> ";
/// What fills the judge's screen before the frame: hoh draws it nowhere in these cases.
const LEFT: &str = "~";

#[derive(Clone, Debug)]
pub(super) struct Cluster {
    pub(super) text: String,
    pub(super) span: u16,
}

/// The clusters of the cases: a decision-2 eligible one, and rule-3 safe ones of two and four columns.
#[derive(Clone)]
pub(super) struct Clusters {
    eligible: Cluster,
    /// The last eligible item of the tables, for the last column only.
    eligible_end: Cluster,
    safe2: Cluster,
    safe4: Cluster,
}

impl Clusters {
    fn texts(&self) -> [&str; 4] {
        [&self.eligible, &self.eligible_end, &self.safe2, &self.safe4].map(|c| c.text.as_str())
    }
}

pub(super) fn clusters() -> R<&'static Clusters> {
    static PICKED: OnceLock<Result<Clusters, String>> = OnceLock::new();
    PICKED
        .get_or_init(|| pick().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| e.as_str().into())
}

fn pick() -> R<Clusters> {
    let platform = transport::platform_id()?;
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let file = fixtures.join(format!("tui-matrix/{platform}.clusters.json"));
    let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let doc: Value = serde_json::from_slice(&bytes)?;
    for path in hoh_terminal_width::PATHS {
        let name = format!("{path}.json");
        let table = fixtures.join("terminal-width").join(&platform).join(&name);
        let bytes = std::fs::read(&table).map_err(|e| format!("{}: {e}", table.display()))?;
        if doc["tables_sha256"][&name] != json!(world::sha256_hex(&bytes)) {
            return Err(format!("{}: not made from this {name}", file.display()).into());
        }
    }
    selected(&doc)
}

fn selected(doc: &Value) -> R<Clusters> {
    let cluster = |name: &str| -> R<Cluster> {
        let chosen = &doc["clusters"][name];
        Ok(Cluster {
            text: chosen["text"].as_str().ok_or("cluster text")?.to_owned(),
            span: chosen["span"].as_u64().ok_or("cluster span")?.try_into()?,
        })
    };
    let eligible = |name: &str| -> R<Cluster> {
        let picked = cluster(name)?;
        let class = super::corpus::classify(&picked.text)?;
        if !picked.text.contains('\u{fe0f}')
            || picked.span < 2
            || class != hoh_width_oracle::IndependentVerdict::Decision2Eligible(picked.span)
        {
            return Err(format!(
                "{name}: expected an eligible VS16 cluster, got {picked:?} ({class:?})"
            )
            .into());
        }
        Ok(picked)
    };
    Ok(Clusters {
        eligible: eligible("eligible")?,
        eligible_end: eligible("eligible_end")?,
        safe2: cluster("safe2")?,
        safe4: cluster("safe4")?,
    })
}

/// One line of the input: `before` ASCII cells, the cluster, then the ruler or nothing; and where the cluster must be
/// (row within the line, column).
#[derive(Clone)]
pub(super) struct Case {
    pub(super) name: String,
    before: u16,
    pub(super) cluster: Cluster,
    ruler: bool,
    pub(super) at: (usize, u16),
}

pub(super) fn cases(width: u16, picked: &Clusters) -> Vec<Case> {
    let mut cases = Vec::new();
    for ruler in [false, true] {
        let tail = if ruler { "-ruler" } else { "" };
        // `left`: the columns left on the row for the cluster; it stays if they are enough.
        let mut add = |name: &str, left: u16, cluster: &Cluster| {
            let before = width - left;
            let at = if cluster.span <= left {
                (0, before)
            } else {
                (1, 0)
            };
            cases.push(Case {
                name: format!("{name}{tail}"),
                before,
                cluster: cluster.clone(),
                ruler,
                at,
            });
        };
        let (safe2, safe4) = (&picked.safe2, &picked.safe4);
        add("last-column", 1, &picked.eligible);
        add("last-column-end", 1, &picked.eligible_end);
        add(
            "exact-fit-eligible-2",
            picked.eligible.span,
            &picked.eligible,
        );
        add("exact-fit-safe-2", safe2.span, safe2);
        add("exact-fit-safe-4", safe4.span, safe4);
        add("one-over-safe-2", safe2.span - 1, safe2);
        add("one-over-safe-4", safe4.span - 1, safe4);
    }
    cases
}

/// A head: where it starts, its text, its columns.
pub(super) type Head = (u16, String, u16);

impl Case {
    pub(super) fn line(&self) -> String {
        let ruler = if self.ruler { RULER } else { "" };
        format!(
            "{}{}{ruler}",
            "x".repeat(self.before.into()),
            self.cluster.text
        )
    }

    /// The same line, expected with a span `by` columns off: what no layer may accept.
    fn off(&self, by: i16) -> Self {
        let mut other = self.clone();
        other.cluster.span = other.cluster.span.saturating_add_signed(by);
        other
    }

    /// The rows this line must take in a terminal of `width` columns.
    pub(super) fn rows(&self, width: u16) -> Vec<Vec<Head>> {
        let ascii = |from: u16, text: &str| -> Vec<Head> {
            (from..)
                .zip(text.chars())
                .map(|(x, c)| (x, c.to_string(), 1))
                .collect()
        };
        let mut rows = vec![ascii(0, &"x".repeat(self.before.into()))];
        let (row, x) = self.at;
        rows.resize(row + 1, Vec::new());
        rows[row].push((x, self.cluster.text.clone(), self.cluster.span));
        if self.ruler {
            let end = x + self.cluster.span;
            if end == width {
                rows.push(ascii(0, RULER));
            } else {
                rows[row].extend(ascii(end, RULER));
            }
        }
        rows
    }
}

fn text_of(row: &[Head]) -> String {
    row.iter().map(|(_, s, _)| s.as_str()).collect()
}

/// The bytes a terminal got: those before the frame, on a terminal of `was` rows and columns, then the frame's, which
/// began when it became `size`.
struct Stream {
    before: Vec<u8>,
    was: (u16, u16),
    frame: Vec<u8>,
    size: (u16, u16),
}

/// A cluster's bytes in the frame: the cursor when they began and directly after them, before the next byte.
#[derive(Debug)]
struct Written {
    text: String,
    at: (u16, u16),
    after: (u16, u16),
}

/// What the terminal shows after a [`Stream`].
struct Screen {
    parser: vt100::Parser,
    size: (u16, u16),
    written: Vec<Written>,
}

/// One cell as the terminal holds it.
#[derive(Clone, Debug, PartialEq)]
enum Held {
    /// Erased or never touched: no byte of the frame is in it.
    Unwritten,
    /// A space the program wrote.
    Blank,
    /// The second half of a wide cell.
    Tail,
    /// Its text, and whether the terminal holds it as wide.
    Text(String, bool),
    /// No such cell.
    Outside,
}

impl Stream {
    /// What `client`'s terminal got since `redraw` made it `size`.
    fn of(client: &Client, redraw: &Redraw) -> Self {
        let mut before = client.pty.output();
        let frame = before.split_off(redraw.mark);
        Self {
            before,
            was: redraw.was,
            frame,
            size: redraw.size,
        }
    }

    fn replay(&self, clusters: &[&str]) -> R<Screen> {
        let size = |n: u16| std::num::NonZeroU16::new(n).ok_or("a terminal has a size");
        let (rows, cols) = self.size;
        let mut parser = vt100::Parser::new(size(self.was.0)?, size(self.was.1)?, 0);
        parser.process(&self.before);
        parser.screen_mut().set_size(size(rows)?, size(cols)?);
        // Saved and restored: the cursor and the attributes are the program's.
        parser.process(b"\x1b7\x1b[m");
        for row in 1..=rows {
            let full = LEFT.repeat(cols.into());
            parser.process(format!("\x1b[{row};1H{full}").as_bytes());
        }
        parser.process(b"\x1b8");
        let mut written = Vec::new();
        let mut rest = self.frame.as_slice();
        while let Some((start, text)) = clusters
            .iter()
            .filter_map(|text| {
                let at = rest
                    .windows(text.len())
                    .position(|w| w == text.as_bytes())?;
                Some((at, *text))
            })
            .min()
        {
            let (until, from) = rest.split_at(start);
            parser.process(until);
            let at = parser.screen().cursor_position();
            let (own, next) = from.split_at(text.len());
            parser.process(own);
            written.push(Written {
                text: text.to_owned(),
                at,
                after: parser.screen().cursor_position(),
            });
            rest = next;
        }
        parser.process(rest);
        Ok(Screen {
            parser,
            size: self.size,
            written,
        })
    }
}

impl Screen {
    fn held(&self, y: u16, x: u16) -> Held {
        match self.parser.screen().cell(y, x) {
            None => Held::Outside,
            Some(c) if c.is_wide_continuation() => Held::Tail,
            Some(c) if !c.has_contents() => Held::Unwritten,
            Some(c) if c.contents().trim().is_empty() => Held::Blank,
            Some(c) => Held::Text(c.contents().to_owned(), c.is_wide()),
        }
    }

    fn row(&self, y: u16) -> String {
        (0..self.size.1)
            .map(|x| match self.held(y, x) {
                Held::Text(text, _) => text,
                Held::Tail | Held::Outside => String::new(),
                Held::Unwritten | Held::Blank => " ".to_owned(),
            })
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    fn cursor(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    /// The columns the terminal itself holds `text` in, from `(y, at)` on: a wide cell with its continuation is two.
    fn columns_of(&self, y: u16, at: u16, text: &str) -> Result<u16, String> {
        let (mut x, mut got) = (at, String::new());
        while got != text {
            let held = self.held(y, x);
            let Held::Text(more, wide) = &held else {
                return Err(format!(
                    "row {y} column {x}: {held:?} behind {got:?}, expected {text:?} from column {at}"
                ));
            };
            got.push_str(more);
            if !text.starts_with(&got) {
                return Err(format!(
                    "row {y} column {x}: {got:?}, expected {text:?} from column {at}"
                ));
            }
            x += 1;
            if *wide {
                let next = self.held(y, x);
                if next != Held::Tail {
                    return Err(format!(
                        "row {y} column {x}: {next:?} behind the wide {got:?}"
                    ));
                }
                x += 1;
            }
        }
        Ok(x - at)
    }

    /// Every head in exactly its columns of row `y`, inside the terminal, and nothing in any other column.
    fn holds(&self, y: u16, heads: &[Head]) -> Result<(), String> {
        let width = self.size.1;
        let empty = |mut columns: std::ops::Range<u16>| {
            let text = columns.find_map(|x| match self.held(y, x) {
                Held::Unwritten | Held::Blank => None,
                held => Some((x, held)),
            });
            text.map_or(Ok(()), |(x, held)| {
                Err(format!("row {y} column {x}: {held:?}, expected it empty"))
            })
        };
        let mut x = 0;
        for (at, text, span) in heads {
            empty(x..*at)?;
            let columns = self.columns_of(y, *at, text)?;
            if columns != *span {
                return Err(format!(
                    "row {y} column {at}: the terminal holds {text:?} in {columns} columns, expected {span}"
                ));
            }
            x = at + span;
            if x > width {
                return Err(format!("row {y}: {text:?} ends at {x} of {width}"));
            }
        }
        empty(x..width)
    }

    /// Wherever the frame wrote `cluster` at `(y, at)`, the terminal's cursor was `span` columns on directly after the
    /// cluster's bytes. A cursor that wrote the last column waits behind it: column `width`.
    fn cursor_after(&self, y: u16, at: u16, cluster: &Cluster) -> Result<(), String> {
        let (text, want) = (&cluster.text, (y, at + cluster.span));
        let mut here = self
            .written
            .iter()
            .filter(|w| w.at == (y, at) && w.text == *text)
            .peekable();
        if here.peek().is_none() {
            return Err(format!(
                "the frame never wrote {text:?} at row {y} column {at}"
            ));
        }
        here.find(|w| w.after != want).map_or(Ok(()), |w| {
            Err(format!(
                "directly after the bytes of {text:?} at row {y} column {at} the cursor is at {:?}, expected {want:?}",
                w.after
            ))
        })
    }
}

/// One layer's look at a row.
type Holds<'a> = &'a dyn Fn(u16, &[Head]) -> Result<(), String>;

/// What each layer has against `case`, whose first row is `y`; `None` where a layer accepts it.
fn judge(
    case: &Case,
    y: u16,
    screen: &Screen,
    pane: Option<&Pane>,
) -> Vec<(&'static str, Option<String>)> {
    let rows = case.rows(screen.size.1);
    let every = |holds: Holds| {
        (y..)
            .zip(&rows)
            .find_map(|(y, heads)| holds(y, heads).err())
    };
    let (down, at) = case.at;
    let row = y + u16::try_from(down).unwrap_or(u16::MAX);
    let mut layers = vec![
        ("cells", every(&|y, heads| screen.holds(y, heads))),
        ("cursor", screen.cursor_after(row, at, &case.cluster).err()),
    ];
    if let Some(pane) = pane {
        let width = screen.size.1;
        layers.push(("pane", every(&|y, heads| pane.holds(y, width, heads))));
    }
    layers
}

/// `case` as it is on every layer, and with a span one column too small and too large on none: what each said against
/// those two.
fn accepted(case: &Case, y: u16, screen: &Screen, pane: Option<&Pane>) -> Result<Value, String> {
    let named = |by: i16, layer: &str, what: &str| {
        format!(
            "{} ({}, {} columns{}, {} cells before it), {layer}: {what}",
            case.name,
            case.cluster.text.escape_unicode(),
            case.cluster.span,
            if by == 0 {
                String::new()
            } else {
                format!(" judged with a span {by:+}")
            },
            case.before
        )
    };
    for (layer, against) in judge(case, y, screen, pane) {
        if let Some(problem) = against {
            return Err(named(0, layer, &problem));
        }
    }
    let mut refused = serde_json::Map::new();
    for by in [-1, 1] {
        let mut said = serde_json::Map::new();
        for (layer, against) in judge(&case.off(by), y, screen, pane) {
            let Some(problem) = against else {
                return Err(named(by, layer, "accepted"));
            };
            said.insert(layer.to_owned(), json!(problem));
        }
        refused.insert(format!("{by:+}"), Value::Object(said));
    }
    Ok(Value::Object(refused))
}

/// The terminal's size changed from `was` to `size` when it had got `mark` bytes: hoh, and tmux, draw every row again.
struct Redraw {
    was: (u16, u16),
    mark: usize,
    size: (u16, u16),
}

impl Redraw {
    fn new(client: &Client, was: (u16, u16), size: (u16, u16)) -> R<Self> {
        client.pty.drained(WAIT)?;
        let mark = client.pty.output().len();
        client.pty.resize(size.0, size.1)?;
        Ok(Self { was, mark, size })
    }
}

/// The tmux pane's own rows (trailing blanks it wrote kept) and cursor `(row, column)`.
struct Pane {
    rows: Vec<String>,
    cursor: (u16, u16),
}

impl Pane {
    fn of(client: &Client, width: u16) -> R<Option<Self>> {
        let Some(sup) = &client.supervision else {
            return Ok(None);
        };
        let Some(state) = sup.tmux(&[
            "display-message",
            "-p",
            "-t",
            "s3b:0.0",
            "#{pane_width} #{pane_height} #{cursor_y} #{cursor_x}",
        ])?
        else {
            return Ok(None);
        };
        let n: Vec<u16> = state
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        let [w, h, y, x] = n[..] else {
            return Err(format!("tmux pane state {state:?}").into());
        };
        if (w, h) != (width, ROWS) {
            return Err(format!("the pane is {w}x{h}, the terminal {width}x{ROWS}").into());
        }
        let rows = sup
            .tmux(&["capture-pane", "-p", "-N", "-t", "s3b:0.0"])?
            .ok_or("capture-pane")?;
        Ok(Some(Self {
            rows: rows.lines().map(str::to_owned).collect(),
            cursor: (y, x),
        }))
    }

    /// Every head at its columns of row `y` and blanks everywhere else, counted in tmux's own cells: `-N` prints one
    /// blank for each cell of the line that nobody wrote and nothing for the second half of a wide one, and tmux keeps
    /// a line a quarter, half or all of the pane wide (tmux 3.6 grid.c, `grid_expand_line`). So a head tmux holds in
    /// another number of columns leaves a row of a length it never has.
    fn holds(&self, y: u16, width: u16, heads: &[Head]) -> Result<(), String> {
        let got = self.rows.get(usize::from(y)).map_or("", String::as_str);
        let (mut rest, mut x) = (got, 0);
        for (at, text, span) in heads {
            let gap = " ".repeat(usize::from(at.saturating_sub(x)));
            rest = rest
                .strip_prefix(gap.as_str())
                .and_then(|rest| rest.strip_prefix(text.as_str()))
                .ok_or_else(|| {
                    format!("pane row {y}: {got:?}, expected {text:?} at column {at}")
                })?;
            x = at + span;
        }
        if rest.chars().any(|c| c != ' ') {
            return Err(format!(
                "pane row {y}: {rest:?} from column {x}, expected blanks"
            ));
        }
        let columns = usize::from(x) + rest.len();
        if ![width / 4, width / 2, width]
            .map(usize::from)
            .contains(&columns)
        {
            return Err(format!(
                "pane row {y}: {} blanks behind column {x} make {columns} columns; tmux keeps a line {}, {} or {width}",
                rest.len(),
                width / 4,
                width / 2
            ));
        }
        Ok(())
    }
}

/// The pane's answer to `CSI 6n` where hoh left the cursor, asked on the application's terminal while the application is stopped, so that the
/// answer is read here and not by it. `(row, column)` from zero. Only tmux answers there.
fn pane_dsr(client: &Client) -> R<(u16, u16)> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use std::io::{Read, Write};
    client.wait_for_input()?;
    let _stopped = Stopped::new(client)?;
    let slave = std::fs::read_link(format!("/proc/{}/fd/1", client.app_pid))?;
    let mut tty = std::os::unix::fs::OpenOptionsExt::custom_flags(
        std::fs::OpenOptions::new().read(true).write(true),
        rustix::fs::OFlags::NOCTTY.bits().try_into()?,
    )
    .open(&slave)?;
    tty.write_all(b"\x1b[6n")?;
    let end = Instant::now() + WAIT;
    let mut got = Vec::new();
    while !got.ends_with(b"R") {
        if Instant::now() >= end {
            return Err(format!("no answer to CSI 6n: {got:?}").into());
        }
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: 50_000_000,
        };
        if poll(&mut [PollFd::new(&tty, PollFlags::IN)], Some(&tick))? == 0 {
            continue;
        }
        let mut buf = [0u8; 32];
        let n = tty.read(&mut buf)?;
        got.extend_from_slice(&buf[..n]);
    }
    let text = String::from_utf8(got)?;
    let (row, col) = text
        .strip_prefix("\x1b[")
        .and_then(|t| t.strip_suffix('R'))
        .and_then(|t| t.split_once(';'))
        .ok_or_else(|| format!("answer to CSI 6n: {text:?}"))?;
    Ok((row.parse::<u16>()? - 1, col.parse::<u16>()? - 1))
}

/// Ask again until it holds: the outer terminal (and tmux) may still be drawing the frame. The last problem is the error.
fn settled<T>(mut check: impl FnMut() -> R<Result<T, String>>) -> R<T> {
    let end = Instant::now() + WAIT;
    loop {
        match check()? {
            Ok(value) => return Ok(value),
            Err(problem) if Instant::now() >= end => return Err(problem.into()),
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
    }
}

/// Every case of one input on every layer ([`accepted`]); what was captured per case, and the bytes it was judged from.
fn check_body(
    client: &Client,
    redraw: &Redraw,
    head: &str,
    cases: &[Case],
    picked: &Clusters,
) -> R<(Value, Value)> {
    let (rows, width) = redraw.size;
    settled(|| {
        let stream = Stream::of(client, redraw);
        let screen = stream.replay(&picked.texts())?;
        let pane = Pane::of(client, width)?;
        let shown = |why: String| {
            let rows: Vec<String> = (0..rows).map(|y| screen.row(y)).collect();
            format!("{width} columns: {why}\n{}", rows.join("\n"))
        };
        let Some(start) = (0..rows).find(|y| screen.row(*y) == head) else {
            return Ok(Err(shown(format!("no row {head:?}"))));
        };
        let mut y = start + 1;
        let mut captured = serde_json::Map::new();
        for case in cases {
            let refused = match accepted(case, y, &screen, pane.as_ref()) {
                Ok(refused) => refused,
                Err(problem) => return Ok(Err(shown(problem))),
            };
            captured.insert(
                case.name.clone(),
                evidence(case, y, &screen, pane.as_ref(), refused),
            );
            y += u16::try_from(case.rows(width).len())?;
        }
        let Ok(frame) = String::from_utf8(stream.frame) else {
            return Ok(Err(shown("the frame ends inside a character".into())));
        };
        let bytes = json!({"first_row": start + 1, "frame": frame, "pane": pane.map(|p| p.rows)});
        Ok(Ok((Value::Object(captured), bytes)))
    })
}

/// What was read for an accepted case: the cluster's bytes, its cells and the one behind them, the cursor directly
/// after its bytes, the pane's row, and what each layer said against the spans one off.
fn evidence(case: &Case, y: u16, screen: &Screen, pane: Option<&Pane>, refused: Value) -> Value {
    let (down, at) = case.at;
    let row = y + u16::try_from(down).unwrap_or(u16::MAX);
    let cells: Vec<String> = (at..=at + case.cluster.span)
        .map(|x| format!("{x}: {:?}", screen.held(row, x)))
        .collect();
    let after: Vec<_> = screen
        .written
        .iter()
        .filter(|w| w.at == (row, at) && w.text == case.cluster.text)
        .map(|w| w.after)
        .collect();
    json!({
        "cluster": case.cluster.text,
        "written": screen.written.iter().filter(|w| w.at == (row, at) && w.text == case.cluster.text)
            .map(|w| &w.text).collect::<Vec<_>>(),
        "bytes": case.cluster.text.bytes().map(|b| format!("{b:02x}")).collect::<String>(),
        "span": case.cluster.span,
        "at": [row, at],
        "cells": cells,
        "cursor_directly_after": after,
        "last_cell_of_the_first_row": format!("{:?}", screen.held(y, screen.size.1 - 1)),
        "rows": (y..).take(case.rows(screen.size.1).len()).map(|y| screen.row(y)).collect::<Vec<_>>(),
        "pane": pane.map(|p| p.rows.get(usize::from(row)).cloned()),
        "refused": refused,
    })
}

/// The composer's row and cursor after `heads`. The terminal's own column directly after each cluster of `picked`; and
/// hoh's column (from the classifier's spans) on the outer cursor, tmux's and its `CSI 6n` answer.
fn check_cursor(client: &Client, redraw: &Redraw, picked: &Clusters, heads: &[Head]) -> R<u16> {
    let width = redraw.size.1;
    let want = heads.iter().map(|(x, _, n)| x + n).max().unwrap_or(0);
    let row = settled(|| {
        let screen = Stream::of(client, redraw).replay(&picked.texts())?;
        let (y, x) = screen.cursor();
        let mut problem = screen.holds(y, heads).err();
        for (at, text, span) in heads {
            if picked.texts().contains(&text.as_str()) {
                let cluster = Cluster {
                    text: text.clone(),
                    span: *span,
                };
                problem = problem.or(screen.cursor_after(y, *at, &cluster).err());
            }
        }
        if x != want {
            problem = Some(format!("outer cursor {x}, hoh's {want}"));
        }
        if let Some(pane) = Pane::of(client, width)? {
            if let Err(e) = pane.holds(y, width, heads) {
                problem = Some(e);
            }
            if pane.cursor != (y, want) {
                problem = Some(format!(
                    "pane cursor {:?}, hoh's ({y}, {want})",
                    pane.cursor
                ));
            }
        }
        Ok(match problem {
            None => Ok(y),
            Some(why) => Err(format!(
                "{width} columns, composer: {why}\n{}",
                screen.row(y)
            )),
        })
    })?;
    if transport::active_kind().tmux() {
        let answer = pane_dsr(client)?;
        if answer != (row, want) {
            return Err(
                format!("{width} columns: CSI 6n {answer:?}, hoh's ({row}, {want})").into(),
            );
        }
    }
    Ok(want)
}

/// The rows `line` must take where a cluster's span is one more than the terminal's columns: its fallback (CR-028 section
/// 4 rule 4), which breaks anywhere, from the row its `<` is on.
fn narrow_rows(case: &Case) -> Vec<Vec<Head>> {
    let points: Vec<String> = case
        .cluster
        .text
        .chars()
        .map(|c| format!("U+{:04X}", u32::from(c)))
        .collect();
    let before = "x".repeat(case.before.into());
    let line = format!("{before}<{}>{RULER}", points.join(" "));
    let cells: Vec<String> = line.chars().map(String::from).collect();
    let width = usize::from(case.cluster.span - 1);
    cells
        .chunks(width)
        .skip(usize::from(case.before) / width)
        .map(|row| {
            // A blank of the fallback is a cell without text on every layer.
            (0..)
                .zip(row)
                .filter(|(_, c)| *c != " ")
                .map(|(x, c)| (x, c.clone(), 1))
                .collect()
        })
        .collect()
}

/// The terminal one column narrower than the cluster of `case`, the last line of the input: the fallback on every layer,
/// and the layouts of a terminal one column off on none.
fn check_narrow(client: &Client, redraw: &Redraw, case: &Case) -> R<Value> {
    let (rows, width) = redraw.size;
    settled(|| {
        let screen = Stream::of(client, redraw).replay(&[])?;
        let pane = Pane::of(client, width)?;
        let against = |case: &Case, start: u16| {
            (start..).zip(narrow_rows(case)).find_map(|(y, heads)| {
                screen
                    .holds(y, &heads)
                    .and_then(|()| pane.as_ref().map_or(Ok(()), |p| p.holds(y, width, &heads)))
                    .err()
            })
        };
        let Some(start) = (0..rows).find(|y| against(case, *y).is_none()) else {
            let shown: Vec<String> = (0..rows).map(|y| screen.row(y)).collect();
            return Ok(Err(format!(
                "{width} columns: no fallback of {:?}\n{}",
                case.cluster.text,
                shown.join("\n")
            )));
        };
        for by in [-1, 1] {
            if (0..rows).any(|y| against(&case.off(by), y).is_none()) {
                return Ok(Err(format!(
                    "{width} columns: the layout of a span {by:+} is accepted"
                )));
            }
        }
        let end = start + u16::try_from(narrow_rows(case).len())?;
        Ok(Ok(json!({
            "cluster": case.cluster.text,
            "span": case.cluster.span,
            "columns": width,
            "rows": (start..end).map(|y| screen.row(y)).collect::<Vec<_>>(),
        })))
    })
}

fn paste(client: &mut Client, text: &str) -> R {
    client.send(format!("\x1b[200~{text}\x1b[201~").as_bytes())
}

/// The widths and cases the platform manifest names for `path`.
fn manifest_cases(path: &str) -> R<Value> {
    let file = transport::manifest_path(&transport::platform_id()?);
    let doc: Value = serde_json::from_slice(&std::fs::read(file)?)?;
    Ok(doc["paths"][path]["last_column"].clone())
}

/// Every width on the active path, one record each.
pub(crate) fn run_last_column() -> R {
    let picked = clusters()?;
    let path = transport::active_kind().id();
    let named = manifest_cases(path)?;
    assert_eq!(
        named["columns"],
        json!(COLUMNS),
        "{path}: the manifest's widths"
    );
    let fixture = Fixture::new()?;
    for (i, width) in COLUMNS.into_iter().enumerate() {
        let started = Instant::now();
        let label = format!("width-{width}");
        let short = ROWS - 1;
        let mut client = Client::open_in(
            &fixture.world,
            &fixture.run,
            &label,
            None,
            short,
            width,
            &[],
        )?;
        let cases = cases(width, picked);
        let mut input = format!("cols{width}");
        for case in &cases {
            input.push('\n');
            input.push_str(&case.line());
        }
        paste(&mut client, &input)?;
        client.wait_draft(&input)?;
        client.send(b"\r")?;
        client.bound_count(1)?;
        fixture.sent(&input, i + 1)?;
        client.wait_draft("")?;
        let redraw = Redraw::new(&client, (short, width), (ROWS, width))?;
        let head = format!("你：cols{width}");
        let (mut captured, bytes) = check_body(&client, &redraw, &head, &cases, picked)?;
        let mut done: Vec<String> = cases.iter().map(|c| c.name.clone()).collect();

        // The prompt's blank is a cell without text.
        let mut heads: Vec<Head> = vec![(0, PROMPT.trim_end().to_owned(), 1)];
        let mut x = u16::try_from(PROMPT.len())?;
        let mut draft = String::new();
        let mut columns = serde_json::Map::new();
        for (name, cluster) in [
            ("cursor-eligible-2", &picked.eligible),
            ("cursor-safe-2", &picked.safe2),
            ("cursor-safe-4", &picked.safe4),
        ] {
            let mut seen = Vec::new();
            for text in [cluster.text.as_str(), RULER] {
                paste(&mut client, text)?;
                draft.push_str(text);
                client.wait_draft(&draft)?;
                if text == RULER {
                    heads.extend((x..).zip(RULER.chars()).map(|(x, c)| (x, c.to_string(), 1)));
                    x += u16::try_from(RULER.len())?;
                } else {
                    heads.push((x, text.to_owned(), cluster.span));
                    x += cluster.span;
                }
                seen.push(check_cursor(&client, &redraw, picked, &heads)?);
            }
            done.push(name.to_owned());
            columns.insert(name.to_owned(), json!(seen));
        }
        let last = cases.last().ok_or("no case")?;
        let narrow = last.cluster.span - 1;
        let redraw = Redraw::new(&client, (ROWS, width), (ROWS, narrow))?;
        captured["narrow-safe-4"] = check_narrow(&client, &redraw, last)?;
        done.push("narrow-safe-4".to_owned());
        client.close()?;
        let mut proof = proof::Proof::default();
        proof.equal("manifest cases", named["cases"].clone(), json!(done));
        for case in cases.iter().filter(|c| c.name.starts_with("last-column")) {
            let cluster = &case.cluster;
            let observed = &captured[&case.name];
            let drawn = observed["written"][0]
                .as_str()
                .ok_or("missing cluster on the wire")?;
            proof.equal(
                &format!("{} cluster on the wire", case.name),
                json!(cluster.text),
                json!(drawn),
            );
            let class = super::corpus::classify(drawn)?;
            let expected = hoh_width_oracle::IndependentVerdict::Decision2Eligible(cluster.span);
            proof.equal(
                &format!("{} independent classification", case.name),
                json!(format!("{expected:?}")),
                json!(format!("{class:?}")),
            );
            proof.equal(
                &format!("{} VS16", case.name),
                json!(true),
                json!(drawn.contains('\u{fe0f}')),
            );
            proof.equal(
                &format!("{} wrap column", case.name),
                json!(0),
                observed["at"][1].clone(),
            );
            proof.equal(
                &format!("{} cursor after cluster", case.name),
                json!(cluster.span),
                observed["cursor_directly_after"][0][1].clone(),
            );
        }
        proof.finish(
            path,
            &format!("last-column-{width}"),
            json!([width, input]),
            &["paste", "submit", "resize", "check rows and cursors"],
            &[
                ("redraw.json", &bytes),
                ("cases.json", &captured),
                ("cursor.json", &json!(columns)),
            ],
        )?;
        transport::record_width(&json!({
            "path": path,
            "width_columns": width,
            "cases": done,
            "captured": captured,
            "judged_from": bytes,
            "cursor_columns": columns,
            "milliseconds": u64::try_from(started.elapsed().as_millis())?,
        }))?;
    }
    Ok(())
}

#[test]
fn t07au_a_safe_two_column_cluster_cannot_prove_the_exception() -> R {
    let platform = transport::platform_id()?;
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../tests/fixtures/tui-matrix/{platform}.clusters.json"
    ));
    let doc: Value = serde_json::from_slice(&std::fs::read(file)?)?;
    selected(&doc)?;
    for name in ["eligible", "eligible_end"] {
        for other in ["safe2", "safe4"] {
            let mut changed = doc.clone();
            changed["clusters"][name] = doc["clusters"][other].clone();
            assert!(selected(&changed).is_err(), "{name} accepted {other}");
        }
    }
    Ok(())
}

/// The layouts the cases expect, checked without a terminal: each is inside the width, the last column is left empty
/// exactly where the case says so, and the clusters differ in kind.
#[test]
fn t07s4b2b_the_last_column_cases_say_what_they_mean() -> R {
    transport::enforce_if_matrix();
    let picked = clusters()?;
    assert_eq!(
        (picked.eligible.span, picked.safe2.span, picked.safe4.span),
        (2, 2, 4)
    );
    assert_ne!(picked.eligible.text, picked.eligible_end.text);
    println!(
        "eligible {:?} {:?}, safe {:?} {:?}",
        picked.eligible, picked.eligible_end, picked.safe2, picked.safe4
    );
    assert!(COLUMNS.contains(&COLS));
    for width in COLUMNS {
        let cases = cases(width, picked);
        assert_eq!(cases.len(), 14);
        for case in &cases {
            let rows = case.rows(width);
            let ends: Vec<u16> = rows
                .iter()
                .map(|r| r.iter().map(|(x, _, n)| x + n).max().unwrap_or(0))
                .collect();
            assert!(
                ends.iter().all(|end| *end <= width),
                "{}: {ends:?}",
                case.name
            );
            assert_eq!(text_of(&rows.concat()), case.line(), "{}", case.name);
            let full = case.name.starts_with("exact-fit");
            assert_eq!(ends[0] == width, full, "{}: {ends:?}", case.name);
        }
        let rows: usize = cases.iter().map(|c| c.rows(width).len()).sum();
        assert!(rows + 10 < ROWS.into(), "{rows} rows do not fit");
    }
    Ok(())
}

/// The prefixes come from the clusters' spans: other tables may choose clusters of other spans.
#[test]
fn t07s4b2b_the_last_column_cases_follow_the_spans() -> R {
    transport::enforce_if_matrix();
    let cluster = |text: &str, span| Cluster {
        text: text.into(),
        span,
    };
    let picked = Clusters {
        eligible: cluster("e", 3),
        eligible_end: cluster("f", 4),
        safe2: cluster("g", 5),
        safe4: cluster("h", 6),
    };
    for case in cases(80, &picked) {
        let end = case.before + case.cluster.span;
        let want = match &case.name {
            name if name.starts_with("exact-fit") => 80,
            name if name.starts_with("one-over") => 81,
            _ => 79 + case.cluster.span,
        };
        assert_eq!(end, want, "{}", case.name);
    }
    Ok(())
}

/// One path's committed frame: the bytes its terminal got, the row the cases begin at, and tmux's rows.
struct Recorded {
    path: String,
    first_row: u16,
    stream: Stream,
    pane: Option<Pane>,
}

fn recorded() -> R<Vec<Recorded>> {
    let platform = transport::platform_id()?;
    let file = transport::manifest_path(&format!("{platform}.last-column-streams"));
    let doc: Value = serde_json::from_slice(&std::fs::read(file)?)?;
    let size = (ROWS, 80);
    assert_eq!(
        (&doc["rows"], &doc["columns"]),
        (&json!(size.0), &json!(size.1))
    );
    let mut all = Vec::new();
    for path in hoh_terminal_width::PATHS {
        let on = &doc["paths"][path];
        let pane: Option<Vec<String>> = serde_json::from_value(on["pane"].clone())?;
        assert_eq!(pane.is_some(), path.ends_with("tmux"), "{path}");
        all.push(Recorded {
            path: path.to_owned(),
            first_row: serde_json::from_value(on["first_row"].clone())?,
            stream: Stream {
                before: Vec::new(),
                was: size,
                frame: on["frame"].as_str().ok_or("frame")?.into(),
                size,
            },
            pane: pane.map(|rows| Pane {
                rows,
                cursor: (0, 0),
            }),
        });
    }
    Ok(all)
}

/// `cases` with the row each begins at.
fn placed(cases: Vec<Case>, first_row: u16, width: u16) -> Vec<(u16, Case)> {
    let mut y = first_row;
    let place = |case: Case| {
        let at = y;
        y += u16::try_from(case.rows(width).len()).unwrap_or(u16::MAX);
        (at, case)
    };
    cases.into_iter().map(place).collect()
}

/// The judge on what the four paths' terminals really got: every case, with and without the ruler, is accepted as it is,
/// and with a span one too small and one too large refused by every layer on its own (T07B1-R-150).
#[test]
fn t07s4b2b_every_layer_refuses_a_span_one_off_in_every_case() -> R {
    transport::enforce_if_matrix();
    let picked = clusters()?;
    for on in recorded()? {
        let screen = on.stream.replay(&picked.texts())?;
        for (y, case) in placed(cases(80, picked), on.first_row, 80) {
            let refused = accepted(&case, y, &screen, on.pane.as_ref())
                .map_err(|e| format!("{}: {e}", on.path))?;
            let layers = if on.pane.is_some() { 3 } else { 2 };
            for by in ["-1", "+1"] {
                assert_eq!(refused[by].as_object().map(|l| l.len()), Some(layers));
            }
            println!(
                "{} {}: -1 and +1 refused by {layers} layers",
                on.path, case.name
            );
        }
    }
    Ok(())
}

/// A terminal that draws the head in one column where hoh and the tables say two: hoh moves the cursor to where it
/// wants the rest, so only the head's own cells, the cursor directly after it and the length of tmux's row tell.
#[test]
fn t07s4b2b_a_head_the_terminal_draws_narrower_is_refused() -> R {
    transport::enforce_if_matrix();
    let mut picked = clusters()?.clone();
    let real = std::mem::replace(&mut picked.eligible.text, "^".into());
    for mut on in recorded()? {
        let frame = String::from_utf8(on.stream.frame)?;
        assert!(frame.contains(&real) && !frame.contains('^'), "{}", on.path);
        on.stream.frame = frame.replace(&real, "^").into();
        for row in on.pane.iter_mut().flat_map(|p| &mut p.rows) {
            // The column hoh meant the head to have stays a cell nobody wrote.
            *row = row.replace(&real, "^ ");
        }
        let screen = on.stream.replay(&picked.texts())?;
        for (y, case) in placed(cases(80, &picked), on.first_row, 80) {
            if case.cluster.text != "^" {
                continue;
            }
            for (layer, against) in judge(&case, y, &screen, on.pane.as_ref()) {
                assert!(against.is_some(), "{} {}: {layer}", on.path, case.name);
            }
        }
    }
    Ok(())
}

/// Nothing an earlier frame left passes for this one's: neither a whole right frame before one that drew nothing, nor
/// the cells of a row that this frame did not blank.
#[test]
fn t07s4b2b_what_an_earlier_frame_left_is_refused() -> R {
    transport::enforce_if_matrix();
    let picked = clusters()?;
    for on in recorded()? {
        let frame = String::from_utf8(on.stream.frame)?;
        let kept = frame
            .replace("\x1b[2J", "")
            .replace("\x1b[K", "")
            .replace("\x1b[J", "");
        assert_ne!(kept, frame, "{}: the frame blanks its rows", on.path);
        for (before, frame) in [(frame, String::new()), (String::new(), kept)] {
            let stream = Stream {
                before: before.into(),
                frame: frame.into(),
                ..on.stream
            };
            let screen = stream.replay(&picked.texts())?;
            let (y, case) = placed(cases(80, picked), on.first_row, 80).remove(0);
            let against = judge(&case, y, &screen, None).remove(0).1;
            assert!(
                against.as_ref().is_some_and(|e| e.contains(LEFT)),
                "{}: {against:?}",
                on.path
            );
        }
    }
    Ok(())
}

pub(super) mod proof {
    //! A case publishes its comparisons last. Only the fixed names supplied by the
    //! matrix are path components. Without an evidence directory the checks still run.
    use crate::{pty::R, world::sha256_hex};
    use serde_json::{Value, json};
    use std::path::PathBuf;

    #[derive(Default)]
    pub(in crate::keyboard) struct Proof {
        assertions: Vec<Value>,
        frame: Option<usize>,
    }

    impl Proof {
        pub(in crate::keyboard) fn frame(&mut self, n: usize) {
            self.frame = Some(n);
        }

        pub(in crate::keyboard) fn equal(&mut self, what: &str, expected: Value, seen: Value) {
            let what = match self.frame {
                Some(n) => format!("frame {n} {what}"),
                None => what.to_owned(),
            };
            self.assertions.push(json!({
                "what":what, "expected":expected, "seen":seen, "ok":expected==seen
            }));
        }

        pub(in crate::keyboard) fn finish(
            self,
            path: &str,
            case: &str,
            inputs: Value,
            actions: &[&str],
            raw: &[(&str, &Value)],
        ) -> R {
            assert!(!self.assertions.is_empty() && !raw.is_empty());
            if let Some(root) = std::env::var_os("HOH_EVIDENCE_DIR") {
                let dir = PathBuf::from(root)
                    .join("test-015-01")
                    .join(path)
                    .join(case);
                std::fs::create_dir_all(&dir)?;
                let write = |file: &str, data: &Value| -> R<Value> {
                    let bytes = serde_json::to_vec(data)?;
                    let tmp = dir.join(format!(".{file}.part"));
                    std::fs::write(&tmp, &bytes)?;
                    std::fs::rename(tmp, dir.join(file))?;
                    Ok(json!({"name":file, "bytes":bytes.len(), "sha256":sha256_hex(&bytes)}))
                };
                let files = raw
                    .iter()
                    .map(|(file, data)| write(file, data))
                    .collect::<R<Vec<_>>>()?;
                write(
                    "record.json",
                    &json!({
                        "test":"test-015-01","path":path,"case":case,"source":"product",
                        "inputs":inputs,"actions":actions,"assertions":self.assertions,"files":files
                    }),
                )?;
            }
            for a in &self.assertions {
                if a["ok"] != true {
                    return Err(format!("{path} {case}: {a}").into());
                }
            }
            Ok(())
        }
    }
}

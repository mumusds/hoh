//! M4-T07 S4b-2 2b-1, B3: the last column and the exact fit on the four paths, on the rows a real `hoh` draws
//! (CR-048 decision 2 proof 2; CR048-001). Run by `tui_matrix` as `test_015_01_<path>` in the tui-pty check only.
//!
//! For every width of [`COLUMNS`] one client sends one input whose lines put a cluster
//! - where one column is left (`last-column`): the whole cluster is on the next row and the last column stays empty;
//! - where exactly its span is left (`exact-fit-*`): it takes the row's last cells and what follows starts a new row;
//! - where one column less than its span is left (`one-over-*`): it moves whole to the next row;
//!
//! each without and with the ruler `0123456789` behind it. The clusters and their spans are the independent
//! classifier's choice from the committed tables (`tools/width-oracle`), never a list here or the product's
//! `Intersection`: `width_oracle.rs` in hoh-client makes it and holds the committed file to it, and this module takes
//! that file only for the very tables it was made from.
//!
//! Layers: the cells of the outer terminal (vt100); under tmux also the pane's rows (`capture-pane -N`) and its cursor.
//! hoh moves the cursor before whatever follows a head of several columns, so a terminal that gives the head another
//! span shows a gap or a lost character in those rows. The cursor is compared where hoh shows one, in the composer:
//! the column computed from the classifier's spans, the outer cursor, tmux's, and the pane's answer to `CSI 6n`. On the
//! direct and ssh paths the outer terminal is this test's own vt100: it would answer `CSI 6n` with the same cursor, so
//! no answer of its own is claimed there.

use super::{COLS, Client, Fixture, Stopped, WAIT, transport, world};
use crate::pty::R;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const COLUMNS: [u16; 3] = [80, 120, 180];
const ROWS: u16 = 50;
const RULER: &str = "0123456789";
const PROMPT: &str = "> ";

#[derive(Clone, Debug)]
struct Cluster {
    text: String,
    span: u16,
}

/// The clusters of the cases: a decision-2 eligible one, and rule-3 safe ones of two and four columns.
struct Clusters {
    eligible: Cluster,
    /// The last eligible item of the tables, for the last column only.
    eligible_end: Cluster,
    safe2: Cluster,
    safe4: Cluster,
}

fn clusters() -> R<&'static Clusters> {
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
    let cluster = |name: &str| -> R<Cluster> {
        let chosen = &doc["clusters"][name];
        Ok(Cluster {
            text: chosen["text"].as_str().ok_or("cluster text")?.to_owned(),
            span: chosen["span"].as_u64().ok_or("cluster span")?.try_into()?,
        })
    };
    Ok(Clusters {
        eligible: cluster("eligible")?,
        eligible_end: cluster("eligible_end")?,
        safe2: cluster("safe2")?,
        safe4: cluster("safe4")?,
    })
}

/// One line of the input: `before` ASCII cells, the cluster, then the ruler or nothing; and where the cluster must be
/// (row within the line, column), written down per case, not computed by a wrapping routine.
struct Case {
    name: String,
    before: u16,
    cluster: Cluster,
    ruler: bool,
    at: (usize, u16),
}

fn cases(width: u16, picked: &Clusters) -> Vec<Case> {
    let mut cases = Vec::new();
    for ruler in [false, true] {
        let tail = if ruler { "-ruler" } else { "" };
        let mut add = |name: &str, before: u16, cluster: &Cluster, at| {
            cases.push(Case {
                name: format!("{name}{tail}"),
                before,
                cluster: cluster.clone(),
                ruler,
                at,
            });
        };
        add("last-column", width - 1, &picked.eligible, (1, 0));
        add("last-column-end", width - 1, &picked.eligible_end, (1, 0));
        add(
            "exact-fit-eligible-2",
            width - 2,
            &picked.eligible,
            (0, width - 2),
        );
        add("exact-fit-safe-2", width - 2, &picked.safe2, (0, width - 2));
        add("exact-fit-safe-4", width - 4, &picked.safe4, (0, width - 4));
        add("one-over-safe-2", width - 1, &picked.safe2, (1, 0));
        add("one-over-safe-4", width - 3, &picked.safe4, (1, 0));
    }
    cases
}

/// A head: where it starts, its text, its columns.
type Head = (u16, String, u16);

impl Case {
    fn line(&self) -> String {
        let ruler = if self.ruler { RULER } else { "" };
        format!(
            "{}{}{ruler}",
            "x".repeat(self.before.into()),
            self.cluster.text
        )
    }

    /// The rows this line must take in a terminal of `width` columns.
    fn rows(&self, width: u16) -> Vec<Vec<Head>> {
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

/// What the outer terminal shows: its cells and its cursor.
struct Outer(vt100::Parser);

impl Outer {
    fn of(client: &Client, width: u16) -> R<Self> {
        let size = |n: u16| std::num::NonZeroU16::new(n).ok_or("a terminal has a size");
        let mut parser = vt100::Parser::new(size(ROWS)?, size(width)?, 0);
        parser.process(&client.pty.output());
        Ok(Self(parser))
    }

    fn cell(&self, y: u16, x: u16) -> String {
        self.0
            .screen()
            .cell(y, x)
            .map(|c| c.contents().to_owned())
            .unwrap_or_default()
    }

    fn row(&self, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| self.cell(y, x))
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    fn cursor(&self) -> (u16, u16) {
        self.0.screen().cursor_position()
    }

    /// Every head at its columns, and nothing in any other column of the row.
    fn holds(&self, y: u16, width: u16, heads: &[Head]) -> Result<(), String> {
        let mut x = 0;
        for (at, text, span) in heads {
            for gap in x..*at {
                let got = self.cell(y, gap);
                if !got.trim().is_empty() {
                    return Err(format!("row {y} column {gap}: {got:?}, expected it empty"));
                }
            }
            let got: String = (*at..at + span).map(|x| self.cell(y, x)).collect();
            if got != *text || self.cell(y, *at).is_empty() {
                return Err(format!(
                    "row {y} columns {at}..{}: {got:?}, expected {text:?}",
                    at + span
                ));
            }
            x = at + span;
        }
        for rest in x..width {
            let got = self.cell(y, rest);
            if !got.trim().is_empty() {
                return Err(format!("row {y} column {rest}: {got:?}, expected it empty"));
            }
        }
        Ok(())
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

    fn holds(&self, y: u16, width: u16, heads: &[Head]) -> Result<(), String> {
        let got = self.rows.get(usize::from(y)).map_or("", String::as_str);
        let want = text_of(heads);
        let used: u16 = heads.iter().map(|(_, _, n)| n).sum();
        let rest = got.strip_prefix(want.as_str());
        match rest {
            Some(rest)
                if rest.chars().all(|c| c == ' ')
                    && usize::from(used) + rest.len() <= usize::from(width) =>
            {
                Ok(())
            }
            _ => Err(format!("pane row {y}: {got:?}, expected {want:?}")),
        }
    }
}

/// The pane's answer to `CSI 6n`, asked on the application's terminal while the application is stopped, so that the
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

/// Every case of one input, on every layer; the rows captured per case.
fn check_body(client: &Client, width: u16, head: &str, cases: &[Case]) -> R<Value> {
    settled(|| {
        let outer = Outer::of(client, width)?;
        let pane = Pane::of(client, width)?;
        let shown = |why: String| {
            let rows: Vec<String> = (0..ROWS).map(|y| outer.row(y, width)).collect();
            format!("{width} columns: {why}\n{}", rows.join("\n"))
        };
        let Some(start) = (0..ROWS).find(|y| outer.row(*y, width) == head) else {
            return Ok(Err(shown(format!("no row {head:?}"))));
        };
        let mut y = start + 1;
        let mut captured = serde_json::Map::new();
        for case in cases {
            let mut rows = Vec::new();
            for want in case.rows(width) {
                let held = outer.holds(y, width, &want).and_then(|()| {
                    pane.as_ref()
                        .map_or(Ok(()), |pane| pane.holds(y, width, &want))
                });
                if let Err(problem) = held {
                    return Ok(Err(shown(format!(
                        "{} ({:?}, {} columns, {} cells before it): {problem}",
                        case.name,
                        case.cluster.text.escape_unicode().to_string(),
                        case.cluster.span,
                        case.before
                    ))));
                }
                rows.push(json!({
                    "row": y,
                    "outer": outer.row(y, width),
                    "last_cell": outer.cell(y, width - 1),
                    "pane": pane.as_ref().map(|p| p.rows.get(usize::from(y)).cloned()),
                }));
                y += 1;
            }
            captured.insert(
                case.name.clone(),
                json!({"cluster": case.cluster.text, "span": case.cluster.span,
                    "at": [case.at.0, case.at.1], "rows": rows}),
            );
        }
        Ok(Ok(Value::Object(captured)))
    })
}

/// The composer's row and cursor after `heads`: hoh's column (from the classifier's spans), the outer terminal's, and
/// under tmux the pane's and its `CSI 6n` answer.
fn check_cursor(client: &Client, width: u16, heads: &[Head]) -> R<u16> {
    let want = heads.iter().map(|(x, _, n)| x + n).max().unwrap_or(0);
    let row = settled(|| {
        let outer = Outer::of(client, width)?;
        let (y, x) = outer.cursor();
        let mut problem = outer.holds(y, width, heads).err();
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
                outer.row(y, width)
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
        let mut client =
            Client::open_in(&fixture.world, &fixture.run, &label, None, ROWS, width, &[])?;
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
        let captured = check_body(&client, width, &format!("你：cols{width}"), &cases)?;
        let mut done: Vec<String> = cases.iter().map(|c| c.name.clone()).collect();

        let mut heads: Vec<Head> = (0..)
            .zip(PROMPT.chars())
            .map(|(x, c)| (x, c.to_string(), 1))
            .collect();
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
                let x = heads.last().map_or(0, |(x, _, n)| x + n);
                if text == RULER {
                    heads.extend((x..).zip(RULER.chars()).map(|(x, c)| (x, c.to_string(), 1)));
                } else {
                    heads.push((x, text.to_owned(), cluster.span));
                }
                seen.push(check_cursor(&client, width, &heads)?);
            }
            done.push(name.to_owned());
            columns.insert(name.to_owned(), json!(seen));
        }
        client.close()?;
        assert_eq!(named["cases"], json!(done), "{path}: the manifest's cases");
        transport::record_width(&json!({
            "path": path,
            "width_columns": width,
            "cases": done,
            "captured": captured,
            "cursor_columns": columns,
            "milliseconds": u64::try_from(started.elapsed().as_millis())?,
        }))?;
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

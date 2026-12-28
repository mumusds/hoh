//! AC-015-05 and AC-064-02 (M4-T10 S2-C C1): one attach to a Run with one large Tool block, scenario `t10-block`. The plan
//! holds public expectations only (the producer's rule and its marker rows); this program owns every key, clock and
//! predicate. The PTY run and the replay execute it over Section's Env, as they do T05's.
//!
//! The session: the reaches in Focus, then in Workspace (the block opened in fullscreen; FIRST and LAST by Home and End;
//! FIRST, MIDDLE and LAST by the block search; one round trip of pages from MIDDLE), then for each size a bounded burst of
//! events with the plan's inputs on an absolute schedule, one per [`PACE_NS`]. The latency of an input runs from its `input`
//! line, written just before its bytes: the schedule says when an input is sent, never when it counts. A send later than
//! its slot is seen in the journal (the slot is computed from the first paced input's line); it is never sent again.
//!
//! A step's class is fixed by its key ([`KEYS`]), before the run: `reach` steps move to a place and are never an input
//! sample, however fast; every other key is an input sample, however slow. A search key is an input: its sample ends at
//! the first screen that shows that key's own effect (the prompt, the query so far, the status the client draws for the
//! query); the hit it leads to is a reach, a `sight` line of the frame that shows it (lead ruling Q6).
use super::{
    Env, MS, Opts, Predicate, R, SECOND, Section, Size, Stop, burst_file, holds, names_run,
};
use crate::screen::{End, Frame, editor_text};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) const NAME: &str = "t10-block";
pub(super) const SIZES: [Size; 2] = [
    Size { cols: 80, rows: 24 },
    Size {
        cols: 180,
        rows: 40,
    },
];
/// The input schedule's step (plan 3.4, Q4, Q9).
const PACE_NS: i64 = 30 * MS;
/// The event load's rate (events a second).
const RATE: u64 = 40;
/// A reach's own facility bound: a hit or a page that takes longer ends the run. Never an input's.
const REACH_NS: i64 = 60 * SECOND;
/// After a late input in a burst: how long the state it leads to may still take. Nothing is sent meanwhile.
const LATE_NS: i64 = 5 * SECOND;
/// Between two looks at a file the orchestrator writes: what comes on the screen meanwhile is parsed as it comes.
const LOOK_NS: i64 = 10 * MS;
/// The bytes of a producer row (fixtures/tool20.py `_body`).
const ROW: u64 = 64;
/// One unit of the paced inputs: three characters, their three erasures, the list, a page there and back, the editor.
const UNIT: usize = 10;
/// One unit in this many has its edit's anchor seen before and after.
const EDIT_EVERY: usize = 10;

/// Every key of the scenario with its class (tui_rules.T10_KEYS, the same table: tests/bundle/test_m4measure_tui.py).
pub(super) const KEYS: [(&str, &str); 15] = [
    ("paced_type", "paced"),
    ("paced_erase", "paced"),
    ("paced_scope", "paced"),
    ("paced_page", "paced"),
    ("find", "input"),
    ("query", "input"),
    ("ask", "input"),
    ("reach_scope", "reach"),
    ("reach_select", "reach"),
    ("reach_open", "reach"),
    ("reach_edge", "reach"),
    ("reach_page", "reach"),
    ("reach_back", "reach"),
    ("reach_palette", "reach"),
    ("reach_enter", "reach"),
];

fn is_reach(key: &str) -> bool {
    KEYS.iter().any(|(k, class)| *k == key && *class == "reach")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    scenario: String,
    exec_id: String,
    project: String,
    run_id: String,
    /// The role whose session holds the block: Focus's member.
    reader_role: String,
    block_id: String,
    bytes: u64,
    nonce: String,
    /// The paced inputs of each size.
    inputs: usize,
    markers: [Marker; 3],
    classes: BTreeMap<String, String>,
}

/// A marker with the rows the producer wrote around it: `hit`, what the screen shows from its first byte on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    name: String,
    text: String,
    offset: u64,
    hit: Vec<String>,
}

const MARKERS: [&str; 3] = ["first", "middle", "last"];

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

/// The producer's row `i` of a body of `bytes`, without its LF (tool20.py `_body`): the driver's own copy of the rule,
/// never read from the product.
fn row(bytes: u64, nonce: &str, i: u64) -> String {
    let letters = |from: u64, n: usize| -> String {
        (0..n as u64)
            .map(|k| char::from(b'a' + u8::try_from((from + k) % 26).unwrap_or(0)))
            .collect()
    };
    let last = bytes / ROW - 1;
    if i == 0 {
        let marker = format!("M4T10-FIRST-{nonce}");
        let from = marker.len() - 24;
        return format!("{marker}{}", letters(from as u64, 39 - from));
    }
    let mut text = format!("{i:010} {}", letters(i % 26, 52));
    if i == last {
        let marker = format!("M4T10-LAST-{nonce}");
        text.truncate(64 - marker.len());
        text.push_str(&marker);
    } else if i == bytes / 2 / ROW {
        let marker = format!("M4T10-MIDDLE-{nonce}");
        text.replace_range(..marker.len(), &marker);
    }
    text
}

impl Plan {
    pub(super) fn parse(raw: &[u8]) -> R<Self> {
        // The original bytes, so a duplicate member cannot hide behind a Value.
        let plan: Self = serde_json::from_slice(raw)?;
        let hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if plan.scenario != NAME
            || ![&plan.exec_id, &plan.project, &plan.run_id, &plan.reader_role]
                .iter()
                .all(|s| valid_id(s))
            || !valid_id(&plan.block_id)
            || plan.block_id.contains('·')
            || plan.nonce.len() != 16
            || !hex(&plan.nonce)
            // The component's block and the release one.
            || !matches!(plan.bytes, 0x0050_0000 | 0x0640_0000)
            || !matches!(plan.inputs, 40 | 1000)
        {
            return Err("invalid T10 plan".into());
        }
        // The class of every key is the driver's: a plan that says another one is refused before the run.
        if plan.classes.len() != KEYS.len()
            || !KEYS
                .iter()
                .all(|(key, class)| plan.classes.get(*key).map(String::as_str) == Some(*class))
        {
            return Err("invalid T10 class table".into());
        }
        let last = plan.bytes / ROW - 1;
        for (marker, name) in plan.markers.iter().zip(MARKERS) {
            let text = format!("M4T10-{}-{}", name.to_uppercase(), plan.nonce);
            let end = plan.bytes - text.len() as u64;
            let (offset, hit) = match name {
                "first" => (0, vec![plan.row(0), plan.row(1)]),
                "middle" => {
                    let at = plan.bytes / 2 / ROW;
                    (at * ROW, vec![plan.row(at), plan.row(at + 1)])
                }
                _ => (
                    end,
                    vec![plan.row(last).split_off(usize::try_from(end % ROW)?)],
                ),
            };
            if marker.name != name
                || marker.text != text
                || marker.offset != offset
                || marker.hit != hit
            {
                return Err(format!("invalid T10 {name} expectation").into());
            }
        }
        Ok(plan)
    }

    fn row(&self, i: u64) -> String {
        row(self.bytes, &self.nonce, i)
    }

    /// The events of one burst: enough to cover the inputs' schedule with a tail. The component's 40 inputs get 10 s, not the
    /// 1.2 s of their schedule: a debug build on a CI machine took up to 3.9 s for them.
    fn events(&self) -> u64 {
        if self.inputs == 1000 { 1300 } else { 400 }
    }

    pub(super) fn validate_options(&self, opts: &Opts, project: &Path) -> R {
        if opts.opt("scenario") != Some(NAME)
            || opts.get("run")? != self.run_id
            || project != Path::new(&self.project)
            || !opts
                .get("tui-unit")?
                .strip_prefix(&format!("hoh-m4-tui-{}-", self.exec_id))
                .is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
            || ["inputs", "sizes", "submits", "settle-ms", "bound-ms"]
                .iter()
                .any(|k| opts.given(k))
        {
            return Err("T10 options do not match the plan".into());
        }
        Ok(())
    }

    pub(super) fn types(&self, token: &[u8]) -> bool {
        self.markers.iter().any(|m| holds(m.text.as_bytes(), token))
            || holds(TYPED.as_bytes(), token)
    }
}

const TYPED: &str = "abc";
/// The product's texts the predicates read (crates/hoh-client/src/tui/app.rs, app/blocks.rs).
const EDITOR: &str = "> 焦点 editor";
const LIST: &str = "> 焦点 list";
const FULL: &str = "全屏 tool ";
const WINDOW_END: &str = "首尾";
const PALETTE: &str = "命令面板";
const MEMBERS: &str = "选择聚焦";
const PROMPT: &str = "块内搜索 · ";

fn has(f: &Frame, text: &str) -> bool {
    f.rows.iter().any(|r| r.contains(text))
}

/// The selected entries' rows: `> ` before an entry, not the scope's own marker and not the editor.
fn chosen(f: &Frame) -> Vec<&str> {
    let body = f.rows.len().saturating_sub(4);
    f.rows[..body]
        .iter()
        .filter_map(|r| r.strip_prefix('>'))
        .map(str::trim_start)
        .filter(|r| !r.is_empty() && !r.starts_with("焦点"))
        .collect()
}

fn tool_chosen(f: &Frame) -> bool {
    chosen(f).iter().any(|r| {
        r.strip_prefix('#')
            .and_then(|r| r.split_once(' '))
            .is_some_and(|(_, kind)| kind.trim_start().starts_with("public.tool_"))
    })
}

/// A member's own message row: `#N public.message`. The Workspace names the role before the number (`助手 <role> · #N`).
fn focused(f: &Frame) -> bool {
    f.rows.iter().any(|r| {
        r.trim_start_matches("> ")
            .strip_prefix('#')
            .is_some_and(|r| {
                r.trim_start_matches(|c: char| c.is_ascii_digit())
                    .trim_start()
                    .starts_with("public.message ")
            })
    })
}

/// The row of a boxed list that is selected (`│> label`).
fn boxed(f: &Frame) -> Option<&str> {
    f.rows
        .iter()
        .find_map(|r| r.strip_prefix('│')?.strip_prefix("> "))
}

/// What the screen shows of the block's body: the row of the screen it starts on, the offset in the block of the first
/// character there, how many rows follow one another by the producer's rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Body {
    at: usize,
    offset: u64,
    count: u64,
}

impl Body {
    /// The producer's row it starts on, or inside of.
    fn first(&self) -> u64 {
        self.offset / ROW
    }

    /// The producer's row after the last one shown.
    fn next(&self) -> u64 {
        self.first() + self.count
    }
}

/// The text of a row of the body, after its margin.
fn body_text(row: &str) -> Option<&str> {
    row.strip_prefix("  ")
        .or_else(|| row.trim_end().is_empty().then_some(""))
}

impl Plan {
    /// The block's id as the fullscreen header names it (wrapped at the terminal's width).
    fn header(&self, f: &Frame) -> Option<String> {
        let at = f.rows.iter().position(|r| r.starts_with(FULL))?;
        let joined = f.rows[at..].iter().take(8).cloned().collect::<String>();
        let id = joined.strip_prefix(FULL)?.split_once('·')?.0.trim_end();
        Some(id.to_owned())
    }

    fn open(&self, f: &Frame) -> bool {
        self.header(f).is_some_and(|id| id == self.block_id)
    }

    /// The body as it stands on the screen: from the row after the window line, which wraps at the terminal's width. Its
    /// first row is one of the producer's, or the tail of one with the next below it, to the byte; anything else there
    /// (the reading of a page) is no body.
    fn body(&self, f: &Frame) -> Option<Body> {
        if !self.open(f) {
            return None;
        }
        let window = format!("  正文 {} 字节", self.bytes);
        let from = f.rows.iter().position(|r| r.starts_with(&window))?;
        let mut line = String::new();
        let end = f.rows[from..].iter().take(4).position(|r| {
            line.push_str(r);
            line.ends_with(WINDOW_END)
        })?;
        let at = from + end + 1;
        let first = body_text(f.rows.get(at)?)?;
        let (i, whole) = self
            .number(first)
            .map(|i| Some((i, first.len())))
            .unwrap_or_else(|| {
                let i = self
                    .number(body_text(f.rows.get(at + 1)?)?)?
                    .checked_sub(1)?;
                let row = self.row(i);
                row.ends_with(first).then_some((i, row.len()))
            })?;
        let rest = (i + 1..self.bytes / ROW)
            .zip(&f.rows[at + 1..])
            .take_while(|(i, r)| body_text(r) == Some(self.row(*i).as_str()))
            .count() as u64;
        Some(Body {
            at,
            offset: i * ROW + (whole - first.len()) as u64,
            count: 1 + rest,
        })
    }

    /// Which row of the producer's `text` is, whole.
    fn number(&self, text: &str) -> Option<u64> {
        let digits = text
            .get(..10)
            .filter(|d| d.bytes().all(|b| b.is_ascii_digit()));
        let i = match digits {
            Some(d) => d.parse().ok()?,
            None if text == self.row(0) => 0,
            None => self.bytes / 2 / ROW,
        };
        (i < self.bytes / ROW && self.row(i) == text).then_some(i)
    }

    /// The producer's row the body starts on, when it starts on a whole one.
    fn top(&self, f: &Frame) -> Option<u64> {
        self.body(f)
            .filter(|b| b.offset.is_multiple_of(ROW))
            .map(|b| b.first())
    }

    /// The producer's rows a whole page starts on and ends before.
    fn page(&self, f: &Frame) -> Option<(u64, u64)> {
        Some((self.top(f)?, self.body(f)?.next()))
    }

    fn ends(&self, f: &Frame) -> bool {
        self.body(f)
            .is_some_and(|b| b.count > 1 && b.next() == self.bytes / ROW)
    }

    /// The hit of a search as the screen shows it: the screen row of the match and the offset the status row names.
    fn hit(&self, f: &Frame, m: &Marker) -> Option<(usize, u64)> {
        if !self.open(f) {
            return None;
        }
        let status = format!("  搜索 {} · 字节 ", m.text);
        let offset = f.rows.iter().find_map(|r| {
            r.strip_prefix(status.as_str())?
                .split(' ')
                .next()?
                .parse()
                .ok()
        })?;
        let at = f.rows.windows(m.hit.len()).position(|w| {
            w.iter()
                .zip(&m.hit)
                .all(|(r, want)| r.strip_prefix("  ") == Some(want.as_str()))
        })?;
        (offset == m.offset).then_some((at, offset))
    }
}

/// The marker's text on a screen row: from its prefix, as many characters as a marker has.
fn marker_on(row: &str, m: &Marker) -> Option<String> {
    let prefix = &m.text[..m.text.len() - 16];
    let from = row.find(prefix)?;
    row.get(from..from + m.text.len()).map(str::to_owned)
}

/// What a `sight` line says of its frame: the screen row, the text there, its offset in the block, the latest event shown.
struct Place {
    row: usize,
    text: String,
    offset: u64,
    event: u64,
}

struct Confirmation<'a> {
    input: u64,
    name: String,
    holds: Box<dyn Fn(&Frame) -> bool + 'a>,
    stable: bool,
}

struct Script<'a, 's, 'e, E: Env> {
    plan: &'a Plan,
    section: &'s mut Section<'e, E>,
    last: Option<Confirmation<'a>>,
    /// The frames from the last input's hit on, with their lines' seqs: what a sight may be of.
    seen: Vec<(Frame, u64)>,
    view: &'static str,
    draft: &'static str,
    /// Inside a burst: a late input is recorded, and the script goes on.
    loaded: bool,
}

impl<'a, E: Env> Script<'a, '_, '_, E> {
    fn frame(&self) -> R<&Frame> {
        self.section
            .screen
            .frame()
            .ok_or_else(|| "no completed frame".into())
    }

    fn take(&mut self, read: i64, bytes: &[u8]) {
        for (frame, seq, _) in self.section.feed(read, bytes) {
            if let Some(c) = &mut self.last {
                c.stable &= (c.holds)(&frame);
            }
            self.seen.push((frame, seq));
        }
    }

    /// The orchestrator's file, while the screen goes on (S3-A R1: a wait that parses nothing gives every frame drawn in it the
    /// wait's end for its time): one look at it (`Env::wait_file` with no time to wait), then the frames of [`LOOK_NS`], until
    /// it is there or `limit_ns` is over. The last input's state must hold on them as on any frame after it. What it says is
    /// `want` (`what`: whose answer), and it was there by the limit: the clock is read after each look (T10S3P1-R-106).
    fn barrier(&mut self, file: &str, limit_ns: i64, what: &str, want: &Value) -> R {
        let end = self.section.env.clock().saturating_add(limit_ns);
        loop {
            let found = match self.section.wait_file(file, 0) {
                Ok(value) => Some(value),
                Err(e) if e.is::<Stop>() => return Err(e),
                Err(_) => None,
            };
            let now = self.section.env.clock();
            if let Some(value) = found.filter(|_| now <= end) {
                if value == *want {
                    return Ok(());
                }
                return Err(Stop::Invalid(format!("wrong T10 {what} answer")).into());
            }
            if now >= end {
                return Err(format!("{file} did not appear within {limit_ns} ns").into());
            }
            let next = now.saturating_add(LOOK_NS).min(end);
            while let Some((read, bytes)) = self.section.next(next)? {
                self.take(read, &bytes);
            }
            if self.section.ended_at.is_some() {
                return Err(Stop::Invalid(format!("the TUI ended before {file}")).into());
            }
        }
    }

    /// The previous input's state holds at every completed frame since its hit, and now: its `check` line.
    fn check(&mut self) -> R {
        while let Some((read, bytes)) = self.section.next_ready() {
            self.take(read, &bytes);
        }
        if self.section.ended_at.is_some() {
            return Err(Stop::Invalid("T10 terminal ended".into()).into());
        }
        if self.section.env.term() {
            return Err(Stop::Signal.into());
        }
        let Some(c) = &self.last else {
            return self.section.check_chain("T10 attach");
        };
        let ok = c.stable && (c.holds)(self.frame()?);
        self.section
            .env
            .line("check", Some(c.input), json!({"ok": ok}));
        if ok {
            return Ok(());
        }
        Err(Stop::Invalid(format!("T10 retracted {}", c.name)).into())
    }

    /// One key: its `input` line just before its bytes, then the first completed frame at which `predicate` holds. The
    /// line's stamp, the start of its latency.
    fn act(
        &mut self,
        key: &'static str,
        bytes: &[u8],
        name: impl Into<String>,
        predicate: impl Fn(&Frame) -> bool + 'a,
    ) -> R<i64> {
        let draft = self.draft;
        let holds = move |f: &Frame| f.editor_row() == editor_text(draft) && predicate(f);
        self.send(key, name.into(), Box::new(holds), |s| {
            s.section.write_input(bytes)
        })
    }

    fn send(
        &mut self,
        key: &'static str,
        name: String,
        holds: Box<dyn Fn(&Frame) -> bool + 'a>,
        deliver: impl FnOnce(&mut Self) -> R,
    ) -> R<i64> {
        self.check()?;
        if holds(self.frame()?) {
            return Err(Stop::Invalid(format!("T10 already satisfied: {name}")).into());
        }
        let bound = if is_reach(key) {
            REACH_NS
        } else {
            self.section.start.bound_ns
        };
        let (input, start) = self.section.input_line(key, name.clone(), true);
        deliver(self)?;
        self.last = None;
        self.seen.clear();
        let deadline = start.saturating_add(bound);
        let mut hit = None;
        let mut stable = true;
        while hit.is_none()
            && let Some((read, bytes)) = self.section.next(deadline)?
        {
            for (frame, seq, at) in self.section.feed(read, &bytes) {
                if hit.is_some() {
                    stable &= holds(&frame);
                } else if holds(&frame) {
                    hit = Some((read, seq, at));
                } else {
                    continue;
                }
                self.seen.push((frame, seq));
            }
        }
        self.section.awaiting = None;
        let status = match hit {
            Some((read, ..)) if read < start => "premature",
            Some((.., visible)) if visible > deadline => "late",
            Some(_) => "seen",
            None => "timeout",
        };
        match hit {
            Some((_, seq, _)) => {
                self.section
                    .env
                    .line("outcome", Some(seq), json!({"status": status}))
            }
            None => self.section.env.line("timeout", Some(input), json!({})),
        };
        if status == "premature" {
            return Err(Stop::Invalid(format!("T10 premature {name}")).into());
        }
        let missed = status != "seen";
        self.last = Some(Confirmation {
            input,
            name: name.clone(),
            holds,
            stable,
        });
        if missed && self.loaded {
            // Recorded above, never sent again: under the load there is no quiet screen to wait for, so the state itself
            // is waited for; the chain's check follows as after any input.
            self.reached(&name)?;
        } else if missed {
            self.section.settled(input, &name)?;
            let _ = self.check();
            return Err(Stop::Required(name).into());
        }
        Ok(start)
    }

    /// After an input that timed out: its state on the screen within [`LATE_NS`]. The frames drawn before it are none of its
    /// (S2C1-R-150): a sight may be of the first one that shows it, or of a later one. A late input has them already.
    fn reached(&mut self, name: &str) -> R {
        let end = self.section.env.clock().saturating_add(LATE_NS);
        let mut held = self.last.take().ok_or("no input")?;
        while self.seen.is_empty() {
            let Some((read, bytes)) = self.section.next(end)? else {
                return Err(Stop::Invalid(format!("T10 never reached {name}")).into());
            };
            for (frame, seq, _) in self.section.feed(read, &bytes) {
                let holds = (held.holds)(&frame);
                if holds || !self.seen.is_empty() {
                    held.stable &= holds;
                    self.seen.push((frame, seq));
                }
            }
        }
        self.last = Some(held);
        Ok(())
    }

    /// The first frame since the last input's hit at which `find` finds something, within a reach's bound.
    fn sighted<T>(&mut self, name: &str, find: impl Fn(&Frame) -> Option<T>) -> R<(u64, T)> {
        let end = self.section.env.clock().saturating_add(REACH_NS);
        let mut from = 0;
        loop {
            if let Some(found) = self.seen[from..]
                .iter()
                .find_map(|(f, seq)| Some((*seq, find(f)?)))
            {
                return Ok(found);
            }
            from = self.seen.len();
            let Some((read, bytes)) = self.section.next(end)? else {
                return Err(Stop::Required(name.to_owned()).into());
            };
            self.take(read, &bytes);
        }
    }

    /// A `sight` line: what the frame `of` shows of the block.
    fn sight(&self, of: u64, via: &str, name: Option<&str>, place: &Place) {
        let what = if name.is_some() { "marker" } else { "anchor" };
        self.section.env.line(
            "sight",
            Some(of),
            json!({"what": what, "view": self.view, "via": via, "name": name, "row": place.row, "text": place.text,
                   "block": self.plan.block_id, "grapheme_offset": place.offset, "event_seq": place.event}),
        );
    }

    /// The body's place on the last completed frame, on which the last input's state holds: its first row as it stands there.
    fn anchor(&mut self, via: &str) -> R {
        let plan = self.plan;
        self.now()?;
        let found = self.seen.last().and_then(|(f, seq)| {
            let b = plan.body(f)?;
            let place = Place {
                row: b.at,
                text: body_text(&f.rows[b.at])?.to_owned(),
                offset: b.offset,
                event: f.event_seq()?,
            };
            Some((*seq, place))
        });
        let Some((of, place)) = found else {
            return Err(Stop::Required("T10 anchor".into()).into());
        };
        self.sight(of, via, None, &place);
        Ok(())
    }

    // ---- the reaches ----

    fn list(&mut self) -> R {
        if has(self.frame()?, LIST) {
            return Ok(());
        }
        self.act("reach_scope", b"\t", "list", |f| has(f, LIST))?;
        Ok(())
    }

    fn editor(&mut self) -> R {
        self.act("reach_scope", b"\t", "editor", |f| has(f, EDITOR))?;
        Ok(())
    }

    /// The Tool block selected in the list: Up from its newest entry on.
    fn pick(&mut self) -> R {
        self.list()?;
        for _ in 0..200 {
            let before: Vec<String> = chosen(self.frame()?)
                .into_iter()
                .map(str::to_owned)
                .collect();
            if tool_chosen(self.frame()?) {
                return Ok(());
            }
            self.act("reach_select", b"\x1b[A", "older entry", move |f| {
                let now = chosen(f);
                !now.is_empty() && now != before
            })?;
        }
        Err(Stop::Required("T10 Tool block in the list".into()).into())
    }

    fn open(&mut self) -> R {
        let plan = self.plan;
        self.act("reach_open", b"f", "fullscreen", |f| plan.top(f) == Some(0))?;
        Ok(())
    }

    /// Home, or End, where the first or the last marker stands.
    fn edge(&mut self, last: bool) -> R {
        let plan = self.plan;
        let marker = &plan.markers[if last { 2 } else { 0 }];
        let (bytes, name) = if last {
            (b"\x1b[F", "end")
        } else {
            (b"\x1b[H", "home")
        };
        self.act("reach_edge", bytes, name, move |f| {
            if last {
                plan.ends(f)
            } else {
                plan.top(f) == Some(0)
            }
        })?;
        let (of, place) = self.sighted(name, |f| {
            let b = plan.body(f)?;
            let (at, i) = if last {
                (b.at + usize::try_from(b.count - 1).ok()?, b.next() - 1)
            } else {
                (b.at, b.first())
            };
            let shown = f.rows.get(at)?.strip_prefix("  ")?;
            Some(Place {
                row: at,
                text: marker_on(shown, marker)?,
                offset: i * ROW + shown.find("M4T10-")? as u64,
                event: f.event_seq()?,
            })
        })?;
        self.sight(of, "page", Some(&marker.name), &place);
        Ok(())
    }

    /// One search: its keys are inputs, each seen by its own effect; its hit is a reach.
    fn search(&mut self, marker: &'a Marker) -> R {
        let plan = self.plan;
        self.act("find", b"/", "search prompt", |f| has(f, PROMPT))?;
        for n in 1..=marker.text.len() {
            let typed = format!("{PROMPT}{} · Enter", &marker.text[..n]);
            self.act(
                "query",
                &marker.text.as_bytes()[n - 1..n],
                format!("query {n}"),
                move |f| has(f, &typed),
            )?;
        }
        let status = format!("  搜索 {} · ", marker.text);
        self.act("ask", b"\r", format!("search {}", marker.name), move |f| {
            plan.open(f) && f.rows.iter().any(|r| r.starts_with(&status))
        })?;
        let (of, place) = self.sighted(&format!("hit {}", marker.name), |f| {
            let (row, offset) = plan.hit(f, marker)?;
            Some(Place {
                row,
                text: marker_on(&f.rows[row], marker)?,
                offset,
                event: f.event_seq()?,
            })
        })?;
        self.sight(of, "search", Some(&marker.name), &place);
        Ok(())
    }

    /// Pages away from where the body stands, then as many back.
    fn round_trip(&mut self) -> R {
        let plan = self.plan;
        self.anchor("round_trip")?;
        let mut tops = Vec::new();
        for _ in 0..3 {
            tops.push(self.page("reach_page")?);
        }
        for top in tops.drain(1..).rev() {
            self.act(
                "reach_page",
                b"\x1b[5~",
                format!("page back to row {top}"),
                move |f| plan.top(f) == Some(top),
            )?;
        }
        // The last one need only move the body back: where it lands is the anchor's to say, not a condition here.
        let here = plan.body(self.frame()?).ok_or("no body to page")?.offset;
        self.act(
            "reach_page",
            b"\x1b[5~",
            "page back to the start",
            move |f| plan.body(f).is_some_and(|b| b.offset < here),
        )?;
        self.anchor("round_trip")
    }

    /// One page on: the producer's row before it, where the page back returns.
    fn page(&mut self, key: &'static str) -> R<u64> {
        let plan = self.plan;
        self.check()?;
        let (top, next) = plan.page(self.frame()?).ok_or("no body to page")?;
        self.act(
            key,
            b"\x1b[6~",
            format!("page on to row {next}"),
            move |f| plan.top(f) == Some(next),
        )?;
        Ok(top)
    }

    /// The command palette's `label`, run.
    fn palette(&mut self, label: &str, done: impl Fn(&Frame) -> bool + 'a) -> R {
        self.act("reach_palette", b"\x10", "palette", |f| has(f, PALETTE))?;
        self.down_to(&format!("{label}  ["))?;
        self.act("reach_enter", b"\r", format!("run {label}"), done)?;
        Ok(())
    }

    /// Down in a boxed list until its selected row starts with `label`.
    fn down_to(&mut self, label: &str) -> R {
        for _ in 0..40 {
            let at = boxed(self.frame()?).ok_or("no selected row")?.to_owned();
            if at.starts_with(label) {
                return Ok(());
            }
            self.act("reach_select", b"\x1b[B", "next row", move |f| {
                boxed(f).is_some_and(|r| r != at)
            })?;
        }
        Err(Stop::Required(format!("T10 no row {label}")).into())
    }

    /// Focus on the block's role, its member's view shown to be that role's.
    fn focus(&mut self) -> R {
        self.palette("聚焦", |f| has(f, MEMBERS))?;
        let role = &self.plan.reader_role;
        self.down_to(&format!("{role} "))?;
        self.act("reach_enter", b"\r", "focus the member", |f| {
            !has(f, MEMBERS) && (has(f, EDITOR) || has(f, LIST))
        })?;
        let title = format!("聚焦 {role}");
        self.older(move |f| f.rows.contains(&title))?;
        // Until the member's own rows are read, a key of the list scrolls and selects nothing.
        self.sighted("T10 the member's rows", |f| focused(f).then_some(()))?;
        self.view = "focus";
        Ok(())
    }

    /// Pages toward older entries until the screen says which view this is.
    fn older(&mut self, names: impl Fn(&Frame) -> bool) -> R {
        let body = |f: &Frame| f.rows[1..f.rows.len().saturating_sub(4)].to_vec();
        for _ in 0..200 {
            if names(self.frame()?) {
                return Ok(());
            }
            let before = body(self.frame()?);
            self.act("reach_page", b"\x1b[5~", "older entries", move |f| {
                body(f) != before
            })?;
        }
        Err(Stop::Required("T10 the view's own row".into()).into())
    }

    /// Back to the Workspace from the focused member's fullscreen block.
    fn workspace(&mut self) -> R {
        let plan = self.plan;
        // One layer per Esc: the search's result, the fullscreen block, the list.
        self.act("reach_back", b"\x1b", "leave the search", |f| {
            plan.open(f) && !f.rows.iter().any(|r| r.starts_with("  搜索 "))
        })?;
        self.act("reach_back", b"\x1b", "leave fullscreen", |f| {
            !plan.open(f) && has(f, LIST)
        })?;
        self.act("reach_back", b"\x1b", "leave the list", |f| has(f, EDITOR))?;
        self.palette("工作区", |f| {
            !has(f, PALETTE) && (has(f, EDITOR) || has(f, LIST))
        })?;
        self.older(|f| {
            !focused(f)
                && f.rows
                    .iter()
                    .any(|r| r.trim_start_matches("> ").starts_with("助手 "))
        })?;
        // The Focus anchor can leave the Tool several pages above a late appender.
        self.older(|f| f.rows.iter().any(|r| r.contains(" public.tool_")))?;
        self.view = "workspace";
        self.pick()
    }

    fn reaches(&mut self) -> R {
        let [first, middle, last] = &self.plan.markers;
        self.open()?;
        self.edge(true)?;
        self.edge(false)?;
        self.search(first)?;
        self.search(middle)?;
        self.round_trip()?;
        self.search(last)
    }

    // ---- the paced inputs ----

    /// One size's inputs inside one burst (plan 3.4), from the body's first page and the editor.
    fn burst(&mut self, size: Size) -> R {
        self.section.env.write_file(
            &burst_file(size, "json"),
            &json!({"size": size.name(), "events": self.plan.events(), "rate": RATE}),
        )?;
        // The two signals order the run, no more: that the load covered the inputs is the proxy's event lines' to say
        // (tui_judge.pace_clause; S2C1-R-100, R-101).
        let answer = json!({"size": size.name()});
        self.barrier(&burst_file(size, "on"), 30 * SECOND, "burst", &answer)?;
        self.loaded = true;
        let mut origin = None;
        for k in 0..self.plan.inputs {
            if let Some(origin) = origin {
                let slot = i64::try_from(k)?
                    .saturating_mul(PACE_NS)
                    .saturating_add(origin);
                while let Some((read, bytes)) = self.section.next(slot)? {
                    self.take(read, &bytes);
                }
            }
            let start = self.paced(k)?;
            origin.get_or_insert(start);
        }
        self.check()?;
        self.loaded = false;
        self.barrier(
            &burst_file(size, "off"),
            i64::try_from(self.plan.events() / RATE)?.saturating_mul(SECOND) + 30 * SECOND,
            "burst",
            &answer,
        )?;
        Ok(())
    }

    /// The paced input `k`: its start.
    fn paced(&mut self, k: usize) -> R<i64> {
        let plan = self.plan;
        let edit = (k / UNIT).is_multiple_of(EDIT_EVERY);
        let n = k % UNIT;
        match n {
            0..=2 => {
                if n == 0 && edit {
                    self.anchor("edit")?;
                }
                self.draft = &TYPED[..=n];
                self.edit("paced_type", &TYPED.as_bytes()[n..=n], self.draft)
            }
            3..=5 => {
                self.draft = &TYPED[..5 - n];
                let start = self.edit("paced_erase", b"\x7f", self.draft)?;
                if n == 5 && edit {
                    self.anchor("edit")?;
                }
                Ok(start)
            }
            6 => self.act("paced_scope", b"\t", "list", |f| has(f, LIST)),
            7 => {
                let (_, next) = plan.page(self.frame()?).ok_or("no body to page")?;
                self.act("paced_page", b"\x1b[6~", "page on", move |f| {
                    plan.top(f) == Some(next)
                })
            }
            8 => self.act("paced_page", b"\x1b[5~", "page back", |f| {
                plan.top(f) == Some(0)
            }),
            _ => self.act("paced_scope", b"\t", "editor", |f| has(f, EDITOR)),
        }
    }

    /// What a sight may be of from here: the last completed frame, on which the last input's state holds.
    fn now(&mut self) -> R {
        self.check()?;
        if let Some(last) = self.seen.pop() {
            self.seen = vec![last];
        }
        Ok(())
    }

    fn edit(&mut self, key: &'static str, bytes: &[u8], line: &'static str) -> R<i64> {
        self.act(key, bytes, format!("editor {line}"), move |f| {
            f.end == End::ShowCup && f.cursor == f.size.cursor_after(line)
        })
    }

    /// The size's end: a quiet screen (the 300 ms rule, after the burst), then the chain's check.
    fn end(&mut self) -> R {
        let phase = self.section.phase_line.ok_or("missing T10 phase")?;
        self.check()?;
        self.section.settled(phase, "T10 end of a size")?;
        self.check()
    }

    /// Each hold gets one answer, just its id. The two holds of the narrow-to-wide transition
    /// surround the resize. The wide size has its own final idle hold.
    fn hold(&mut self, size: Size, n: u8, ask: &Value, limit_ns: i64, what: &str) -> R {
        use super::hold_file;
        let k = format!("{}-{n}", size.name());
        self.section.env.write_file(&hold_file(&k, "json"), ask)?;
        let answer = json!({"id": ask["id"]});
        self.barrier(&hold_file(&k, "on"), limit_ns, what, &answer)
    }

    /// The idle hold (plan 3.6), the scenario's last step: the driver says that it sends nothing more, and keeps the TUI until
    /// the orchestrator, who ends the load and reads the index before and after the window, says that it is over. The last
    /// input's state holds all the while.
    fn idle(&mut self) -> R {
        let ask = json!({"id": "t10-idle", "hold_ms": 0});
        // The orchestrator's time to end it: the load's Attempt to its end, the index to ready, the window itself.
        const IDLE_NS: i64 = if cfg!(test) { 2 } else { 150 } * SECOND;
        self.hold(SIZES[1], 1, &ask, IDLE_NS, "idle")?;
        self.check()
    }

    fn resize(&mut self, size: Size) -> R {
        let plan = self.plan;
        self.check()?;
        let frame = Predicate::Frame {
            size,
            line: self.draft.to_owned(),
            after_clear: Some(self.section.screen.clears()),
        };
        self.section.phase(size);
        let name = frame.text();
        let holds = move |f: &Frame| frame.holds_at(f) && plan.top(f) == Some(0);
        self.send("resize", name, Box::new(holds), move |s| {
            s.section.env.set_winsize(size, s.section.parsed)?;
            s.section.screen.resize(size)?;
            Ok(())
        })?;
        if !names_run(self.frame()?, &plan.run_id) {
            return Err(Stop::Invalid("T10 Run identity at the wide size".into()).into());
        }
        Ok(())
    }
}

impl Plan {
    pub(super) fn execute<E: Env>(&self, section: &mut Section<'_, E>) -> R {
        let mut script = Script {
            plan: self,
            section,
            last: None,
            seen: Vec::new(),
            view: "workspace",
            draft: "",
            loaded: false,
        };
        script.check()?;
        if !super::may_name_run(script.frame()?, &self.run_id) {
            return Err(Stop::Invalid("T10 attach identity".into()).into());
        }
        // The scope's marker shows once the focus has moved: from here on every screen names its scope.
        script.list()?;
        script.focus()?;
        script.pick()?;
        script.reaches()?;
        script.workspace()?;
        script.reaches()?;
        script.edge(false)?;
        script.editor()?;
        script.burst(SIZES[0])?;
        script.end()?;
        // Both ends of the transition are outside the timed bursts. Keep parsing the
        // stream through both waits, just as for a burst.
        let ask = json!({"id": "t10-resize"});
        script.hold(SIZES[0], 1, &ask, 30 * SECOND, "resize")?;
        script.resize(SIZES[1])?;
        script.hold(SIZES[0], 2, &ask, 30 * SECOND, "resize")?;
        // The search keys and the hit's own time at this size too (Q6: per size).
        script.list()?;
        script.search(&self.markers[1])?;
        script.search(&self.markers[2])?;
        script.edge(false)?;
        script.editor()?;
        script.burst(SIZES[1])?;
        script.end()?;
        script.idle()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{View, live, run_over, start_of};
    use super::super::tui_env::Live;
    use super::super::{Expect, Program, R, hold_file};
    use super::*;
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use std::os::fd::OwnedFd;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    const NONCE: &str = "0123456789abcdef";
    const BLOCK: &str = "r1-tool/attempt-1/tool/exec-1";
    const LAST: u64 = 81_919;

    /// A plan for the component's 5 MiB block, the marker rows by hand (tests/bundle/test_m4measure_t10.py has the 100 MiB
    /// ones).
    fn plan() -> Value {
        json!({
            "scenario": "t10-block", "exec_id": "x1", "project": "/p", "run_id": "r1", "reader_role": "t05reader",
            "block_id": BLOCK, "bytes": 5_242_880, "nonce": NONCE, "inputs": 40,
            "markers": [
                {"name": "first", "text": "M4T10-FIRST-0123456789abcdef", "offset": 0, "hit": [
                    "M4T10-FIRST-0123456789abcdefefghijklmnopqrstuvwxyzabcdefghijklm",
                    "0000000001 bcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyza"]},
                {"name": "middle", "text": "M4T10-MIDDLE-0123456789abcdef", "offset": 2_621_440, "hit": [
                    "M4T10-MIDDLE-0123456789abcdefcdefghijklmnopqrstuvwxyzabcdefghij",
                    "0000040961 lmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijk"]},
                {"name": "last", "text": "M4T10-LAST-0123456789abcdef", "offset": 5_242_853, "hit": [
                    "M4T10-LAST-0123456789abcdef"]},
            ],
            "classes": {
                "paced_type": "paced", "paced_erase": "paced", "paced_scope": "paced", "paced_page": "paced",
                "find": "input", "query": "input", "ask": "input", "reach_scope": "reach", "reach_select": "reach",
                "reach_open": "reach", "reach_edge": "reach", "reach_page": "reach", "reach_back": "reach",
                "reach_palette": "reach", "reach_enter": "reach"},
        })
    }

    fn parsed(plan: &Value) -> R<Program> {
        Program::parse(plan.to_string().as_bytes(), plan)
    }

    /// A plan object is the scenario's that its tag names, and no other's; an unknown tag, or none, is refused.
    #[test]
    fn t10s2c_plan_dispatch_is_by_the_scenario_tag() {
        assert!(matches!(parsed(&plan()), Ok(Program::Block(_))));
        let refused = |tag: Value| {
            let mut p = plan();
            p["scenario"] = tag;
            parsed(&p).err().expect("refused").to_string()
        };
        // T05's parser has it, and does not know these fields.
        let t05 = refused(json!("t05-blocks"));
        assert!(t05.contains("unknown field"), "{t05}");
        for tag in [
            json!("t10-blocks"),
            json!("T10-block"),
            json!(""),
            json!(null),
            json!(1),
        ] {
            assert_eq!(refused(tag), "no scenario of that name");
        }
        let mut untagged = plan();
        untagged.as_object_mut().unwrap().remove("scenario");
        assert_eq!(
            parsed(&untagged).err().unwrap().to_string(),
            "no scenario of that name"
        );
    }

    /// The load of each class covers its inputs' schedule: the formal 1000 inputs need 30 s and get 32.5 s, the component's
    /// 40 need 1.2 s and get 10 s.
    #[test]
    fn t10s2c_each_class_asks_for_its_own_load() {
        for (inputs, events) in [(1000, 1300), (40, 400)] {
            let mut p = plan();
            p["inputs"] = json!(inputs);
            let Ok(Program::Block(block)) = parsed(&p) else {
                panic!("the plan of {inputs} inputs is refused");
            };
            assert_eq!(block.events(), events, "{inputs} inputs");
        }
    }

    /// The driver holds the plan to its own table and its own rows: neither the class of a key nor a marker's rows come
    /// from whoever wrote the plan.
    #[test]
    fn t10s2c_a_plan_with_another_class_or_row_is_refused() {
        let with = |path: &str, to: Value| {
            let mut p = plan();
            *p.pointer_mut(path).unwrap() = to;
            parsed(&p).err().expect("refused").to_string()
        };
        for (path, to) in [
            ("/classes/ask", json!("reach")),
            ("/classes/reach_edge", json!("input")),
            ("/classes/paced_page", json!("input")),
        ] {
            assert_eq!(with(path, to), "invalid T10 class table", "{path}");
        }
        let row = "0000000001 bcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzb";
        for (path, to, name) in [
            ("/markers/0/hit/1", json!(row), "first"),
            ("/markers/1/offset", json!(2_621_504), "middle"),
            (
                "/markers/2/text",
                json!("M4T10-LAST-0123456789abcdee"),
                "last",
            ),
        ] {
            assert_eq!(with(path, to), format!("invalid T10 {name} expectation"));
        }
        for (path, to) in [
            ("/bytes", json!(5_242_944)),
            ("/inputs", json!(39)),
            ("/nonce", json!("0123456789ABCDEF")),
            ("/run_id", json!("")),
        ] {
            assert_eq!(with(path, to), "invalid T10 plan", "{path}");
        }
    }

    /// What the fake does beside answering keys.
    #[derive(Clone, Copy, Default)]
    struct Way {
        /// The load goes on after its last event.
        endless: bool,
        /// Workspace has this many pages of newer entries above the Focus anchor.
        pages: u64,
        /// The load has this many events, whatever was asked for.
        events: Option<u64>,
        /// The answer to the `n`th key after the load began (from 1) waits so long.
        slow: Option<(u64, Duration)>,
        /// The answer to the `n`th key after the load began waits so long, the load's frames drawn meanwhile; with it the
        /// body moves to this row, until the next page back.
        moved: Option<(u64, Duration, u64)>,
        /// The page back to MIDDLE lands so many bytes before it.
        short: i64,
        /// From the `n`th key after the load began on, this part of the screen says nothing.
        mute: Option<(u64, Mute)>,
        /// The first row at 80 columns and at the wide size.
        top: Option<[&'static str; 2]>,
        /// The answer to the idle hold in place of the right one; empty: none ever comes.
        idle: Option<&'static str>,
        /// The answer with this extension to a burst, in place of the right one.
        answer: Option<(&'static str, &'static str)>,
        /// The orchestrator's answers `on` and `off` come so long after what they answer, the load's events going on.
        held: Duration,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mute {
        /// The body's first row is no row of the producer's, nor the tail of one.
        Row,
        /// The status row has no event number.
        Number,
    }

    /// What the fake saw: the keys since its start, and those before the first load was asked for.
    #[derive(Default)]
    struct Seen {
        keys: AtomicU64,
        before: AtomicU64,
        paged: AtomicU64,
    }

    /// A TUI with one large block, drawn as the product draws what this scenario reads, and the orchestrator that serves
    /// its bursts. Its body is the producer's rule.
    struct Fake {
        slave: OwnedFd,
        dir: std::path::PathBuf,
        way: Way,
        seen: Arc<Seen>,
        size: Size,
        draft: String,
        list: bool,
        marked: bool,
        focus: bool,
        palette: Option<usize>,
        members: Option<usize>,
        entry: Option<usize>,
        full: bool,
        /// The body's first row, and where in it the screen starts.
        top: (u64, usize),
        prompt: Option<String>,
        found: Option<(String, u64)>,
        events: u64,
        /// The size of the load running, its start, its events, and the keys when it was asked for.
        load: Option<(Size, Instant, u64)>,
        asked: Option<u64>,
        served: Vec<String>,
        /// The idle hold was answered; the load's `on` was.
        held: bool,
        on: bool,
        /// The key whose answer waits ([`Way::moved`]), until when; whether the body stands where it moved.
        waiting: Option<(Instant, Vec<u8>)>,
        away: bool,
    }

    const ACTIONS: [&str; 3] = ["工作区", "团队", "聚焦"];
    const ROLES: [&str; 3] = ["commander", "reviewer", "t05reader"];
    const ENTRIES: [&str; 2] = ["#204 public.tool_completed", "#250 public.diagnostic"];
    const EVENT: Duration = Duration::from_millis(25);

    impl Fake {
        fn start(
            slave: OwnedFd,
            dir: &Path,
            way: Way,
            full: bool,
        ) -> (std::thread::JoinHandle<()>, Arc<Seen>) {
            let seen = Arc::<Seen>::default();
            let mut fake = Fake {
                slave,
                dir: dir.to_owned(),
                way,
                seen: Arc::clone(&seen),
                size: SIZES[0],
                draft: String::new(),
                list: full,
                marked: full,
                focus: false,
                palette: None,
                members: None,
                entry: None,
                full,
                top: (0, 0),
                prompt: None,
                found: None,
                events: 1,
                load: None,
                asked: None,
                served: Vec::new(),
                held: false,
                on: false,
                waiting: None,
                away: false,
            };
            (std::thread::spawn(move || fake.run()), seen)
        }

        fn run(&mut self) {
            let mut drawn = self.draw(false);
            let mut buf = [0u8; 256];
            while drawn {
                let tick = Timespec {
                    tv_sec: 0,
                    tv_nsec: 2_000_000,
                };
                let mut fds = [PollFd::new(&self.slave, PollFlags::IN)];
                if poll(&mut fds, Some(&tick)).is_err() {
                    return;
                }
                let (mut change, mut clear) = (false, false);
                if !fds[0].revents().is_empty() {
                    let Ok(n @ 1..) = rustix::io::read(&self.slave, &mut buf) else {
                        return;
                    };
                    match self.way.moved {
                        Some((at, wait, _)) if self.loaded_keys() + 1 == at => {
                            self.waiting = Some((Instant::now() + wait, buf[..n].to_vec()));
                        }
                        _ => {
                            self.keys(&buf[..n]);
                            change = true;
                        }
                    }
                }
                if let Some((_, key)) = self.waiting.take_if(|(at, _)| Instant::now() >= *at) {
                    self.keys(&key);
                    self.top = (self.way.moved.unwrap().2, 0);
                    (self.away, change) = (true, true);
                }
                if let Ok(w) = rustix::termios::tcgetwinsize(&self.slave)
                    && (w.ws_col, w.ws_row) != (self.size.cols, self.size.rows)
                {
                    self.size = Size {
                        cols: w.ws_col,
                        rows: w.ws_row,
                    };
                    (change, clear) = (true, true);
                }
                change |= self.serve();
                if change {
                    drawn = self.draw(clear);
                }
            }
        }

        /// The keys since the load was asked for.
        fn loaded_keys(&self) -> u64 {
            self.asked
                .map_or(0, |asked| self.seen.keys.load(Ordering::SeqCst) - asked)
        }

        fn mute(&self, what: Mute) -> bool {
            self.way
                .mute
                .is_some_and(|(n, part)| part == what && self.loaded_keys() >= n)
        }

        fn write(&self, name: &str, value: &Value) {
            let tmp = self.dir.join("fake.tmp");
            std::fs::write(&tmp, value.to_string()).unwrap();
            std::fs::rename(tmp, self.dir.join(name)).unwrap();
        }

        fn answer(&self, size: Size, ext: &str) -> Value {
            match self.way.answer {
                Some((other, raw)) if other == ext => serde_json::from_str(raw).unwrap(),
                _ => json!({"size": size.name()}),
            }
        }

        /// The load: asked for by the driver's file, one event every 25 ms. Whether an event came.
        fn serve(&mut self) -> bool {
            if self.load.is_none()
                && !self.served.contains(&self.size.name())
                && let Ok(raw) = std::fs::read(self.dir.join(burst_file(self.size, "json")))
            {
                let ask: Value = serde_json::from_slice(&raw).unwrap();
                assert_eq!(
                    ask,
                    json!({"size": self.size.name(), "events": 400, "rate": 40})
                );
                if self.served.is_empty() {
                    let keys = self.seen.keys.load(Ordering::SeqCst);
                    self.seen.before.store(keys, Ordering::SeqCst);
                }
                self.asked = Some(self.seen.keys.load(Ordering::SeqCst));
                self.served.push(self.size.name());
                self.load = Some((self.size, Instant::now(), 0));
                self.on = false;
            }
            if !self.on
                && let Some((size, began, _)) = self.load
                && began.elapsed() >= self.way.held
            {
                self.on = true;
                self.write(&burst_file(size, "on"), &self.answer(size, "on"));
            }
            for (key, size) in [("80x24-1", SIZES[0]), ("80x24-2", SIZES[1])] {
                let resize = |ext| hold_file(key, ext);
                if self.dir.join(resize("json")).exists() && !self.dir.join(resize("on")).exists() {
                    assert!(self.load.is_none());
                    assert_eq!(self.size, size);
                    self.write(&resize("on"), &json!({"id": "t10-resize"}));
                }
            }
            let hold = |ext| hold_file("180x40-1", ext);
            if !self.held && self.dir.join(hold("json")).exists() {
                let ask = std::fs::read(self.dir.join(hold("json"))).unwrap();
                let ask: Value = serde_json::from_slice(&ask).unwrap();
                assert_eq!(ask, json!({"id": "t10-idle", "hold_ms": 0}));
                assert!(self.load.is_none(), "idle under the load");
                self.held = true;
                match self.way.idle {
                    None => self.write(&hold("on"), &json!({"id": "t10-idle"})),
                    Some("") => {}
                    Some(raw) => self.write(&hold("on"), &serde_json::from_str(raw).unwrap()),
                }
            }
            let Some((size, began, n)) = self.load else {
                return false;
            };
            let due = u64::try_from(began.elapsed().as_nanos() / EVENT.as_nanos()).unwrap();
            if due <= n {
                return false;
            }
            self.events += due - n;
            // Not the asked 400: this fake answers at once, so 3 s cover its inputs, and a short load keeps the bounds on an
            // edit's events tight. The whole 10 s are the component row's (tests/m4measure_tui.rs).
            let held = 2 * self.way.held.as_nanos() / EVENT.as_nanos();
            let events = self.way.events.unwrap_or(120) + u64::try_from(held).unwrap();
            if n < events && due >= events {
                self.write(&burst_file(size, "off"), &self.answer(size, "off"));
            }
            self.load = (due < events || self.way.endless).then_some((size, began, due));
            true
        }

        fn rows(&self) -> u64 {
            u64::from(self.size.rows) - 10
        }

        fn body_row(i: u64) -> String {
            row(5_242_880, NONCE, i)
        }

        fn keys(&mut self, bytes: &[u8]) {
            self.seen.keys.fetch_add(1, Ordering::SeqCst);
            if let (Some((n, wait)), Some(asked)) = (self.way.slow, self.asked)
                && self.seen.keys.load(Ordering::SeqCst) == asked + n
            {
                std::thread::sleep(wait);
            }
            let step = |at: usize, down: bool, n: usize| {
                if down {
                    (at + 1).min(n - 1)
                } else {
                    at.saturating_sub(1)
                }
            };
            match bytes {
                b"\t" => (self.list, self.marked) = (!self.list, true),
                b"\x10" => self.palette = Some(0),
                b"\x1b[A" | b"\x1b[B" => {
                    let down = bytes == b"\x1b[B";
                    if let Some(at) = self.palette {
                        self.palette = Some(step(at, down, ACTIONS.len()));
                    } else if let Some(at) = self.members {
                        self.members = Some(step(at, down, ROLES.len()));
                    } else if self.list && !self.full {
                        let at = self.entry.map_or(1, |at| step(at, down, ENTRIES.len()));
                        self.entry = Some(at);
                    }
                }
                b"\r" => {
                    if let Some(at) = self.palette.take() {
                        self.members = (at == 2).then_some(0);
                        self.focus = false;
                        self.entry = None;
                    } else if let Some(at) = self.members.take() {
                        assert_eq!(ROLES[at], "t05reader");
                        self.focus = true;
                    } else if let Some(query) = self.prompt.take() {
                        let marker = |name: &str| format!("M4T10-{name}-{NONCE}");
                        let (top, offset) = if query == marker("LAST") {
                            ((LAST, 37), 5_242_853)
                        } else if query == marker("MIDDLE") {
                            ((40_960, 0), 2_621_440)
                        } else {
                            assert_eq!(query, marker("FIRST"));
                            ((0, 0), 0)
                        };
                        self.top = top;
                        self.found = Some((query, offset));
                    }
                }
                b"\x1b" => {
                    if self.found.take().is_none() {
                        if self.full {
                            self.full = false;
                        } else {
                            self.list = false;
                        }
                    }
                }
                b"\x1b[H" => self.top = (0, 0),
                b"\x1b[F" => self.top = (LAST + 1 - self.rows(), 0),
                b"\x1b[6~" => self.top = (self.top.0 + self.rows(), 0),
                b"\x1b[5~" if !self.full && self.way.pages > 0 => {
                    self.way.pages -= 1;
                    self.seen.paged.fetch_add(1, Ordering::SeqCst);
                }
                b"\x1b[5~" if std::mem::take(&mut self.away) => self.top = (0, 0),
                b"\x1b[5~" if self.way.short != 0 && self.top == (40_960 + self.rows(), 0) => {
                    let at = u64::try_from(2_621_440 - self.way.short).unwrap();
                    self.top = (at / 64, usize::try_from(at % 64).unwrap());
                }
                b"\x1b[5~" => self.top = (self.top.0.saturating_sub(self.rows()), 0),
                b"\x7f" => {
                    self.draft.pop();
                }
                [c @ b' '..=b'~'] => {
                    let c = char::from(*c);
                    if let Some(prompt) = &mut self.prompt {
                        prompt.push(c);
                    } else if !self.list {
                        self.draft.push(c);
                    } else if c == '/' && self.full {
                        self.prompt = Some(String::new());
                    } else if c == 'f' && self.entry == Some(0) {
                        (self.full, self.top) = (true, (0, 0));
                    }
                }
                other => panic!("a key the scenario does not have: {other:?}"),
            }
        }

        fn screen(&self) -> Vec<String> {
            let first = "布局 单区 │ HoH │ p │ 模式 BUILD │ run r1 RUNNING";
            let first = self
                .way
                .top
                .map_or(first, |t| t[usize::from(self.size.cols > 80)]);
            let mut out = vec![first.to_owned()];
            let mark = |on: bool| if on { "> " } else { "  " };
            if let Some(at) = self.palette {
                out.push("┌ 命令面板 ┐".to_owned());
                let rows = ACTIONS.iter().enumerate();
                out.extend(rows.map(|(i, a)| format!("│{}{a}  [global · 未绑定]", mark(i == at))));
            } else if let Some(at) = self.members {
                out.push("┌ 选择聚焦 · 未选择 ┐".to_owned());
                let rows = ROLES.iter().enumerate();
                out.extend(rows.map(|(i, r)| format!("│{}{r} · codex · epoch 1", mark(i == at))));
            } else if self.full {
                out.push(format!("全屏 tool {BLOCK} · Esc 返回"));
                // The product's window line, wrapped where 80 columns wrap it (app/blocks.rs `content`).
                let line = "  正文 5242880 字节，超过 4 MiB 缓存上限，按窗口读取（每页至多 256 KiB）：窗口";
                let rest = "字节 0..262144 · PageUp/PageDown 翻页 · Home/End 首尾";
                if self.size.cols > 80 {
                    out.push(format!("{line} {rest}"));
                } else {
                    out.extend([line.to_owned(), rest.to_owned()]);
                }
                let body = out.len();
                let (top, cut) = self.top;
                out.extend(
                    (top..=LAST)
                        .take(usize::try_from(self.rows()).unwrap())
                        .map(|i| {
                            let text = Self::body_row(i);
                            format!("  {}", &text[if i == top { cut } else { 0 }..])
                        }),
                );
                if self.mute(Mute::Row) {
                    out[body] = "  读取中 0/262144 字节".to_owned();
                }
                if let Some(prompt) = &self.prompt {
                    out.push(format!("块内搜索 · {prompt} · Enter 搜索 · Esc 返回"));
                } else if let Some((query, offset)) = &self.found {
                    out.push(format!("  搜索 {query} · 字节 {offset} · n 下一处"));
                }
            } else {
                if self.focus {
                    out.extend([
                        "聚焦 t05reader".to_owned(),
                        "#226 public.message hi".to_owned(),
                    ]);
                } else {
                    out.push("助手 cto · #240 public.message hi".to_owned());
                }
                // Selecting from this anchor can skip the block: reach its page first.
                let newer = [
                    format!("#{} public.diagnostic", 250 + self.way.pages),
                    ENTRIES[1].into(),
                ];
                let rows = ENTRIES.iter().enumerate();
                out.extend(rows.map(|(i, e)| {
                    let mark = if self.entry == Some(i) { "> " } else { "" };
                    let e = if !self.focus && self.way.pages > 0 && self.entry.is_none() {
                        newer[i].as_str()
                    } else {
                        e
                    };
                    format!("{mark}{e}")
                }));
            }
            if self.marked {
                out.push((if self.list { LIST } else { EDITOR }).to_owned());
            }
            out.resize(usize::from(self.size.rows) - 2, String::new());
            out.push(format!("> {}", self.draft));
            // The count and the latest event's number are two numbers (app.rs paint_standard).
            out.push(if self.mute(Mute::Number) {
                " BUILD │ 载入中事件 #".to_owned()
            } else {
                format!(
                    " BUILD │ 已载入事件 {} · #{1} · 已跟到 {1} │ Enter 发送",
                    self.events,
                    self.events + 150
                )
            });
            out
        }

        /// One frame, its end as ratatui's: the cursor shown, then placed. Whether the terminal took it.
        fn draw(&self, clear: bool) -> bool {
            let mut out = String::new();
            if clear {
                out.push_str("\x1b[2J");
            }
            for (i, text) in self.screen().iter().enumerate() {
                out.push_str(&format!("\x1b[{};1H\x1b[2K{text}", i + 1));
            }
            let (line, column) = self.size.cursor_after(&self.draft);
            out.push_str(&format!("\x1b[?25h\x1b[{};{}H", line + 1, column + 1));
            let mut bytes = out.as_bytes();
            while !bytes.is_empty() {
                match rustix::io::write(&self.slave, bytes) {
                    Ok(n) => bytes = &bytes[n..],
                    Err(_) => return false,
                }
            }
            true
        }
    }

    #[test]
    fn t10s3a_workspace_pages_to_the_tool_before_selecting() {
        for pages in [0, 2] {
            let way = Way {
                pages,
                ..Way::default()
            };
            let (result, _, seen) = played(way, 5000, |script| {
                script.search(&script.plan.markers[2])?;
                script.workspace()?;
                script.open()
            });
            result.unwrap();
            assert_eq!(seen.paged.load(Ordering::SeqCst), pages);
        }
    }

    /// One size's burst alone ([`played`]). `end`: the size's end after it, too.
    fn burst(way: Way, bound_ms: i64, end: bool) -> (R, View, Arc<Seen>) {
        played(way, bound_ms, |script| {
            script.editor()?;
            script.burst(SIZES[0])?;
            if end { script.end() } else { Ok(()) }
        })
    }

    /// A part of the script alone, on a real PTY: the block open, the list focused, the body's first page. What it ended
    /// with, the driver's journal and what the fake saw.
    fn played(
        way: Way,
        bound_ms: i64,
        part: impl FnOnce(&mut Script<'_, '_, '_, Live>) -> R,
    ) -> (R, View, Arc<Seen>) {
        let dir = tempfile::Builder::new()
            .prefix("t10s2c-")
            .tempdir()
            .unwrap();
        let (live, slave): (&'static Live, OwnedFd) =
            live(dir.path(), start_of(b"[]", SIZES[0], bound_ms), None);
        let (fake, seen) = Fake::start(slave, dir.path(), way, true);
        live.start_reader().unwrap();
        let mut section = Section::new(live).unwrap();
        section.phase(SIZES[0]);
        section.expect = Some(Expect {
            line: section.phase_line.unwrap(),
            id: "first-screen".into(),
            predicate: Predicate::Frame {
                size: SIZES[0],
                line: String::new(),
                after_clear: None,
            },
        });
        let limit = crate::parts::mono_ns() + 10 * SECOND;
        while section.screen.frame().is_none() {
            let (read, bytes) = section.next(limit).unwrap().expect("a first frame");
            section.feed(read, &bytes);
        }
        let plan = Plan::parse(plan().to_string().as_bytes()).unwrap();
        let mut script = Script {
            plan: &plan,
            section: &mut section,
            last: None,
            seen: Vec::new(),
            view: "workspace",
            draft: "",
            loaded: false,
        };
        let result = part(&mut script);
        drop(section);
        let view = View::of(&live.store().journal());
        live.stop_reader();
        live.join_reader();
        assert!(live.close(), "the master's last descriptor is open");
        fake.join().unwrap();
        (result, view, seen)
    }

    /// T10S3P1-R-106: an answer counts by its content, the size of this burst.
    #[test]
    fn t10s3a_f1_a_burst_takes_no_other_bursts_answer() {
        for answer in [
            ("on", r#"{"size":"180x40"}"#),
            ("off", r#"{"size":"180x40"}"#),
            ("on", "{}"),
            ("off", r#"{"size":"80x24","id":1}"#),
        ] {
            let way = Way {
                answer: Some(answer),
                ..Way::default()
            };
            let (result, _, seen) = burst(way, 5_000, false);
            let said = result
                .expect_err("the answer was taken")
                .downcast::<Stop>()
                .unwrap();
            assert!(
                matches!(&*said, Stop::Invalid(why) if why == "wrong T10 burst answer"),
                "{answer:?}: {said:?}"
            );
            let paced = seen.keys.load(Ordering::SeqCst) - seen.before.load(Ordering::SeqCst);
            assert_eq!(paced == 0, answer.0 == "on", "{answer:?}: {paced} inputs");
        }
    }

    /// T10S3P1-R-106: an answer first seen after the barrier's deadline is none, whatever it says; at the deadline it is one.
    #[test]
    fn t10s3a_f1_a_barrier_ends_at_its_deadline() {
        use super::super::tui_env::Replay;
        let plan = Plan::parse(plan().to_string().as_bytes()).unwrap();
        let file = "burst-80x24.on";
        for (at, ok) in [(24_000_000, false), (20_000_001, false), (20_000_000, true)] {
            let recs = [
                json!({"k": "start", "rx": false, "master": true, "slave": true, "plan_len": 0, "plan_sha256": "x",
                       "bound_ns": 2_000_000_000, "settle_ns": 300_000_000, "first_screen_ns": 1_000_000_000,
                       "size": "80x24"}),
                json!({"k": "clock", "ns": 1}),
                json!({"k": "clock", "ns": 10_000_000}),
                json!({"k": "wait_file", "limit": 0, "file": file, "r": "error"}),
                json!({"k": "clock", "ns": 10_000_001}),
                json!({"k": "term", "r": false}),
                json!({"k": "clock", "ns": 10_000_002}),
                json!({"k": "recv", "wait": 9_999_998, "r": "timeout"}),
                json!({"k": "term", "r": false}),
                json!({"k": "clock", "ns": at}),
                json!({"k": "wait_file", "file": file, "limit": 0, "ns": at, "r": "ok", "v": {"size": "80x24"}}),
                json!({"k": "clock", "ns": at}),
            ];
            let env = Replay::main(recs.iter().collect(), &[], &[], None);
            let mut section = Section::new(&env).unwrap();
            let mut script = Script {
                plan: &plan,
                section: &mut section,
                last: None,
                seen: Vec::new(),
                view: "workspace",
                draft: "",
                loaded: false,
            };
            let got = script.barrier(file, 10_000_000, "burst", &json!({"size": "80x24"}));
            assert_eq!(got.is_ok(), ok, "at {at}: {got:?}");
            let ran = env.finish();
            assert!(
                ran.divergence.is_none() && ran.left.is_empty(),
                "at {at}: {ran:?}"
            );
        }
    }

    /// DC-S3A R1: the instrument must not make the number. The orchestrator holds `on` and `off` 2 s each while the load's events
    /// go on: every frame is parsed as it comes, none of them only once the wait is over (the frames of the last 98 events
    /// waited up to 2.45 s for their stamp, and that wait was the p95).
    #[test]
    fn t10s3a_a_barrier_does_not_delay_frame_parsing() {
        let way = Way {
            held: Duration::from_secs(2),
            ..Way::default()
        };
        let (result, view, _) = burst(way, 5_000, true);
        result.unwrap();
        let mut read = 0;
        let mut waits = Vec::new();
        for line in &view.lines {
            match line["kind"].as_str() {
                Some("out") => read = line["read_ns"].as_i64().unwrap(),
                Some("frame") => waits.push(line["mono_ns"].as_i64().unwrap() - read),
                _ => {}
            }
        }
        assert!(waits.len() >= 200, "{} frames", waits.len());
        let longest = waits.iter().max().unwrap();
        assert!(
            *longest < SECOND,
            "a frame waited {longest} ns for its parse"
        );
        // Each frame says which event it shows (the fake draws 150 more than its count), and it never falls.
        let shown: Vec<_> = view
            .kind("frame")
            .iter()
            .map(|f| f["event_seq"].as_u64())
            .collect();
        assert_eq!(shown.first(), Some(&Some(151)));
        assert_eq!(shown.last(), Some(&Some(151 + 120 + 160)));
        assert!(shown.is_sorted() && !shown.contains(&None), "{shown:?}");
    }

    /// The idle hold's one answer is exactly its id. Another one, one that brings anything more (a time would be evidence of
    /// its own), and none within the bound end the run with their `stop` line's reason and exit code 1 (S2C2-R-151).
    #[test]
    fn t10s2c_an_idle_answer_that_is_wrong_has_more_or_never_comes_ends_the_run() {
        let wrong = "observation_invalid: wrong T10 idle answer";
        for (idle, why) in [
            (None, None),
            (Some(r#"{"id": "t05-idle"}"#), Some(wrong)),
            (Some(r#"{"id": "t10-idle", "mono_ns": 1}"#), Some(wrong)),
            (Some("[]"), Some(wrong)),
            (Some(""), Some("did not appear within")),
        ] {
            let way = Way {
                idle,
                ..Way::default()
            };
            let (result, _, _) = played(way, 5_000, |script| {
                script.editor()?;
                script.idle()
            });
            match why {
                None => result.unwrap(),
                Some(why) => {
                    let (said, code) = super::super::stopped(&*result.unwrap_err());
                    assert!(said.contains(why), "{idle:?}: {said}");
                    assert_eq!(code, 1, "{idle:?}");
                }
            }
        }
    }

    /// The paced inputs of a view: each its start, relative to its slot; its outcome.
    fn lateness(view: &View) -> Vec<(i64, Value)> {
        let paced: Vec<_> = view
            .inputs()
            .into_iter()
            .filter(|i| i.0["key"].as_str().unwrap().starts_with("paced_"))
            .collect();
        let at = |i: usize| paced[i].0["mono_ns"].as_i64().unwrap();
        (0..paced.len())
            .map(|i| {
                let slot = at(0) + i64::try_from(i).unwrap() * 30 * MS;
                (at(i) - slot, paced[i].2.clone())
            })
            .collect()
    }

    /// Plan 3.4's blocker: under a load that does not end, the size's end finds no quiet screen, and the run is invalid. The
    /// same inputs with a bounded burst end well.
    #[test]
    fn t10s2c_a_continuous_load_ends_invalid_and_a_burst_does_not() {
        let way = Way {
            endless: true,
            ..Way::default()
        };
        let (result, view, _) = burst(way, 5_000, true);
        let error = result.unwrap_err();
        assert!(
            matches!(error.downcast_ref::<Stop>(), Some(Stop::Invalid(_))),
            "{error}"
        );
        assert_eq!(view.kind("settle").last().unwrap()["outcome"], "cap");
        let (result, view, _) = burst(Way::default(), 5_000, true);
        result.unwrap();
        assert_eq!(view.kind("settle").last().unwrap()["outcome"], "quiet");
        assert_eq!(view.kind("check").last().unwrap()["ok"], true);
    }

    /// Q4, Q9: 40 inputs, each at or after its slot (30 ms apart, from the first one's own line), the load asked for before
    /// the first of them. The driver says nothing of whether the load covered them (S2C1-R-100, R-101): the proxy's event
    /// lines do, and tui_judge.pace_clause reads them.
    #[test]
    fn t10s2c_paced_inputs_follow_the_absolute_schedule_and_the_load_covers_them() {
        let (result, view, seen) = burst(Way::default(), 5_000, false);
        result.unwrap();
        let late = lateness(&view);
        assert_eq!(late.len(), 40);
        assert!(
            late.iter()
                .all(|(ns, status)| *ns >= 0 && *status == "seen"),
            "{late:?}"
        );
        // The Tab to the editor, and no paced input yet.
        assert_eq!(seen.before.load(Ordering::SeqCst), 1);
        assert_eq!(seen.keys.load(Ordering::SeqCst), 41);
        let keys: Vec<Value> = view.inputs()[1..11]
            .iter()
            .map(|i| i.0["key"].clone())
            .collect();
        assert_eq!(
            keys,
            [
                "paced_type",
                "paced_type",
                "paced_type",
                "paced_erase",
                "paced_erase",
                "paced_erase",
                "paced_scope",
                "paced_page",
                "paced_page",
                "paced_scope"
            ]
        );
        // The edit's place, seen before its first key and at its last erasure.
        let sights = view.kind("sight");
        assert_eq!(sights.len(), 2);
        for sight in sights {
            assert_eq!(
                (&sight["via"], &sight["grapheme_offset"]),
                (&json!("edit"), &json!(0))
            );
        }
        let short = Way {
            events: Some(10),
            ..Way::default()
        };
        let (result, view, _) = burst(short, 5_000, false);
        result.unwrap();
        assert_eq!(lateness(&view).len(), 40);
    }

    /// The anchors' sights: the editor at each one's frame, its offset, its text.
    fn anchors(view: &View) -> Vec<(Value, Value, Value)> {
        let frames = view.kind("frame");
        let sights = view.kind("sight").into_iter();
        sights
            .filter(|s| s["what"] == "anchor")
            .map(|s| {
                let frame = frames.iter().find(|f| f["seq"] == s["of"]).unwrap();
                (
                    frame["editor"].clone(),
                    s["grapheme_offset"].clone(),
                    s["text"].clone(),
                )
            })
            .collect()
    }

    /// S2C1-R-102: an anchor is the body's own first row, a whole one or the tail of one, to the byte. A return that lands
    /// 27 bytes, one byte or a row before MIDDLE, or a byte after it, is seen there (tui_judge.anchor_clause: ANCHOR_LOST).
    #[test]
    fn t10s2c_a_round_trip_that_lands_beside_its_start_is_seen_where_it_landed() {
        let middle = "M4T10-MIDDLE-0123456789abcdefcdefghijklmnopqrstuvwxyzabcdefghij";
        for (short, offset, text) in [
            (27, 2_621_413, "jklmnopqrstuvwxyzabcdefghi"),
            (1, 2_621_439, ""),
            (
                -1,
                2_621_441,
                "4T10-MIDDLE-0123456789abcdefcdefghijklmnopqrstuvwxyzabcdefghij",
            ),
            (
                64,
                2_621_376,
                "0000040959 jklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghi",
            ),
            (0, 2_621_440, middle),
        ] {
            let way = Way {
                short,
                ..Way::default()
            };
            let (result, view, _) = played(way, 5_000, |script| {
                let plan = script.plan;
                script.search(&plan.markers[1])?;
                script.round_trip()
            });
            let places: Vec<_> = anchors(&view).into_iter().map(|a| (a.1, a.2)).collect();
            let want = [
                (json!(2_621_440), json!(middle)),
                (json!(offset), json!(text)),
            ];
            assert_eq!(places, want, "{short} bytes short");
            result.unwrap();
        }
    }

    /// S2C1-R-150 (agy's probe P2): the edit's last erasure answers past its bound, and with it the body moves. The anchor
    /// after the edit is of the frame that shows the erasure, never of one the load drew while it was awaited.
    #[test]
    fn t10s2c_the_anchor_after_a_late_edit_is_of_a_frame_that_shows_it() {
        let way = Way {
            moved: Some((6, Duration::from_millis(600), 5)),
            ..Way::default()
        };
        let (result, view, _) = burst(way, 300, false);
        result.unwrap();
        assert_eq!(lateness(&view)[5].1, "timeout");
        let places: Vec<_> = anchors(&view).into_iter().map(|a| (a.0, a.1)).collect();
        assert_eq!(places, [(json!(">"), json!(0)), (json!(">"), json!(320))]);
    }

    /// S2C1-R-150: what a sight may be of after an input that timed out are the frames from the first one that shows its state:
    /// none of those the load drew while it was awaited.
    #[test]
    fn t10s2c_the_frames_kept_after_a_late_input_show_its_state() {
        let way = Way {
            moved: Some((4, Duration::from_millis(600), 5)),
            ..Way::default()
        };
        let (result, view, _) = played(way, 300, |script| {
            script.editor()?;
            script.section.env.write_file(
                &burst_file(SIZES[0], "json"),
                &json!({"size": SIZES[0].name(), "events": script.plan.events(), "rate": RATE}),
            )?;
            script
                .section
                .wait_file(&burst_file(SIZES[0], "on"), 30 * SECOND)?;
            script.loaded = true;
            for k in 0..4 {
                script.paced(k)?;
            }
            assert_eq!(script.draft, "ab");
            assert!(!script.seen.is_empty());
            let shown: Vec<_> = script.seen.iter().map(|(f, _)| f.editor_row()).collect();
            assert!(shown.iter().all(|r| *r == editor_text("ab")), "{shown:?}");
            Ok(())
        });
        result.unwrap();
        assert_eq!(lateness(&view)[3].1, "timeout");
    }

    /// S2C1-R-102, R-103: a frame whose body does not start with the producer's bytes, or whose status row names no event,
    /// gives no sight: the run stops there.
    #[test]
    fn t10s2c_a_frame_without_its_place_or_its_event_gives_no_sight() {
        for part in [Mute::Row, Mute::Number] {
            let way = Way {
                mute: Some((6, part)),
                ..Way::default()
            };
            let (result, view, _) = burst(way, 5_000, false);
            assert_eq!(anchors(&view).len(), 1, "the one before the edit");
            let error = result.unwrap_err();
            assert!(
                matches!(error.downcast_ref::<Stop>(), Some(Stop::Required(why)) if why == "T10 anchor"),
                "{error}"
            );
        }
    }

    /// Q9: under the load, an input past its bound is a `timeout` line and no more: it is not sent again, the script goes on,
    /// and the inputs after it catch up with the slots, which did not move.
    #[test]
    fn t10s2c_a_late_input_in_a_burst_is_recorded_and_not_resent() {
        let way = Way {
            slow: Some((12, Duration::from_millis(500))),
            ..Way::default()
        };
        let (result, view, seen) = burst(way, 300, true);
        result.unwrap();
        let late = lateness(&view);
        let missed: Vec<usize> = (0..late.len()).filter(|&i| late[i].1 != "seen").collect();
        assert_eq!((late.len(), missed), (40, vec![11]), "{late:?}");
        assert_eq!(late[11].1, "timeout");
        assert_eq!(seen.keys.load(Ordering::SeqCst), 41, "one key an input");
        assert!(late[12].0 > 400 * MS, "{late:?}");
        assert!(late[39].0 < late[12].0 / 2, "{late:?}");
    }

    /// At 80 columns the first row can end in the Run's id; the wide size names the Run whole, or the session stops there.
    #[test]
    fn t10s2c_the_wide_size_names_the_run_whole() {
        let narrow = "布局 单区 │ HoH │ p │ 模式 BUILD │ run r1 RUNNING";
        for (wide, right) in [
            ("布局 单区 │ HoH │ p │ 模式 BUILD │ run r1 RUNNING", true),
            ("布局 单区 │ HoH │ p │ 模式 BUILD │ run r10 RUNNING", false),
        ] {
            let way = Way {
                top: Some([narrow, wide]),
                ..Way::default()
            };
            let (result, _, _) = played(way, 5_000, |script| script.resize(SIZES[1]));
            let error = result.err().map(|e| e.to_string());
            let stop = "T10 Run identity at the wide size";
            assert_eq!(error.is_none(), right, "{error:?}");
            assert!(error.is_none_or(|e| e.contains(stop)));
        }
    }

    /// The whole session over the fake: every sight is in the journal, and the replay writes the same lines from the
    /// captured bytes, whatever the journal beside them says.
    #[test]
    fn t10s2c_sight_lines_are_recomputed_by_the_replay() {
        let (view, report, dir) = run_over(&plan(), &[], |slave, dir| {
            Fake::start(slave, dir, Way::default(), false).0
        });
        assert_eq!(report["verdict"]["valid"], true, "{}", report["verdict"]);
        // The idle hold came after the last input and before the TUI's end, and the last state was checked after it.
        let last = view.inputs().last().unwrap().0["seq"].as_i64().unwrap();
        let after: Vec<&Value> = view.kind("check");
        let after = after.iter().filter(|c| c["of"] == last).count();
        assert_eq!(after, 4, "the burst's, the size's end's two, the idle's");
        assert!(dir.path().join(hold_file("180x40-1", "json")).exists());
        // S4 R3.10: after the narrow settle a separate hold brackets the resize.
        let request = dir.path().join(hold_file("80x24-1", "json"));
        assert!(request.exists(), "no load requested across the resize");
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(request).unwrap()).unwrap(),
            json!({"id": "t10-resize"})
        );
        let live: Vec<Value> = view.kind("sight").into_iter().cloned().collect();
        let of = |journal: &Value| -> Vec<Value> {
            let lines = journal.as_array().unwrap().iter();
            lines.filter(|l| l["kind"] == "sight").cloned().collect()
        };
        assert_eq!(of(&report["journal"]), live);
        let shown: Vec<String> = live
            .iter()
            .map(|s| {
                let name = s["name"].as_str().unwrap_or("-");
                format!(
                    "{}/{}/{name}/{}",
                    s["view"].as_str().unwrap(),
                    s["via"].as_str().unwrap(),
                    s["grapheme_offset"]
                )
            })
            .collect();
        let view_of = |view: &str| -> Vec<String> {
            [
                "page/last/5242853",
                "page/first/0",
                "search/first/0",
                "search/middle/2621440",
                "round_trip/-/2621440",
                "round_trip/-/2621440",
                "search/last/5242853",
            ]
            .iter()
            .map(|s| format!("{view}/{s}"))
            .collect()
        };
        let mut want = view_of("focus");
        want.extend(view_of("workspace"));
        let edits = ["page/first/0", "edit/-/0", "edit/-/0"];
        let wide = ["search/middle/2621440", "search/last/5242853"];
        for s in edits.iter().chain(&wide).chain(&edits) {
            want.push(format!("workspace/{s}"));
        }
        assert_eq!(shown, want);
        // S2C1-R-103: the event each frame's own status row names. The fake draws 150 more than its count: 1 before the
        // first load, 120 a load (`serve`). An edit is some 150 ms inside its load, of 40 events a second.
        let events: Vec<i64> = live
            .iter()
            .map(|s| s["event_seq"].as_i64().unwrap_or(-1))
            .collect();
        assert_eq!(events[..15], [151; 15]);
        assert_eq!(events[17..20], [271; 3]);
        for (first, before, after) in [(151, events[15], events[16]), (271, events[20], events[21])]
        {
            assert!(
                first <= before && before < after && after <= first + 120,
                "{events:?}"
            );
        }
        // A sight edited in the journal: the replay finds the difference and keeps its own line.
        let file = dir.path().join(super::super::tui_env::JOURNAL);
        let text = std::fs::read_to_string(&file).unwrap();
        let at = text.find("M4T10-MIDDLE-0123456789abcdef").unwrap();
        let mut edited = text.into_bytes();
        edited[at + 28] = b'e';
        std::fs::write(&file, edited).unwrap();
        let report = crate::tui_replay::replay(dir.path(), Some(7))
            .unwrap()
            .0
            .half();
        assert_eq!(report["verdict"]["valid"], false, "{}", report["verdict"]);
    }
}

//! AC-012-01. T05 supplies expectations, never terminal commands. Both the PTY run and replay
//! execute this program over Section's Env, including holds, partial writes and every frame end.
use super::{Env, MS, Opts, R, SECOND, Section, Size, Stop, digest, hold_file, holds, names_run};
use crate::screen::{End, Frame, editor_text};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use unicode_width::UnicodeWidthStr;

pub(super) const SIZE: Size = Size {
    cols: 240,
    rows: 120,
};
const DRAFT: &str = "s5b3draft";
const NAME: &str = "t05-blocks";
const KINDS: [&str; 8] = [
    "message", "task", "tool", "diff", "test", "evidence", "decision", "handoff",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    scenario: String,
    exec_id: String,
    project: String,
    project_id: String,
    run_id: String,
    candidate_id: String,
    marker: String,
    watermark: u64,
    openings: usize,
    blocks: [Target; KINDS.len()],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    kind: String,
    block_id: String,
    entity: String,
    seq: u64,
    sha256: String,
    bytes: u64,
    x1: u64,
    x2: u64,
    head: [String; 2],
    interior: Vec<String>,
    tail: Vec<String>,
    last: [String; 2],
    first_hit: Vec<String>,
    last_hit: Vec<String>,
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

impl Plan {
    pub(super) fn parse(raw: &[u8]) -> R<Self> {
        // Deserialize the original bytes so a duplicate member cannot hide behind a Value.
        let mut plan: Self = serde_json::from_slice(raw)?;
        let nonce = digest(digest(plan.exec_id.as_bytes()).as_bytes());
        if plan.scenario != NAME
            || !matches!(plan.openings, 2 | 100)
            || plan.marker != format!("HOH-T20-{}", &nonce[..16])
            || ![
                &plan.exec_id,
                &plan.run_id,
                &plan.project_id,
                &plan.candidate_id,
                &plan.project,
            ]
            .iter()
            .all(|s| valid_id(s))
            || plan.watermark.checked_add(KINDS.len() as u64).is_none()
        {
            return Err("invalid T05 plan".into());
        }
        let mut ids = BTreeSet::new();
        let mut hashes = BTreeSet::new();
        let len = plan.marker.len() as u64;
        for (block, kind) in plan.blocks.iter_mut().zip(KINDS) {
            if block.kind != kind
                || !valid_id(&block.block_id)
                || !ids.insert(block.block_id.clone())
                || block.seq == 0
                || block.seq > plan.watermark
                || block.sha256.len() != 64
                || !block
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || !hashes.insert(block.sha256.clone())
                || block.x2.checked_sub(block.x1).is_none_or(|x| x < len)
                || block.bytes.checked_sub(block.x2).is_none_or(|x| x < len)
                || (matches!(kind, "message" | "tool" | "test")
                    && (block.x1 != 0 || block.x2 + len != block.bytes))
                || (kind == "tool" && block.bytes != 20 * 1024 * 1024)
                || !(2..=126).contains(&block.interior.len())
                || !(1..=110).contains(&block.tail.len())
                || [&block.first_hit, &block.last_hit].iter().any(|lines| {
                    !(1..=2).contains(&lines.len()) || !lines[0].starts_with(&plan.marker)
                })
                || !block.tail[0].contains(&plan.marker)
                || match kind {
                    "task" | "test" => {
                        !valid_id(&block.entity)
                            || block.block_id != format!("entity:{kind}:{}", block.entity)
                    }
                    _ => !block.entity.is_empty(),
                }
            {
                return Err(format!("invalid T05 {kind} expectation").into());
            }
            for line in block
                .head
                .iter_mut()
                .chain(&mut block.interior)
                .chain(&mut block.last)
                .chain(&mut block.tail)
                .chain(&mut block.first_hit)
                .chain(&mut block.last_hit)
            {
                if line.len() > 8192 || line.chars().any(char::is_control) {
                    return Err("invalid T05 row".into());
                }
                *line = format!("  {line}").trim_end().to_owned();
            }
        }
        Ok(plan)
    }

    pub(super) fn validate_options(&self, opts: &Opts, project: &Path) -> R {
        if opts.opt("scenario") != Some(NAME)
            || opts.get("run")? != self.run_id
            || project != Path::new(&self.project)
            || !opts
                .get("tui-unit")?
                .strip_prefix(&format!("hoh-m4-tui-{}-", self.exec_id))
                .is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
            || (opts.given("bound-ms")
                && !(self.openings == 2 && opts.opt("bound-ms") == Some("12000")))
            || ["inputs", "sizes", "submits", "settle-ms"]
                .iter()
                .any(|k| opts.given(k))
        {
            return Err("T05 options do not match the plan".into());
        }
        Ok(())
    }

    pub(super) fn types(&self, token: &[u8]) -> bool {
        holds(DRAFT.as_bytes(), token) || holds(self.marker.as_bytes(), token)
    }

    fn anchor(&self) -> String {
        format!("锚 event:{}:{}:0/200", self.project_id, self.watermark)
    }
}

fn has(frame: &Frame, text: &str) -> bool {
    frame.rows.iter().any(|s| s.contains(text))
}

fn unique(frame: &Frame, text: &str) -> Option<usize> {
    let mut hits = frame
        .rows
        .iter()
        .enumerate()
        .filter(|(_, s)| s.contains(text));
    let (n, _) = hits.next()?;
    hits.next().is_none().then_some(n)
}

fn sequence(frame: &Frame, lines: &[String]) -> Option<usize> {
    frame.rows.windows(lines.len()).position(|w| w == lines)
}

fn watermark(frame: &Frame) -> Option<u64> {
    frame
        .rows
        .iter()
        .find(|r| r.contains("事件") && r.contains('#'))?
        .split_once('#')?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn event(row: &str) -> Option<u64> {
    let mut words = row.split_once('#')?.1.split_whitespace();
    let seq = words.next()?.parse().ok()?;
    words.next()?.contains('.').then_some(seq)
}

fn events(f: &Frame) -> Vec<u64> {
    f.rows.iter().filter_map(|s| event(s)).collect()
}

fn loaded(f: &Frame) -> R<u64> {
    f.rows
        .iter()
        .rev()
        .find_map(|r| {
            r.split_once("已载入事件 ")?
                .1
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .ok_or_else(|| "missing T05 loaded event count".into())
}

fn selected(row: &str) -> bool {
    row.trim_start().starts_with("> ")
}

fn collapsed(f: &Frame) -> bool {
    !has(f, "展开 ") && !has(f, "全屏 ") && has(f, "焦点 list")
}

fn neighbor(f: &Frame, label: &str) -> R<String> {
    let at = unique(f, label).ok_or("missing or ambiguous target")?;
    f.rows
        .iter()
        .enumerate()
        .filter(|(n, r)| {
            *n != at
                && !selected(r)
                && unique(f, r.trim()).is_some()
                && ((event(r).is_some()
                    && [
                        "public.message",
                        "decision.applied",
                        "candidate.frozen",
                        "handoff.prepared",
                        "evidence.recorded",
                    ]
                    .iter()
                    .any(|k| r.contains(k)))
                    || r.trim_start().starts_with("任务 ")
                    || r.trim_start().starts_with("测试 "))
        })
        .min_by_key(|(n, _)| n.abs_diff(at))
        .map(|(_, r)| r.trim().to_owned())
        .ok_or_else(|| "no visible neighbor".into())
}

impl Target {
    fn label(&self) -> String {
        let event = match self.kind.as_str() {
            "task" => return format!("任务 {}", self.entity),
            "test" => return format!("测试 {}", self.entity),
            "message" => "public.message",
            "tool" => "public.tool_completed",
            "decision" => "decision.applied",
            "evidence" => "evidence.recorded",
            "handoff" => "handoff.prepared",
            _ => "candidate.frozen",
        };
        format!("#{} {event}", self.seq)
    }

    fn chosen(&self, f: &Frame) -> bool {
        unique(f, &self.label()).is_some_and(|n| selected(&f.rows[n]))
    }

    fn header(&self, full: bool) -> String {
        let prefix = if full { "全屏" } else { "展开" };
        format!("{prefix} {} {}", self.kind, self.block_id)
    }

    fn open(&self, f: &Frame, full: bool) -> bool {
        unique(f, &self.header(full)).is_some()
            && !has(f, &self.header(!full))
            && ![
                "读取失败",
                "等待读取",
                "读取中 ",
                "解析中",
                "（正文为空）",
                "二进制",
                "缺口",
            ]
            .iter()
            .any(|s| has(f, s))
    }

    fn home(&self, f: &Frame, full: bool) -> bool {
        self.open(f, full)
            && sequence(f, &self.head).is_some()
            && (self.kind != "tool" || has(f, "窗口 字节 0..262144"))
    }

    fn advanced(&self, f: &Frame) -> Option<usize> {
        if !self.open(f, false) || sequence(f, &self.head).is_some() {
            return None;
        }
        self.interior.windows(2).find_map(|pair| sequence(f, pair))
    }

    fn hit(&self, f: &Frame, marker: &str, last: bool, full: bool) -> bool {
        let (offset, context) = if last {
            (self.x2, &self.last_hit)
        } else {
            (self.x1, &self.first_hit)
        };
        self.open(f, full)
            && has(f, &format!("搜索 {marker} · 字节 {offset} ·"))
            && sequence(f, context).is_some()
    }
}

/// The closed input alphabet. Only a fixed draft and the validated marker can enter an editor.
/// Mouse coordinates are computed after the drain from the last completed frame, also on replay.
enum Action<'a> {
    Draft,
    Anchor,
    List,
    Click(&'a str),
    Open(&'a Target, bool),
    Scroll(bool),
    Wheel(&'a Target, bool),
    Fold,
    Arrow(bool),
    Return(bool, &'a str),
    Enter,
    Page(bool),
    Edge(bool),
    Search,
    Query,
    Match(bool),
    Full,
    Escape,
    Copy,
}

impl Action<'_> {
    fn encode(&self, f: &Frame, plan: &Plan) -> R<(&'static str, Vec<u8>)> {
        let point = |row: Option<usize>| -> R<String> {
            let y = row.ok_or("missing mouse target")?;
            let line = &f.rows[y];
            let text = line.trim_start();
            if text.is_empty() {
                return Err("empty mouse target".into());
            }
            let picked = text.strip_prefix("> ").unwrap_or(text).trim_start();
            let x = line[..line.len() - picked.len()].width() + 1;
            Ok(format!("{x};{}", y + 1))
        };
        let wheel = |down: bool, y| -> R<Vec<u8>> {
            let button = if down { 65 } else { 64 };
            Ok(format!("\x1b[<{button};{}M", point(y)?).into_bytes())
        };
        Ok(match *self {
            Self::Draft => ("draft", format!("{DRAFT}\x1b[D").into_bytes()),
            Self::Anchor => ("anchor", vec![14; 200]),
            Self::List => ("list", vec![9]),
            Self::Click(label) => {
                let xy = point(unique(f, label))?;
                ("click", format!("\x1b[<0;{xy}M\x1b[<0;{xy}m").into_bytes())
            }
            Self::Open(b, mouse) => {
                if !collapsed(f) || !b.chosen(f) {
                    return Err(Stop::Invalid("T05 opening without folded selection".into()).into());
                }
                if mouse {
                    let (_, pair) = Action::Click(&b.label()).encode(f, plan)?;
                    ("double_click", pair.repeat(2))
                } else {
                    Self::Enter.encode(f, plan)?
                }
            }
            Self::Scroll(older) => (
                "scroll",
                wheel(
                    !older,
                    f.rows
                        .iter()
                        .position(|r| event(r).is_some() && !selected(r)),
                )?,
            ),
            Self::Wheel(b, down) => (
                "wheel",
                wheel(
                    down,
                    if down {
                        sequence(f, &b.head)
                    } else {
                        b.advanced(f)
                    },
                )?,
            ),
            Self::Fold => ("fold", vec![b' ']),
            Self::Arrow(down) | Self::Return(down, _) => {
                ("arrow", if down { b"\x1b[B" } else { b"\x1b[A" }.to_vec())
            }
            Self::Enter => ("enter", vec![13]),
            Self::Page(down) => ("page", if down { b"\x1b[6~" } else { b"\x1b[5~" }.to_vec()),
            Self::Edge(end) => ("edge", if end { b"\x1b[F" } else { b"\x1b[H" }.to_vec()),
            Self::Search => ("search", vec![b'/']),
            Self::Query => ("query", plan.marker.as_bytes().to_vec()),
            Self::Match(next) => ("match", vec![if next { b'n' } else { b'N' }]),
            Self::Full => ("full", vec![b'f']),
            Self::Escape => ("escape", vec![27]),
            Self::Copy => ("copy", vec![b'y']),
        })
    }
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
    stamp: i64,
    frame_end: u64,
}

fn edited(f: &Frame) -> bool {
    f.editor_row() == editor_text(DRAFT)
}

fn cursor(f: &Frame) -> bool {
    edited(f) && f.end == End::ShowCup && f.cursor == SIZE.cursor_after(&DRAFT[..DRAFT.len() - 1])
}

impl<'a, 's, 'e, E: Env> Script<'a, 's, 'e, E> {
    fn new(plan: &'a Plan, section: &'s mut Section<'e, E>) -> Self {
        Self {
            plan,
            frame_end: section.parsed,
            section,
            last: None,
            stamp: 0,
        }
    }

    fn feed(&mut self, read: i64, bytes: &[u8]) -> Vec<(Frame, u64, i64)> {
        let frames = self
            .section
            .screen
            .feed_each(bytes, &mut |end, _, _| self.frame_end = end);
        self.section.log_frames(read, bytes.len(), frames)
    }

    fn frame(&self) -> R<&Frame> {
        self.section
            .screen
            .frame()
            .ok_or_else(|| "no completed frame".into())
    }

    fn observe(&mut self, f: &Frame) {
        if let Some(c) = &mut self.last {
            c.stable &= (c.holds)(f);
        }
    }

    // The previous input must hold through every later completed frame, including frames
    // after its first hit in the same chunk and the drain up to the next action.
    fn drain(&mut self) {
        while let Some((read, bytes)) = self.section.next_ready() {
            for (frame, _, _) in self.feed(read, &bytes) {
                self.observe(&frame);
            }
        }
    }

    fn check(&mut self) -> R {
        self.drain();
        self.confirm()
    }

    fn confirm(&mut self) -> R {
        if self.section.ended_at.is_some() {
            return Err(Stop::Invalid("T05 terminal ended".into()).into());
        }
        if self.section.env.term() {
            return Err(Stop::Signal.into());
        }
        if let Some(c) = &self.last {
            let ok = c.stable && (c.holds)(self.frame()?);
            self.section
                .env
                .line("check", Some(c.input), json!({"ok": ok}));
            if !ok {
                return Err(Stop::Invalid(format!("T05 retracted {}", c.name)).into());
            }
        } else {
            self.section.check_chain("T05 attach")?;
        }
        Ok(())
    }

    // Check after choosing coordinates, before recording or writing the press.
    // Even a chunk without a frame end invalidates the choice. Finish that
    // redraw through Env so file replay makes exactly the same decision.
    fn row_update(&mut self, deadline: i64) -> R<Option<(i64, Vec<u8>)>> {
        if self.section.env.term() {
            return Err(Stop::Signal.into());
        }
        if self.section.env.clock() >= deadline {
            return Err(Stop::Invalid("T05 unfinished redraw".into()).into());
        }
        let chunk = if self.frame_end == self.section.parsed {
            self.section.next_ready()
        } else {
            Some(
                self.section
                    .next(deadline)?
                    .ok_or_else(|| Stop::Invalid("T05 unfinished redraw".into()))?,
            )
        };
        if self.section.ended_at.is_some() {
            return Err(Stop::Invalid("T05 terminal ended".into()).into());
        }
        Ok(chunk)
    }

    fn history_page(&self, action: &Action<'_>) -> R<Option<u64>> {
        if !matches!(action, Action::Scroll(true)) {
            return Ok(None);
        }
        // T05's initial upward wheels fetch older pages (feed::tail and
        // history_query both page by 100). A short page exhausts this Run.
        // Subtract the known barrier appends before testing the page size.
        // The project watermark can include other Runs, so a full page is
        // ambiguous: fail closed if no reply arrives by the original deadline.
        let f = self.frame()?;
        let added = watermark(f)
            .and_then(|w| w.checked_sub(self.plan.watermark))
            .ok_or("missing T05 append watermark")?;
        let count = loaded(f)?;
        let initial = count.checked_sub(added).ok_or("invalid T05 event count")?;
        Ok((initial < self.plan.watermark && initial.is_multiple_of(100)).then_some(count))
    }

    fn position<T>(&mut self, choose: impl Fn(&Frame) -> R<T>) -> R<T> {
        let deadline = self.section.env.clock().saturating_add(2 * SECOND);
        loop {
            let choice = choose(self.frame()?);
            let Some((read, bytes)) = self.row_update(deadline)? else {
                return choice;
            };
            for (frame, _, _) in self.feed(read, &bytes) {
                self.observe(&frame);
            }
        }
    }

    fn input(
        &mut self,
        action: Action<'_>,
        name: impl Into<String>,
        predicate: impl Fn(&Frame) -> bool + 'a,
    ) -> R {
        let plan = self.plan;
        let encoded = match action {
            Action::Click(_)
            | Action::Open(_, true)
            | Action::Wheel(..)
            | Action::Scroll(_)
            | Action::Return(..) => self.position(|f| action.encode(f, plan))?,
            _ => {
                self.drain();
                action.encode(self.frame()?, plan)?
            }
        };
        self.send(action, encoded, name.into(), predicate)
    }

    fn send(
        &mut self,
        action: Action<'_>,
        (key, bytes): (&str, Vec<u8>),
        name: String,
        predicate: impl Fn(&Frame) -> bool + 'a,
    ) -> R {
        self.confirm()?;
        let holds = move |f: &Frame| edited(f) && predicate(f);
        let before = self.frame()?;
        if holds(before) {
            return Err(Stop::Invalid(format!("T05 already satisfied: {name}")).into());
        }
        let mut pending = self.history_page(&action)?;
        let (input, start) = self.section.input_line(key, name.clone(), true);
        self.section.write_input(&bytes)?;
        // Only the two-opening functional probe may use the debug matrix's longer
        // search wait for the 20 MiB scan. An opening always uses the ordinary bound.
        let wire = start.saturating_add(self.section.start.bound_ns);
        let deadline = if name == "K4 n tool" {
            wire
        } else {
            wire.min(start.saturating_add(2 * SECOND))
        };
        let mut hit = None;
        let mut stable = true;
        // The first wheel detent at a page edge can fetch history while keeping the
        // viewport anchored. A reveal gesture has up to three detents. It finishes
        // only on a visible change. Never repeat an activation, body wheel or sample.
        let mut detents = if matches!(action, Action::Scroll(true) | Action::Return(_, _)) {
            2
        } else {
            0
        };
        let mut turn = start;
        loop {
            let until = if detents > 0 && pending.is_none() {
                deadline.min(turn.saturating_add(250 * MS))
            } else {
                deadline
            };
            let (read, bytes) = if let Some(chunk) = self.section.next(until)? {
                chunk
            } else {
                turn = self.section.env.clock();
                if detents == 0 || turn >= deadline || self.section.ended_at.is_some() {
                    break;
                }
                let frame = self.frame()?;
                let wheel = match action {
                    Action::Scroll(older) => Action::Scroll(older),
                    // Arrow navigation may leave the returned selection below the viewport.
                    // Only reveal the missing row, never send the arrow a second time.
                    Action::Return(_, text) if !has(frame, text) => Action::Scroll(false),
                    _ => {
                        detents = 0;
                        continue;
                    }
                };
                let encoded = wheel.encode(frame, self.plan);
                // A queued frame may itself acknowledge the arrow or wheel.
                // Run it through the ordinary first-hit logic before deciding.
                if let Some(chunk) = self.row_update(deadline)? {
                    chunk
                } else {
                    pending = self.history_page(&wheel)?;
                    detents -= 1;
                    self.section.write_input(&encoded?.1)?;
                    continue;
                }
            };
            for (frame, seq, at) in self.feed(read, &bytes) {
                if let Some(count) = pending
                    && loaded(&frame)? > count
                {
                    pending = None;
                }
                if hit.is_some() {
                    stable &= holds(&frame);
                } else if holds(&frame) {
                    hit = Some((read, seq, at));
                }
            }
            if hit.is_some() {
                break;
            }
        }
        self.section.awaiting = None;
        if let Some((read, seq, visible)) = hit {
            let status = if read < start {
                "premature"
            } else if visible > wire {
                "late"
            } else {
                "seen"
            };
            self.section
                .env
                .line("outcome", Some(seq), json!({"status": status}));
            if status == "premature" {
                return Err(Stop::Invalid(format!("T05 premature {name}")).into());
            }
            if status == "seen" && visible <= deadline {
                self.stamp = visible;
                self.last = Some(Confirmation {
                    input,
                    name,
                    holds: Box::new(holds),
                    stable,
                });
                // Keep the first visible scroll's original stamp and outcome.
                // A local paint can move rows before the page reanchors them.
                if let Some(count) = pending {
                    while loaded(self.frame()?)? <= count {
                        let Some((read, bytes)) = self.section.next(deadline)? else {
                            return Err(Stop::Required("T05 history page".into()).into());
                        };
                        for (frame, _, _) in self.feed(read, &bytes) {
                            self.observe(&frame);
                        }
                    }
                }
                return Ok(());
            }
        } else {
            self.section.env.line("timeout", Some(input), json!({}));
        }
        self.section.settled(input, &name)?;
        let ok = stable && holds(self.frame()?);
        self.section
            .env
            .line("check", Some(input), json!({"ok": ok}));
        // Distinguish a wrong body from an opening that never painted at all.
        // Do not publish any screen contents in the failure journal.
        if let Action::Open(b, _) = action {
            let frame = self.frame()?;
            if edited(frame) && b.open(frame, false) && sequence(frame, &b.head[..1]).is_some() {
                return Err(Stop::Required(format!("{name} (header and first line only)")).into());
            }
        }
        Err(Stop::Required(name).into())
    }

    fn reveal(&mut self, text: &str, older: bool) -> R {
        let end = self.section.env.clock().saturating_add(12 * SECOND);
        for _ in 0..=20 {
            let action = Action::Scroll(older);
            let plan = self.plan;
            let Some((encoded, prior)) = self.position(|f| {
                if unique(f, text).is_some() {
                    return Ok(None);
                }
                Ok(Some((action.encode(f, plan)?, events(f))))
            })?
            else {
                return Ok(());
            };
            if self.section.env.clock() >= end {
                break;
            }
            self.send(action, encoded, "reveal".into(), move |f| {
                events(f) != prior
            })?;
        }
        Err(Stop::Required("T05 unique visible row".into()).into())
    }

    fn opening(&mut self, b: &'a Target, ordinal: usize) -> R {
        if ordinal == 1 {
            // Do not pair M1 with either press. Time and incoming redraws both come from Env.
            let until = self.stamp.saturating_add(410 * MS);
            while let Some((read, bytes)) = self.section.next(until)? {
                for (f, _, _) in self.feed(read, &bytes) {
                    self.observe(&f);
                }
            }
        }
        let action = Action::Open(b, ordinal == 1);
        let key = format!("t05-first/{}/{ordinal}/{}/{}", b.kind, b.sha256, b.block_id);
        self.input(action, key, move |f| b.home(f, false))
    }

    fn mouse(&mut self, b: &'a Target) -> R {
        let label = b.label();
        self.reveal(&label, true)?;
        // A fresh history page may end with just the long message's selectable
        // line. Its body would paint below the viewport. Approach from the adjacent
        // older page instead, before M1, without selecting or opening the target.
        if b.kind == "message" && events(self.frame()?).last() == Some(&b.seq) {
            let action = Action::Scroll(true);
            let plan = self.plan;
            let (encoded, prior) = self.position(|f| Ok((action.encode(f, plan)?, events(f))))?;
            self.send(action, encoded, "history".into(), move |f| {
                let next = events(f);
                next != prior && next.last().is_some_and(|&seq| seq < b.seq)
            })?;
            self.reveal(&label, false)?;
        }
        let plan = self.plan;
        let (encoded, other) = self.position(|f| {
            let row = neighbor(f, &label)?;
            Ok((Action::Click(&row).encode(f, plan)?, row))
        })?;
        let row = other.clone();
        self.send(
            Action::Click(&other),
            encoded,
            "neighbor".into(),
            move |f| collapsed(f) && unique(f, &row).is_some_and(|i| selected(&f.rows[i])),
        )?;
        self.input(Action::Click(&label), "M1", move |f| {
            b.chosen(f) && collapsed(f) && !f.rows.iter().any(|r| selected(r) && r.contains(&other))
        })?;
        self.opening(b, 1)?;
        self.input(Action::Wheel(b, true), "M3 down", move |f| {
            b.advanced(f).is_some()
        })?;
        self.input(Action::Wheel(b, false), "M3 up", move |f| b.home(f, false))?;
        self.input(Action::Fold, "M3 fold", move |f| {
            collapsed(f) && b.chosen(f)
        })?;
        let down = matches!(b.kind.as_str(), "task" | "tool");
        self.input(Action::Arrow(down), "leave", move |f| {
            collapsed(f) && !b.chosen(f)
        })?;
        self.input(
            Action::Return(!down, &label),
            format!("return {}", b.kind),
            move |f| collapsed(f) && b.chosen(f),
        )?;
        Ok(())
    }

    fn pages(&mut self, b: &'a Target) -> R {
        for ordinal in 2..=self.plan.openings {
            if ordinal > 2 {
                self.input(Action::Fold, "fold", move |f| collapsed(f) && b.chosen(f))?;
            }
            self.opening(b, ordinal)?;
        }
        self.input(Action::Page(true), "K2 down", move |f| {
            b.advanced(f).is_some()
        })?;
        self.input(Action::Page(false), "K2 up", move |f| b.home(f, false))?;
        self.input(Action::Edge(true), "K2 end", move |f| {
            b.open(f, false)
                && sequence(f, &b.last).is_some()
                && sequence(f, &b.head).is_none()
                && (b.kind != "tool" || has(f, "窗口 字节 20709376..20971520"))
        })?;
        self.input(Action::Edge(false), "K2 home", move |f| b.home(f, false))?;
        self.input(Action::Full, "K2 full", move |f| b.home(f, true))?;
        // The mandatory End/Home pair above runs in expansion. Check Q8 separately:
        // short bodies fit entirely in fullscreen and need no further movement.
        let tail = move |f: &Frame| {
            b.open(f, true) && sequence(f, &b.last).is_some() && sequence(f, &b.tail).is_some()
        };
        if !tail(self.frame()?) {
            self.input(Action::Edge(true), "K2 physical tail", tail)?;
            self.input(Action::Edge(false), "K2 full home", move |f| {
                b.home(f, true)
            })?;
        }
        self.input(Action::Escape, "K2 back", move |f| b.home(f, false))
    }

    fn search(&mut self, b: &'a Target) -> R {
        let x = &self.plan.marker;
        self.input(Action::Search, "K3 prompt", |f| has(f, "块内搜索"))?;
        self.input(Action::Query, "K3 query", move |f| {
            has(f, &format!("块内搜索 · {x} · Enter 搜索"))
        })?;
        for (key, last, name) in [
            (Action::Enter, false, "K3"),
            (Action::Match(true), true, "K4 n"),
            (Action::Match(false), false, "K4 N"),
        ] {
            self.input(key, format!("{name} {}", b.kind), move |f| {
                b.hit(f, x, last, false)
            })?;
        }
        self.input(Action::Full, "K5 full", move |f| b.hit(f, x, false, true))?;
        self.input(Action::Escape, "K5 back", move |f| {
            b.hit(f, x, false, false)
        })
    }

    fn append(&mut self, b: &'a Target, n: usize) -> R {
        let plan = self.plan;
        let marker = &plan.marker;
        let receipt = move |f: &Frame| {
            b.hit(f, marker, false, false)
                && has(
                    f,
                    &format!(
                        "copied to file {}/.hoh/exports/{}.txt",
                        plan.project, b.sha256
                    ),
                )
                && has(f, &format!("sha256 {}", b.sha256))
                && has(f, &format!("bytes {}", b.bytes))
        };
        let name = format!(
            "t05-copy/{}/{}/{}/{}",
            b.kind, b.bytes, b.sha256, b.block_id
        );
        self.input(Action::Copy, name, receipt)?;
        self.check()?;
        let window = |f: &Frame| -> Option<Vec<String>> {
            let start = unique(f, &b.header(false))?;
            let end = unique(f, &format!("搜索 {marker} · 字节 {} ·", b.x1))?;
            Some(f.rows.get(start..=end)?.to_vec())
        };
        let before = window(self.frame()?).ok_or("no copy window")?;
        let expected = plan.watermark + n as u64;
        if watermark(self.frame()?) != Some(expected - 1) {
            return Err(Stop::Invalid("T05 pre-barrier watermark".into()).into());
        }
        let k = format!("{}-{n}", SIZE.name());
        let id = format!("t05-append/{n}");
        self.section
            .env
            .write_file(&hold_file(&k, "json"), &json!({"id":id,"hold_ms":0}))?;
        if self.section.wait_file(&hold_file(&k, "on"), 10 * SECOND)? != json!({"n": n}) {
            return Err(Stop::Invalid("wrong T05 barrier".into()).into());
        }
        let end = self.section.env.clock().saturating_add(10 * SECOND);
        while watermark(self.frame()?) != Some(expected) {
            let Some((read, bytes)) = self.section.next(end)? else {
                return Err(Stop::Required(id).into());
            };
            for (frame, _, _) in self.feed(read, &bytes) {
                self.observe(&frame);
            }
        }
        let appended = format!("t05 appended block {n}");
        self.reveal(&appended, false)?;
        if !has(self.frame()?, &plan.anchor()) {
            return Err("T05 parent anchor".into());
        }
        self.reveal(&b.header(false), true)?;
        if !receipt(self.frame()?) || window(self.frame()?).as_ref() != Some(&before) {
            return Err(Stop::Invalid("T05 append moved the body".into()).into());
        }
        self.input(Action::Escape, "K7 search", move |f| {
            b.open(f, false) && !has(f, &format!("搜索 {marker} · 字节"))
        })?;
        self.input(Action::Escape, "K7 expand", move |f| {
            collapsed(f) && b.chosen(f)
        })?;
        self.reveal(&appended, false)?;
        self.input(Action::Escape, "K7 list", move |f| {
            cursor(f) && !has(f, "焦点 list") && has(f, &plan.anchor())
        })
    }
}

impl Plan {
    pub(super) fn execute<E: Env>(&self, section: &mut Section<'_, E>) -> R {
        let mut script = Script::new(self, section);
        script.check()?;
        let frame = script.frame()?;
        if watermark(frame) != Some(self.watermark)
            || !names_run(frame, &self.run_id)
            || !has(frame, "已连接")
        {
            return Err(Stop::Invalid("T05 attach identity".into()).into());
        }
        script.input(Action::Draft, "draft", cursor)?;
        script.input(Action::Anchor, "anchor", |f| {
            cursor(f) && has(f, &self.anchor())
        })?;
        for (i, b) in self.blocks.iter().enumerate() {
            script.input(Action::List, "list", |f| {
                has(f, "焦点 list") && has(f, &self.anchor())
            })?;
            script.mouse(b)?;
            script.pages(b)?;
            script.search(b)?;
            script.append(b, i + 1)?;
        }
        let phase = script.section.phase_line.ok_or("missing T05 phase")?;
        script.section.settled(phase, "T05 end")?;
        script.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_env::journal_line;
    use crate::tui::{Wait, stopped};
    use crate::tui_env::{Chunk, Decoder, Left, Recv, Start};
    use serde_json::Value;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    // A scripted terminal and reader on Section's recorded-call boundary. The TUI
    // processes the press after the redraw, even if the reader is still behind.
    // Only these synthetic frames are printed alongside the journal.
    #[derive(Default)]
    struct Terminal {
        now: Cell<i64>,
        seq: Cell<u64>,
        queue: RefCell<VecDeque<(i64, Vec<u8>)>>,
        clicks: RefCell<Vec<u64>>,
        split: bool,
        drop_page: bool,
        double_click: bool,
    }

    fn paint(top: u64, loaded: u64, picked: u64) -> Vec<u8> {
        let mut text = format!("\x1b[2J\x1b[1;1H焦点 list 已载入事件 {loaded} · #463");
        for y in 3..=8 {
            let seq = top + y - 3;
            let mark = if seq == picked { "> " } else { "  " };
            text.push_str(&format!("\x1b[{y};1H{mark}#{seq} public.message"));
        }
        text.push_str(&format!("\x1b[119;1H{}\x1b[?25l", editor_text(DRAFT)));
        text.into_bytes()
    }

    impl Terminal {
        fn schedule(&self, ms: i64, bytes: Vec<u8>) {
            self.queue
                .borrow_mut()
                .push_back((self.clock() + ms * MS, bytes));
        }
    }

    impl Env for Terminal {
        fn start(&self) -> Option<Start> {
            Some(Start {
                plan_len: 0,
                plan_sha256: digest(&[]),
                bound_ns: 12 * SECOND,
                settle_ns: 100 * MS,
                first_screen_ns: 10 * SECOND,
                size: SIZE,
            })
        }
        fn clock(&self) -> i64 {
            self.now.get()
        }
        fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> (u64, i64) {
            let seq = self.seq.get();
            self.seq.set(seq + 1);
            let at = self.clock();
            println!("{}", journal_line(seq, at, kind, of, fields));
            (seq, at)
        }
        fn term(&self) -> bool {
            // End at the M1/M2 boundary, once M1 has painted.
            self.clicks.borrow().len() == 2 && self.queue.borrow().is_empty()
        }
        fn try_recv(&self) -> Recv {
            self.recv(0)
        }
        fn recv(&self, wait: i64) -> Recv {
            let until = self.clock() + wait;
            let mut q = self.queue.borrow_mut();
            if let Some((at, bytes)) = q.pop_front_if(|(at, _)| *at <= until) {
                self.now.set(at);
                Recv::Chunk(Chunk::Bytes(at, bytes))
            } else {
                self.now.set(until);
                Recv::Nothing
            }
        }
        fn write(&self, bytes: &[u8]) -> rustix::io::Result<usize> {
            if bytes == b"\x1b[A" {
                // The returning selection starts painting before the 250 ms
                // detent. Its end arrives just after it. A wheel would hide it.
                let mut frame = paint(217, 384, 220);
                self.schedule(240, frame.drain(..frame.len() - 6).collect());
                self.schedule(260, frame);
            } else if bytes.starts_with(b"\x1b[<64;") {
                // Either the local scroll paints before history, or history has
                // painted but the next redraw straddles the reader's chunks.
                let mut first = paint(218, if self.split { 384 } else { 300 }, 0);
                let mut moved = paint(217, 384, 0);
                if self.split {
                    first.extend(moved.drain(..moved.len() - 6));
                }
                println!("wheel: 10ms #219 y=4 #220 y=5; redraw: 90ms #219 y=5 #220 y=6");
                self.schedule(10, first);
                if !self.drop_page {
                    self.schedule(90, moved);
                }
            } else {
                assert!(
                    !bytes.starts_with(b"\x1b[<65;"),
                    "extra wheel while the returning selection is painting"
                );
                let sgr = std::str::from_utf8(bytes).unwrap();
                let y: u64 = sgr
                    .strip_prefix("\x1b[<0;3;")
                    .unwrap()
                    .split_once('M')
                    .unwrap()
                    .0
                    .parse()
                    .unwrap();
                let pair = format!("\x1b[<0;3;{y}M\x1b[<0;3;{y}m");
                assert_eq!(sgr, pair.repeat(if self.double_click { 2 } else { 1 }));
                let picked = 217 + y - 3;
                println!(
                    "press at {}ms y={y} handled on redrawn rows: > #{picked}",
                    self.clock() / MS
                );
                self.clicks.borrow_mut().push(picked);
                self.schedule(100, paint(217, 384, picked));
            }
            Ok(bytes.len())
        }

        fn scanning(&self) -> bool {
            false
        }
        fn decoded(&self, _: Decoder, _: u64, _: &[u8]) {
            unreachable!()
        }
        fn read_plan(&self) -> Result<Vec<u8>, String> {
            unreachable!()
        }
        fn wait_file(&self, _: &str, _: i64) -> Result<Value, Wait> {
            unreachable!()
        }
        fn write_file(&self, _: &str, _: &Value) -> Result<(), String> {
            unreachable!()
        }
        fn start_reader(&self) -> Result<(), String> {
            unreachable!()
        }
        fn spawn_tui(&self) -> Result<u32, String> {
            unreachable!()
        }
        fn tui_identity(&self, _: u32) -> Result<(String, u64), String> {
            unreachable!()
        }
        fn publish(&self) -> Result<(), String> {
            unreachable!()
        }
        fn arm(&self, _: u32) -> Result<(), String> {
            unreachable!()
        }
        fn edge(&self, _: i64) -> Result<Option<(u64, u64)>, String> {
            unreachable!()
        }
        fn leave(&self, _: i64) -> Result<Option<Left>, String> {
            unreachable!()
        }
        fn set_winsize(&self, _: Size, _: u64) -> rustix::io::Result<()> {
            unreachable!()
        }
        fn stop_reader(&self) {
            unreachable!()
        }
        fn join_reader(&self) {
            unreachable!()
        }
        fn close(&self) -> bool {
            unreachable!()
        }
        fn stop(&self) -> bool {
            unreachable!()
        }
        fn poll(&self) -> rustix::io::Result<usize> {
            unreachable!()
        }
        fn read(&self, _: &mut [u8]) -> rustix::io::Result<usize> {
            unreachable!()
        }
        fn send(&self, _: Chunk) -> bool {
            unreachable!()
        }
    }

    fn plan() -> Plan {
        Plan {
            scenario: NAME.into(),
            exec_id: String::new(),
            project: String::new(),
            project_id: String::new(),
            run_id: String::new(),
            candidate_id: String::new(),
            marker: String::new(),
            watermark: 463,
            openings: 2,
            blocks: KINDS.map(|kind| Target {
                kind: kind.into(),
                seq: 220,
                block_id: String::new(),
                entity: String::new(),
                sha256: String::new(),
                bytes: 0,
                x1: 0,
                x2: 0,
                head: Default::default(),
                interior: vec![],
                tail: vec![],
                last: Default::default(),
                first_hit: vec![],
                last_hit: vec![],
            }),
        }
    }

    fn prepare(split: bool) -> R {
        let env = Terminal {
            split,
            ..Terminal::default()
        };
        let mut section = Section::new(&env)?;
        section.phase(SIZE);
        section.feed(0, &paint(263, 300, 0));
        let plan = plan();
        let mut script = Script::new(&plan, &mut section);
        let error = script.mouse(&plan.blocks[0]).unwrap_err();
        let (why, _) = stopped(&*error);
        env.line("stop", None, json!({"why":why}));
        let frame = script.frame()?;
        println!(
            "last frame {} selected {:?}",
            frame.index,
            frame.rows.iter().find(|r| selected(r))
        );
        assert_eq!(*env.clicks.borrow(), [219, 220], "{why}");
        assert_eq!(why, "signal");
        assert_eq!(script.stamp, 290 * MS);
        assert!(plan.blocks[0].chosen(frame));
        Ok(())
    }

    #[test]
    fn test_012_01_neighbor_waits_for_history_paint() -> R {
        prepare(false)
    }

    #[test]
    fn test_012_01_neighbor_rechecks_a_split_redraw() -> R {
        prepare(true)
    }

    #[test]
    fn test_012_01_m1_recomputes_the_encoded_position() -> R {
        let env = Terminal::default();
        let mut section = Section::new(&env)?;
        section.phase(SIZE);
        section.feed(0, &paint(218, 384, 219));
        let mut moved = paint(217, 384, 219);
        env.schedule(0, moved.drain(..moved.len() - 6).collect());
        env.schedule(20, moved);
        let plan = plan();
        let target = &plan.blocks[0];
        let mut script = Script::new(&plan, &mut section);
        script.input(Action::Click(&target.label()), "M1", |f| target.chosen(f))?;
        assert_eq!(*env.clicks.borrow(), [220]);
        assert_eq!(script.stamp, 120 * MS);
        Ok(())
    }

    #[test]
    fn test_012_01_return_finishes_the_arrow_frame_before_a_detent() -> R {
        let env = Terminal::default();
        let mut section = Section::new(&env)?;
        section.phase(SIZE);
        section.feed(0, &paint(263, 384, 264));
        let plan = plan();
        let target = &plan.blocks[0];
        let mut script = Script::new(&plan, &mut section);
        script.input(
            Action::Return(false, &target.label()),
            "return message",
            |f| target.chosen(f),
        )?;
        assert_eq!(script.stamp, 260 * MS);
        Ok(())
    }

    #[test]
    fn test_012_01_missing_history_stops_before_the_click() -> R {
        let env = Terminal {
            drop_page: true,
            ..Terminal::default()
        };
        let mut section = Section::new(&env)?;
        section.phase(SIZE);
        section.feed(0, &paint(263, 300, 0));
        let plan = plan();
        let mut script = Script::new(&plan, &mut section);
        let error = script.mouse(&plan.blocks[0]).unwrap_err();
        assert_eq!(
            stopped(&*error).0,
            "predicate: required input T05 history page not seen"
        );
        assert_eq!(script.stamp, 10 * MS, "keep the first local scroll paint");
        assert_eq!(env.clock(), 2 * SECOND);
        assert!(env.clicks.borrow().is_empty());
        Ok(())
    }

    #[test]
    fn test_012_01_an_unanswered_opening_is_never_retried() -> R {
        let env = Terminal {
            double_click: true,
            ..Terminal::default()
        };
        let mut section = Section::new(&env)?;
        section.phase(SIZE);
        section.feed(0, &paint(218, 384, 220));
        // The redraw straddles the end of the M1 guard. The terminal echoes
        // the selection but never opens the body.
        let mut moved = paint(217, 384, 220);
        env.schedule(400, moved.drain(..moved.len() - 6).collect());
        env.schedule(430, moved);
        let plan = plan();
        let mut script = Script::new(&plan, &mut section);
        let error = script.opening(&plan.blocks[0], 1).unwrap_err();
        assert!(
            stopped(&*error)
                .0
                .starts_with("predicate: required input t05-first/message/1/")
        );
        assert_eq!(*env.clicks.borrow(), [220]);
        assert_eq!(env.clock(), (430 + 2000 + 100) * MS);
        Ok(())
    }
}

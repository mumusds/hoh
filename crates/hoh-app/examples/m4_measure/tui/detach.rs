//! The detach while the product's writer is busy (M4-T10 S3-A R4; done_when `writer忙时脱离≤1s`), scenario `t10-detach`: EIGHT
//! TUIs on one Run, attached and settled before the large Tool block begins, detached one after the other while the host
//! commits its parts.
//!
//! A TUI's turn ([`Script::run`]; the process around the eight: [`super::eight`]): the round writes its [`TURN`]; Ctrl+C on the empty draft opens the menu, whose cursor
//! stands on [`DETACH`]; the lock poller (`lock_poll.py`) is asked for its word; until it comes every frame is parsed as it
//! is drawn; then the last complete frame has to show the menu on that choice, and ONE Enter is written. The TUI's end is
//! its own: seen on the driver's own child before the PTY is hung up, and never helped by a signal. A TUI that does not end is
//! a failed sample. Nothing here judges the second or the writer: `tui_judge.py` does, from the journals.
use super::{Env, MS, Opts, Predicate, R, SECOND, Section, Size, Stop};
use crate::screen::menu_choice;
use crate::tui_env::TURN;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

pub(super) const NAME: &str = "t10-detach";
pub(super) const SIZE: Size = Size { cols: 80, rows: 24 };
/// How many TUIs a round detaches: no ninth, no repeat.
pub(super) const SAMPLES: usize = 8;
/// The menu's first choice (crates/hoh-client/src/tui/app.rs `choices`), and the key that opens the menu.
const DETACH: &str = "脱离";
const CTRL_C: &[u8] = b"\x03";
/// The turn comes once the TUIs before this one ended, after the block began.
const TURN_NS: i64 = 300 * SECOND;
/// Between two looks at the turn's file, and the longest wait for the poller's word between two looks at the PTY.
const LOOK_NS: i64 = 10 * MS;
const EDGE_NS: i64 = MS;
/// How long the poller may find no hold, and how long the TUI may take to end: facility bounds, each a failed sample.
const HOLD_NS: i64 = 10 * SECOND;
const LEAVE_NS: i64 = 10 * SECOND;
/// The TUI's leave of the alternate screen and the step that ends its restore (crates/hoh-client/src/tui/terminal.rs `close`).
const LEAVE_SCREEN: &[u8] = b"\x1b[?1049l";
const SHOW: &[u8] = b"\x1b[?25h";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    scenario: String,
    exec_id: String,
    project: String,
    run_id: String,
}

/// Whether the outer screen is restored by these bytes, all of them since the Enter: the alternate screen left, and after
/// it the cursor shown, each sequence whole.
fn restored(bytes: &[u8]) -> bool {
    let after = |bytes: &[u8], what: &[u8]| {
        let at = bytes.windows(what.len()).position(|w| w == what)?;
        Some(at + what.len())
    };
    after(bytes, LEAVE_SCREEN).is_some_and(|at| after(&bytes[at..], SHOW).is_some())
}

/// One TUI's detach in its section.
struct Script<'s, 'e, E: Env> {
    section: &'s mut Section<'e, E>,
}

impl<E: Env> Script<'_, '_, E> {
    /// What was read by now; the TUI's end, a signal or the deadline of what is waited for ends the turn. The last two are
    /// asked after each chunk: a TUI that writes on without a pause has always one ready.
    fn drain(&mut self, end: i64, what: &str) -> R {
        loop {
            let ready = self.section.next_ready();
            if let Some((read, bytes)) = &ready {
                self.section.feed(*read, bytes);
            }
            if self.section.ended_at.is_some() {
                return Err(Stop::Invalid("the TUI ended before its Enter".into()).into());
            }
            if self.section.env.term() {
                return Err(Stop::Signal.into());
            }
            if ready.is_none() {
                return Ok(());
            }
            if self.section.env.clock() >= end {
                return Err(Stop::Required(what.into()).into());
            }
        }
    }

    fn run(&mut self, who: u32) -> R {
        self.turn()?;
        self.section.check_chain("the detach")?;
        let menu = Predicate::Choice(DETACH.to_owned());
        if menu.holds(&self.section.screen) {
            return Err(Stop::Invalid("the menu is open before its key".into()).into());
        }
        let (input, start) = self.section.input_line("ctrl_c", menu.text(), true);
        self.section.write_input(CTRL_C)?;
        let outcome = self.section.outcome(input, start, &menu)?;
        self.section.after(input, "the menu", &outcome, true)?;
        let poll = self.hold(who)?;
        let shown = self.section.screen.frame().and_then(menu_choice);
        if shown != Some(DETACH) {
            return Err(Stop::Invalid("the menu's cursor left the detach".into()).into());
        }
        let choice = json!({"choice": shown, "poll": poll});
        let of = self.section.last_frame;
        let (enter, entering) = self.section.env.line("enter", of, choice);
        self.section.write_input(b"\r")?;
        let (_, written) = self.section.env.line("entered", Some(enter), json!({}));
        self.leave(entering, written.saturating_add(LEAVE_NS))
    }

    fn turn(&mut self) -> R {
        let end = self.section.env.clock().saturating_add(TURN_NS);
        loop {
            match self.section.wait_file(TURN, 0) {
                Ok(_) => return Ok(()),
                Err(e) if e.is::<Stop>() => return Err(e),
                Err(_) => {}
            }
            let now = self.section.env.clock();
            if now >= end {
                return Err(Stop::Required("the turn".into()).into());
            }
            while let Some((read, bytes)) = self.section.next(now.saturating_add(LOOK_NS))? {
                self.section.feed(read, &bytes);
            }
            self.drain(end, "the turn")?;
        }
    }

    /// The poll at which the poller saw the hold long enough: its word, for this TUI, and what was read by then.
    fn hold(&mut self, who: u32) -> R<u64> {
        self.section.env.arm(who)?;
        let end = self.section.env.clock().saturating_add(HOLD_NS);
        let what = "a hold of the writer";
        loop {
            self.drain(end, what)?;
            match self.section.env.edge(EDGE_NS)? {
                Some((other, _)) if other != u64::from(who) => {
                    return Err(Stop::Invalid("the poller's word is for another TUI".into()).into());
                }
                Some((_, poll)) => {
                    self.drain(end, what)?;
                    return Ok(poll);
                }
                None if self.section.env.clock() >= end => {
                    return Err(Stop::Required(what.into()).into());
                }
                None => {}
            }
        }
    }

    /// The end the TUI makes for itself: the outer screen's restore as its bytes are parsed, its process's exit as the kernel
    /// says it, then whatever its terminal still held, to the reader's own end of it: a deadline says nothing of what may
    /// still come. A chunk that was read before the Enter (`entering`) is no part of the restore, whenever it is taken.
    fn leave(&mut self, entering: i64, end: i64) -> R {
        let child = self.section.child_line;
        let mut since = Vec::new();
        let mut whole = false;
        while !whole && let Some((read, bytes)) = self.section.next(end)? {
            self.section.feed(read, &bytes);
            if read >= entering {
                since.extend_from_slice(&bytes);
            }
            whole = restored(&since);
            if whole {
                self.section.env.line("restore", child, json!({}));
            }
        }
        let rest = end.saturating_sub(self.section.env.clock()).max(0);
        let Some(left) = self.section.env.leave(rest)? else {
            return Err(Stop::Required("the TUI's own end".into()).into());
        };
        let how = json!({"exit": left.exit, "signal": left.signal, "start_time": left.start_time});
        self.section.env.line("left", child, how);
        while let Some((read, bytes)) = self.section.next(end)? {
            self.section.feed(read, &bytes);
        }
        if !whole {
            return Err(Stop::Required("the restored screen".into()).into());
        }
        if self.section.ended_at.is_none() {
            return Err(Stop::Invalid("the TUI's output did not end".into()).into());
        }
        Ok(())
    }
}

impl Plan {
    pub(super) fn parse(raw: &[u8]) -> R<Self> {
        let plan: Self = serde_json::from_slice(raw)?;
        let named = [&plan.exec_id, &plan.project, &plan.run_id];
        if plan.scenario != NAME || named.iter().any(|s| s.is_empty()) {
            return Err("invalid detach plan".into());
        }
        Ok(plan)
    }

    pub(super) fn validate_options(&self, opts: &Opts, project: &Path) -> R {
        let prefix = format!("hoh-m4-tui-{}-", self.exec_id);
        let units: Vec<&str> = opts.opt("tui-units").unwrap_or("").split(',').collect();
        let named = |u: &&str| {
            u.strip_prefix(&prefix)
                .is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
        };
        let mut distinct = units.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if units.len() != SAMPLES
            || distinct.len() != SAMPLES
            || !units.iter().all(named)
            || opts.get("run")? != self.run_id
            || project != Path::new(&self.project)
        {
            return Err("the detach's options do not match its plan".into());
        }
        Ok(())
    }

    pub(super) fn execute<E: Env>(&self, section: &mut Section<'_, E>) -> R {
        let who = section.child_pid.ok_or("tui")?;
        let mut script = Script { section };
        script.run(who)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Expect, Wait, stopped};
    use super::*;
    use crate::screen::testing::{menu, ratatui_frame};
    use crate::tui_env::{Chunk, Decoder, Left, Recv, Start};
    use serde_json::Value;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    const WHO: u32 = 4242;
    const CHOICES: [&str; 3] = [DETACH, "保留运行并退出", "取消 Run"];
    /// What the product writes at its end (terminal.rs `close`), and more of it after the restore is whole.
    const CLOSE: &[u8] = b"\x1b[<u\x1b[?2004l\x1b[?1049l\x1b[?25h";

    /// The TUI and the poller of a detach on Section's recorded-call boundary: what each key and each word brings.
    struct Terminal {
        now: Cell<i64>,
        lines: RefCell<Vec<(String, Option<u64>, Value)>>,
        /// What the PTY's reader has read, each at its time; None: its end.
        queue: RefCell<VecDeque<(i64, Option<Vec<u8>>)>>,
        writes: RefCell<Vec<Vec<u8>>>,
        armed: RefCell<Vec<u32>>,
        /// The choice the menu opens on; the one it stands on once the word comes.
        opens: usize,
        moves: Option<usize>,
        /// How many whole frames of the menu the PTY's reader gets in one read.
        frames: usize,
        word: (u64, u64),
        /// What the TUI writes after the Enter, a chunk each; how long after the Enter it is read, and whether an end follows.
        closes: Vec<Vec<u8>>,
        read_after: i64,
        ends: bool,
        left: Option<Left>,
        /// Without a turn the round's file never comes. `flood`: from then on, or from the poller's question on, something is
        /// ready at each look, so long after the one before. `term`: when the driver is told to stop.
        turn: bool,
        flood: Option<i64>,
        term: i64,
        looks: Cell<u32>,
    }

    impl Default for Terminal {
        fn default() -> Self {
            Terminal {
                now: Cell::new(0),
                lines: RefCell::default(),
                queue: RefCell::default(),
                writes: RefCell::default(),
                armed: RefCell::default(),
                opens: 0,
                moves: None,
                frames: 1,
                word: (WHO.into(), 77),
                closes: vec![CLOSE.to_vec()],
                read_after: MS,
                ends: true,
                turn: true,
                flood: None,
                term: i64::MAX,
                looks: Cell::new(0),
                left: Some(Left {
                    exit: Some(0),
                    signal: None,
                    start_time: 9,
                }),
            }
        }
    }

    impl Terminal {
        fn draws(&self, bytes: Vec<u8>) {
            let at = self.now.get() + MS;
            self.queue.borrow_mut().push_back((at, Some(bytes)));
        }

        fn floods(&self) -> Option<i64> {
            let from = !self.turn || !self.armed.borrow().is_empty();
            self.flood.filter(|_| from)
        }

        /// One turn: how it ended, and the kinds of the journal's lines from the menu's key on.
        fn turn(&self) -> (Result<(), String>, Vec<String>) {
            let mut section = Section::new(self).unwrap();
            section.phase(SIZE);
            section.feed(0, &ratatui_frame(SIZE, ""));
            section.expect = Some(Expect {
                line: section.phase_line.unwrap(),
                id: "first-screen".into(),
                predicate: Predicate::Frame {
                    size: SIZE,
                    line: String::new(),
                    after_clear: None,
                },
            });
            let mut script = Script {
                section: &mut section,
            };
            let ended = script.run(WHO).map_err(|e| stopped(&*e).0);
            let lines = self.lines.borrow();
            let kinds = lines.iter().map(|l| l.0.clone());
            (ended, kinds.skip_while(|k| k != "input").collect())
        }

        fn line_of(&self, kind: &str) -> (usize, Option<u64>, Value) {
            let lines = self.lines.borrow();
            let at = lines.iter().position(|l| l.0 == kind).expect(kind);
            (at, lines[at].1, lines[at].2.clone())
        }
    }

    impl Env for Terminal {
        fn start(&self) -> Option<Start> {
            Some(Start {
                plan_len: 0,
                plan_sha256: String::new(),
                bound_ns: 2 * SECOND,
                settle_ns: 100 * MS,
                first_screen_ns: 10 * SECOND,
                size: SIZE,
            })
        }
        fn clock(&self) -> i64 {
            self.now.get()
        }
        fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> (u64, i64) {
            let mut lines = self.lines.borrow_mut();
            lines.push((kind.to_owned(), of, fields));
            (u64::try_from(lines.len()).unwrap() - 1, self.now.get())
        }
        fn term(&self) -> bool {
            self.now.get() >= self.term
        }
        fn try_recv(&self) -> Recv {
            self.recv(0)
        }
        fn recv(&self, wait: i64) -> Recv {
            let until = self.now.get() + wait;
            let due = self.queue.borrow_mut().pop_front_if(|q| q.0 <= until);
            if let Some((at, bytes)) = due {
                self.now.set(self.now.get().max(at));
                return Recv::Chunk(bytes.map_or(Chunk::End(at), |b| Chunk::Bytes(at, b)));
            }
            if let Some(step) = self.floods() {
                self.looks.set(self.looks.get() + 1);
                assert!(self.looks.get() < 40_000, "it reads on past every end");
                self.now.set(self.now.get() + step);
                return Recv::Chunk(Chunk::Bytes(self.now.get(), b"x".to_vec()));
            }
            self.now.set(until);
            Recv::Nothing
        }
        fn write(&self, bytes: &[u8]) -> rustix::io::Result<usize> {
            self.writes.borrow_mut().push(bytes.to_vec());
            match bytes {
                CTRL_C => self.draws(menu(&CHOICES, self.opens).repeat(self.frames)),
                b"\r" => {
                    // What the driver says it does next, it says before it does it.
                    let lines = self.lines.borrow();
                    let last = lines.last().map(|l| l.0.as_str());
                    assert_eq!(last, Some("enter"), "the CR before its line");
                    let mut queue = self.queue.borrow_mut();
                    let at = self.now.get() + self.read_after;
                    for bytes in &self.closes {
                        queue.push_back((at, Some(bytes.clone())));
                    }
                    if self.ends {
                        queue.push_back((at.max(self.now.get()), None));
                    }
                }
                other => panic!("a key the detach has not: {other:?}"),
            }
            Ok(bytes.len())
        }
        fn arm(&self, who: u32) -> Result<(), String> {
            self.armed.borrow_mut().push(who);
            Ok(())
        }
        fn edge(&self, wait: i64) -> Result<Option<(u64, u64)>, String> {
            self.now.set(self.now.get() + wait);
            if let Some(at) = self.moves {
                self.queue
                    .borrow_mut()
                    .push_back((self.now.get(), Some(menu(&CHOICES, at))));
            }
            Ok(Some(self.word))
        }
        fn leave(&self, _: i64) -> Result<Option<Left>, String> {
            Ok(self.left)
        }
        fn wait_file(&self, name: &str, _: i64) -> Result<Value, Wait> {
            assert_eq!(name, TURN);
            if self.turn {
                Ok(json!({"turn": 1}))
            } else {
                Err(Wait::Failed("not yet".into()))
            }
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

    /// The menu by the product's own key, the poller asked for this TUI, one Enter on the frame that shows the choice, then the
    /// restore and the TUI's own end, in that order.
    #[test]
    fn t10s3a_the_detach_is_one_enter_on_the_last_frame_of_the_menu() {
        let t = Terminal::default();
        let (ended, kinds) = t.turn();
        ended.unwrap();
        assert_eq!(*t.writes.borrow(), [CTRL_C, b"\r"]);
        assert_eq!(*t.armed.borrow(), [WHO]);
        let want = "input out frame outcome enter entered out restore left";
        assert_eq!(kinds.join(" "), want);
        let (at, of, enter) = t.line_of("enter");
        assert_eq!(enter, json!({"choice": DETACH, "poll": 77}));
        let frame = t.lines.borrow().iter().rposition(|l| l.0 == "frame");
        assert_eq!(of.map(|n| usize::try_from(n).unwrap()), frame);
        assert_eq!(t.line_of("entered").1, Some(u64::try_from(at).unwrap()));
        let left = json!({"exit": 0, "signal": null, "start_time": 9});
        assert_eq!(t.line_of("left").2, left);
    }

    /// Two frames in one read, the first of them already the menu: the Enter is on the second.
    #[test]
    fn t10s3a_the_enter_is_on_the_last_of_two_frames_in_one_read() {
        let t = Terminal {
            frames: 2,
            ..Terminal::default()
        };
        let (ended, kinds) = t.turn();
        ended.unwrap();
        let want = "input out frame frame outcome enter entered out restore left";
        assert_eq!(kinds.join(" "), want);
        let frame = t.lines.borrow().iter().rposition(|l| l.0 == "frame");
        let of = t.line_of("enter").1;
        assert_eq!(of.map(|n| usize::try_from(n).unwrap()), frame);
    }

    /// The cursor on another choice, from the start or by the time of the word: no Enter.
    #[test]
    fn t10s3a_a_cursor_on_another_choice_gets_no_enter() {
        for (opens, moves) in [(1, None), (0, Some(1)), (0, Some(2))] {
            let t = Terminal {
                opens,
                moves,
                ..Terminal::default()
            };
            let (ended, kinds) = t.turn();
            assert!(ended.is_err(), "{opens} {moves:?}");
            assert_eq!(*t.writes.borrow(), [CTRL_C], "{opens} {moves:?}");
            assert!(!kinds.iter().any(|k| k == "enter"), "{kinds:?}");
        }
    }

    #[test]
    fn t10s3a_the_pollers_word_for_another_tui_gets_no_enter() {
        let t = Terminal {
            word: (u64::from(WHO) + 1, 77),
            ..Terminal::default()
        };
        let why = t.turn().0.unwrap_err();
        assert!(why.starts_with("observation_invalid"), "{why}");
        assert_eq!(*t.writes.borrow(), [CTRL_C]);
    }

    /// R4: `?1049l and what follows it`: cut before any byte of it, up to the last one, the outer screen is not restored.
    #[test]
    fn t10s3a_a_restore_cut_before_its_last_byte_is_none() {
        assert!(restored(CLOSE));
        for n in 0..CLOSE.len() {
            assert!(!restored(&CLOSE[..n]), "{n} of {} bytes", CLOSE.len());
        }
        assert!(!restored(b"\x1b[?25h\x1b[?1049l"), "shown before the leave");
        let t = Terminal {
            closes: vec![CLOSE[..CLOSE.len() - 1].to_vec()],
            ..Terminal::default()
        };
        let (ended, kinds) = t.turn();
        assert_eq!(
            ended.unwrap_err(),
            "predicate: required input the restored screen not seen"
        );
        assert!(!kinds.iter().any(|k| k == "restore"), "{kinds:?}");
        assert!(kinds.iter().any(|k| k == "left"), "{kinds:?}");
    }

    /// T10S3P3-R-105: the PTY's reader may cut the restore anywhere, and something may follow it: its line is after the chunk
    /// that has its last byte, and what follows is read before the run ends.
    #[test]
    fn t10s3a_a_restore_in_any_pieces_is_whole_with_its_last_byte() {
        let whole = CLOSE.len();
        for n in 1..whole {
            let t = Terminal {
                closes: vec![CLOSE[..n].to_vec(), CLOSE[n..].to_vec()],
                ..Terminal::default()
            };
            let (ended, kinds) = t.turn();
            ended.unwrap();
            let want = "enter entered out out restore left";
            assert!(kinds.join(" ").ends_with(want), "cut at {n}: {kinds:?}");
        }
        let mut closes: Vec<Vec<u8>> = CLOSE.iter().map(|b| vec![*b]).collect();
        closes.push(b"\x1b[0m\r\nbye".to_vec());
        let t = Terminal {
            closes,
            ..Terminal::default()
        };
        let (ended, kinds) = t.turn();
        ended.unwrap();
        let want = format!("entered {}restore left out", "out ".repeat(whole));
        assert!(kinds.join(" ").ends_with(&want), "{kinds:?}");
    }

    /// T10S3P3-R-107: bytes the reader had before the Enter are no restore of it, also when they are taken after it.
    #[test]
    fn t10s3a_a_restore_read_before_the_enter_is_none() {
        let t = Terminal {
            read_after: -1,
            ..Terminal::default()
        };
        let (ended, kinds) = t.turn();
        assert_eq!(
            ended.unwrap_err(),
            "predicate: required input the restored screen not seen"
        );
        assert!(!kinds.iter().any(|k| k == "restore"), "{kinds:?}");
        let t = Terminal {
            read_after: 0,
            ..Terminal::default()
        };
        t.turn().0.unwrap();
    }

    /// T10S3P3-R-108: the last byte is the last one once the reader says that there is no more: time running out says nothing.
    #[test]
    fn t10s3a_an_output_without_its_end_is_no_sample() {
        let t = Terminal {
            ends: false,
            ..Terminal::default()
        };
        let (ended, kinds) = t.turn();
        let why = ended.unwrap_err();
        assert!(why.starts_with("observation_invalid"), "{why}");
        assert!(why.contains("the TUI's output did not end"), "{why}");
        assert!(kinds.iter().any(|k| k == "left"), "{kinds:?}");
    }

    /// T10S3P3-R-113: a TUI that writes without a pause keeps no wait of the turn from its deadline, nor from the driver's stop.
    #[test]
    fn t10s3a_a_tui_that_writes_on_ends_no_later() {
        let stop = 3 * SECOND;
        for (turn, term, step, why, latest) in [
            (
                true,
                i64::MAX,
                MS,
                "predicate: required input a hold of the writer not seen",
                11 * SECOND,
            ),
            (true, stop, MS, "signal", stop + SECOND),
            (
                false,
                i64::MAX,
                100 * MS,
                "predicate: required input the turn not seen",
                TURN_NS + SECOND,
            ),
            (false, stop, 100 * MS, "signal", stop + SECOND),
        ] {
            let t = Terminal {
                turn,
                term,
                flood: Some(step),
                ..Terminal::default()
            };
            let (ended, kinds) = t.turn();
            assert_eq!(ended.unwrap_err(), why, "{turn} {term}");
            assert!(t.now.get() <= latest, "{why}: {}", t.now.get());
            assert!(!kinds.iter().any(|k| k == "enter"), "{kinds:?}");
        }
    }

    /// How the TUI ended is written as it was, a signal too; one that did not end leaves no `left`.
    #[test]
    fn t10s3a_the_tuis_end_is_written_as_it_was() {
        let killed = Left {
            exit: None,
            signal: Some(9),
            start_time: 9,
        };
        let t = Terminal {
            left: Some(killed),
            ..Terminal::default()
        };
        t.turn().0.unwrap();
        let left = json!({"exit": null, "signal": 9, "start_time": 9});
        assert_eq!(t.line_of("left").2, left);
        let t = Terminal {
            left: None,
            ..Terminal::default()
        };
        let (ended, kinds) = t.turn();
        assert_eq!(
            ended.unwrap_err(),
            "predicate: required input the TUI's own end not seen"
        );
        assert!(!kinds.iter().any(|k| k == "left"), "{kinds:?}");
    }
}

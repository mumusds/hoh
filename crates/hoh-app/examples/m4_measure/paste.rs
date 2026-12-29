//! `m4_measure paste`: the outer terminal of the paste RSS sub-case (TEST-015-03, M4-T07 S5b; CR-028 §4 "未完成 paste 最多
//! 保留 1 MiB 正文", ADR-042's budget row `粘贴 RSS 增量 ≤16 MiB`).
//!
//! The measured release `hoh attach RUN` on a PTY of this driver in its own literal scope, started as `m4_measure tui`
//! starts it ([`crate::tui::tui_command`]), without a proxy and without any debug hook of the product:
//!
//! 1. `D/ready.json`, then the wait for `D/release`.
//! 2. The first screen, a quiet screen, a short draft typed; `D/tui.json`, the wait for `D/tui-registered.json` (the
//!    orchestrator's readback) and for `D/sampling.json` (its VmRSS sampler ticks: scripts/product/m4measure/rss_poll.py).
//! 3. The idle window; then `ESC[200~` and [`BODY`] bytes without an end marker, written to the last byte while the TUI's
//!    output is read; then the settle window. The TUI's VmHWM is read after the idle window and after the settle window
//!    (S5B-N1): the kernel's peak, for one that came and went between two of the sampler's ticks.
//! 4. The end marker, the frame that shows the refusal, then one ordinary key and the frame that shows it.
//! 5. `D/paste.json`, the wait for `D/sampled.json` (the sampler has ended: every tick is of the live TUI), the hang-up.
//!
//! It judges nothing: `paste.json` holds the windows on its CLOCK_MONOTONIC, the bytes each `write()` took and the
//! screens it saw; scripts/product/m4measure/judge.py `paste_rss` decides from them and from the sampler's raw ticks.

use crate::parts::mono_ns;
use crate::screen::{Frame, PROMPT, Predicate, Screen, Size};
use crate::tui::{
    Opt, Opts, R, Stop, Takes, clock, end_child, identity, open_pty, read_identity, tui_command,
    wait_json, write_json,
};
use crate::tui_env::Master;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const SECOND: i64 = 1_000_000_000;
const START_MARKER: &[u8] = b"\x1b[200~";
const END_MARKER: &[u8] = b"\x1b[201~";
/// The unfinished paste's body: 64 MiB of blocks that hold what would be Enter, a slash command and Ctrl+C as keys.
const BODY: usize = 64 << 20;
const BLOCK: usize = 64 << 10;
const KEYS: &[u8] = b"\r/resume\r\x03";
const IDLE_NS: i64 = 3 * SECOND;
const SETTLE_NS: i64 = 2 * SECOND;
/// A screen without output this long is quiet.
const QUIET_NS: i64 = SECOND / 2;
const SCREEN_NS: i64 = 60 * SECOND;
/// The whole paste's bound: a TUI that stops reading fails here, not at the phase's end.
const PASTE_NS: i64 = 120 * SECOND;
const SIZE: &str = "180x40";
const DRAFT: &str = "old draft";
const KEY: &str = "z";
const REFUSED: &str = "UI_INPUT_TOO_LARGE";

const OPTIONS: [Opt; 7] = [
    Opt::required("dir", Takes::Text),
    Opt::required("project", Takes::Text),
    Opt::required("run", Takes::Text),
    Opt::required("hoh", Takes::Text),
    Opt::required("tui-unit", Takes::Text),
    Opt::required("slice", Takes::Text),
    Opt::optional("no-expansion", Takes::Flag),
];

/// The PTY as one thread reads and writes it.
struct Terminal {
    master: Master,
    screen: Screen,
    /// The last frame and the time its chunk was read.
    last: Option<(i64, Frame)>,
    read_at: i64,
    term: Arc<AtomicBool>,
}

impl Terminal {
    /// Read what is there, at most `wait_ns` later; whether `bytes` can be written now is the answer.
    fn turn(&mut self, wait_ns: i64, writing: bool) -> R<bool> {
        if self.term.load(Ordering::SeqCst) {
            return Err(Stop::Signal.into());
        }
        let mut wanted = PollFlags::IN;
        if writing {
            wanted |= PollFlags::OUT;
        }
        let wait = wait_ns.clamp(0, SECOND / 10);
        let mut fds = [PollFd::new(&*self.master.fd, wanted)];
        let limit = Timespec {
            tv_sec: 0,
            tv_nsec: wait,
        };
        match poll(&mut fds, Some(&limit)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
        let ready = fds[0].revents();
        if ready.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
            let mut buf = [0u8; 1 << 16];
            match rustix::io::read(&*self.master.fd, &mut buf) {
                Ok(0) | Err(rustix::io::Errno::IO) => return Err("the TUI ended".into()),
                Ok(n) => {
                    self.read_at = mono_ns();
                    if let Some(frame) = self.screen.feed(&buf[..n]).pop() {
                        self.last = Some((self.read_at, frame));
                    }
                }
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(ready.contains(PollFlags::OUT))
    }

    /// Read until a frame read at or after `from` satisfies `seen`.
    fn frame(&mut self, what: &str, from: i64, seen: impl Fn(&Frame) -> bool) -> R<Value> {
        let end = mono_ns() + SCREEN_NS;
        loop {
            if let Some((at, frame)) = &self.last
                && *at >= from
                && seen(frame)
            {
                return Ok(shown(*at, frame));
            }
            if mono_ns() > end {
                return Err(format!("no frame with {what} within 60 s").into());
            }
            self.turn(SECOND / 10, false)?;
        }
    }

    /// Read until nothing came for [`QUIET_NS`].
    fn quiet(&mut self) -> R {
        let end = mono_ns() + SCREEN_NS;
        while mono_ns() < self.read_at.saturating_add(QUIET_NS) {
            if mono_ns() > end {
                return Err("the screen did not settle within 60 s".into());
            }
            self.turn(SECOND / 10, false)?;
        }
        Ok(())
    }

    /// Read for `ns`: the window's two ends.
    fn window(&mut self, ns: i64) -> R<Value> {
        let from = mono_ns();
        while mono_ns() < from + ns {
            self.turn(from + ns - mono_ns(), false)?;
        }
        Ok(json!({"from_ns": from, "to_ns": mono_ns()}))
    }

    /// Write `bytes` to the last one, reading meanwhile: how many `write()` took.
    fn write(&mut self, bytes: &[u8], end: i64) -> R<usize> {
        let mut done = 0;
        while done < bytes.len() {
            if mono_ns() > end {
                return Err(format!("the TUI took {done} of {} bytes in time", bytes.len()).into());
            }
            if self.turn(SECOND / 10, true)? {
                match rustix::io::write(&*self.master.fd, &bytes[done..]) {
                    Ok(n) => done += n,
                    Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(done)
    }
}

/// A frame as the record keeps it.
fn shown(at: i64, frame: &Frame) -> Value {
    json!({"read_ns": at, "index": frame.index, "rows": frame.rows, "editor": frame.editor_row(),
           "cursor": [frame.cursor.0, frame.cursor.1]})
}

/// One block of the body: filler, then what would be keys.
fn block() -> Vec<u8> {
    let mut block = vec![b'y'; BLOCK - KEYS.len()];
    block.extend_from_slice(KEYS);
    block
}

/// The kernel's peak of `pid`'s resident set so far (VmHWM, never reset here), with the identity it was read of.
fn high_water(pid: u32) -> R<Value> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    let kib = line.and_then(|l| l.trim().strip_suffix(" kB"));
    let kib: u64 = kib.ok_or("status: VmHWM in kB")?.trim().parse()?;
    let mut mark = identity(pid)?;
    mark["read_ns"] = mono_ns().into();
    mark["vm_hwm_kib"] = kib.into();
    Ok(mark)
}

/// The measured part, from the release to the last screen.
fn observe(t: &mut Terminal, opts: &Opts, dir: &std::path::Path, pid: u32) -> R {
    let first = Predicate::Frame {
        size: Size::parse(SIZE)?,
        line: String::new(),
        after_clear: None,
    };
    t.frame("the first screen", 0, |f| first.holds_at(f))?;
    t.quiet()?;
    for n in 1..=DRAFT.len() {
        let line = Predicate::Editor(DRAFT[..n].to_owned());
        let from = mono_ns();
        t.write(&DRAFT.as_bytes()[n - 1..n], from + SCREEN_NS)?;
        t.frame("the draft", from, |f| line.holds_at(f))?;
    }
    t.quiet()?;
    let unit = opts.get("tui-unit")?;
    let (_, tui) = read_identity(pid, &format!("{unit}.scope"), &t.master)?;
    write_json(&dir.join("tui.json"), &tui)?;
    for file in ["tui-registered.json", "sampling.json"] {
        wait_json(&dir.join(file), Duration::from_secs(60), &t.term)?;
    }
    let idle = t.window(IDLE_NS)?;
    let hwm_idle = high_water(pid)?;
    let old = Predicate::Editor(DRAFT.to_owned());
    let before = t.frame("the old draft", 0, |f| old.holds_at(f))?;

    let block = block();
    let from = mono_ns();
    let end = from + PASTE_NS;
    let marker = t.write(START_MARKER, end)?;
    let mut body = 0;
    while body < BODY {
        body += t.write(&block, end)?;
    }
    let paste =
        json!({"from_ns": from, "to_ns": mono_ns(), "marker_bytes": marker, "body_bytes": body});
    let settle = t.window(SETTLE_NS)?;
    let hwm_settle = high_water(pid)?;

    let ended = mono_ns();
    t.write(END_MARKER, ended + SCREEN_NS)?;
    let refused = t.frame("the refusal", ended, |f| {
        old.holds_at(f) && f.rows.iter().any(|row| row.contains(REFUSED))
    })?;
    let typed = Predicate::Editor(format!("{DRAFT}{KEY}"));
    let pressed = mono_ns();
    t.write(KEY.as_bytes(), pressed + SCREEN_NS)?;
    let answered = t.frame("the key", pressed, |f| typed.holds_at(f))?;
    let (_, after) = read_identity(pid, &format!("{unit}.scope"), &t.master)?;
    write_json(
        &dir.join("paste.json"),
        &json!({
            "schema": "m4measure.paste/1", "driver": identity(std::process::id())?, "clock": clock()?,
            "tui": {"pid": tui["pid"], "start_time": tui["start_time"]},
            "tui_after": {"pid": after["pid"], "start_time": after["start_time"]},
            "size": SIZE, "prompt": PROMPT, "draft": DRAFT, "key": KEY,
            "idle": idle, "paste": paste, "settle": settle,
            "hwm": {"idle": hwm_idle, "settle": hwm_settle}, "end_marker_ns": ended, "key_ns": pressed,
            "before": before, "refused": refused, "answered": answered}),
    )?;
    wait_json(&dir.join("sampled.json"), Duration::from_secs(60), &t.term)?;
    Ok(())
}

/// The `paste` command ([`OPTIONS`]).
pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv, &OPTIONS)?;
    let term = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&term))?;
    }
    let dir = PathBuf::from(opts.get("dir")?);
    let project = PathBuf::from(opts.get("project")?);
    let size = Size::parse(SIZE)?;
    let (master, slave) = open_pty(size)?;
    let mut command = tui_command(&opts, &project, opts.get("tui-unit")?, slave)?;
    write_json(
        &dir.join("ready.json"),
        &json!({"driver": identity(std::process::id())?, "clock": clock()?}),
    )?;
    wait_json(&dir.join("release"), Duration::from_secs(600), &term)?;
    rustix::fs::fcntl_setfl(
        &*master.fd,
        rustix::fs::fcntl_getfl(&*master.fd)? | rustix::fs::OFlags::NONBLOCK,
    )?;
    let mut child = command.spawn()?;
    // The command holds the slave until here: once the TUI ends, no slave is open and the master reads EIO.
    drop(command);
    let mut terminal = Terminal {
        master,
        screen: Screen::new(size)?,
        last: None,
        read_at: mono_ns(),
        term,
    };
    let observed = observe(&mut terminal, &opts, &dir, child.id());
    let screen = terminal.last.take().map(|(at, frame)| shown(at, &frame));
    // The hang-up: the master's only descriptor closes.
    drop(terminal);
    let ended = end_child(&mut child, 10);
    write_json(&dir.join("ended.json"), &json!({"tui_exit": ended}))?;
    if let Err(e) = observed {
        write_json(
            &dir.join("failed.json"),
            &json!({"why": e.to_string(), "screen": screen}),
        )?;
        return Err(e);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S5B-N1: a buffer held only for a moment is in the high-water mark after it is gone, whatever the peak before.
    /// In a process of its own (FLAKE-140): beside other tests, pages one of them gives back after `statm` was read take
    /// the buffer's place under the old peak, and the mark does not rise.
    #[test]
    fn test_015_03_the_high_water_mark_keeps_a_peak_that_is_gone() -> R {
        const ALONE: &str = "HOH_TEST_PASTE_HIGH_WATER_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let name = "paste::tests::test_015_03_the_high_water_mark_keeps_a_peak_that_is_gone";
            let out = std::process::Command::new(std::env::current_exe()?)
                .args([name, "--exact", "--test-threads=1"])
                .env(ALONE, "1")
                .output()?;
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains("test result: ok. 1 passed;"),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return Ok(());
        }
        const MIB: u64 = 1 << 20;
        let me = std::process::id();
        let kib = |mark: &Value| mark["vm_hwm_kib"].as_u64().ok_or("no VmHWM");
        let before = high_water(me)?;
        assert_eq!(
            (before["pid"].clone(), before["start_time"].clone()),
            (me.into(), crate::tui::start_time(me)?.into())
        );
        let statm = std::fs::read_to_string("/proc/self/statm")?;
        let rss: u64 = statm.split(' ').nth(1).ok_or("statm")?.parse()?;
        // The two are counted apart (per CPU): now and then the pages in use read as a little more than their peak.
        let below = (kib(&before)? * 1024).saturating_sub(rss * rustix::param::page_size() as u64);
        let size = usize::try_from(below + 32 * MIB)?;
        drop(std::hint::black_box(vec![1u8; size]));
        let after = high_water(me)?;
        assert!(
            kib(&after)? >= kib(&before)? + 24 * 1024,
            "{before} {after} {size}"
        );
        assert!(after["read_ns"].as_i64() > before["read_ns"].as_i64());
        Ok(())
    }
}

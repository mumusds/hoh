//! A pseudo-terminal for running `hoh` as a user would (test code). The master side is read on a thread into a
//! buffer; the test keeps the slave open so that `stty -g` can read the terminal's attributes before and after.
//! `setsid --ctty` makes the PTY the controlling terminal of the spawned `hoh` (same pid: a child of the test is not
//! a process group leader, so setsid does not fork).

#![allow(dead_code)] // each test binary uses a part of it

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Action, Winsize, tcflow, tcsetwinsize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub struct Pty {
    /// `None` once the terminal was hung up.
    master: Option<std::fs::File>,
    /// `None` once dropped: the reader then ends with EIO when the program's copies are closed too.
    slave: Option<OwnedFd>,
    output: Arc<Mutex<Vec<u8>>>,
    /// Byte length of `output`, updated under the same lock as each append. A sampler can read it
    /// while a test holds `&mut Pty` (the output mutex is not shared that way).
    len: Arc<AtomicUsize>,
    /// Asks the reader to close its copy of the master.
    stop: Arc<AtomicBool>,
    /// How many of the reader's polls found nothing to read (see [`Pty::drained`]).
    quiet: Arc<std::sync::atomic::AtomicU64>,
    /// Test-only reader split hook (see [`Pty::pause_after_every`]).
    pause: Arc<Mutex<Option<PauseRule>>>,
    reader: Option<std::thread::JoinHandle<()>>,
}

struct PauseRule {
    after: Vec<u8>,
    pause: Duration,
    next_from: usize,
    hits: Arc<std::sync::atomic::AtomicUsize>,
}

/// Disarms [`Pty::pause_after_every`] when dropped and reports how many splits fired.
pub struct ReaderPause {
    state: Arc<Mutex<Option<PauseRule>>>,
    hits: Arc<std::sync::atomic::AtomicUsize>,
}

impl ReaderPause {
    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for ReaderPause {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = None;
        }
    }
}

/// [`Pty::drained`] gave up: what was written to the terminal before the call was not all read within `timeout`
/// (LOW21-R-401). A caller returns it unchanged ([`scroll_step_checked`] step 3).
#[derive(Debug, PartialEq, Eq)]
pub struct NotDrained {
    pub timeout: Duration,
}

impl std::fmt::Display for NotDrained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the terminal's output was not read within {:?}",
            self.timeout
        )
    }
}

impl std::error::Error for NotDrained {}

/// Append `chunk` to `sink`, pausing after every occurrence of an armed [`PauseRule::after`] marker
/// without holding any lock during the sleep so callers polling `Pty::output` observe the split frame.
fn deliver_chunk(
    sink: &Mutex<Vec<u8>>,
    len: &AtomicUsize,
    pauser: &Mutex<Option<PauseRule>>,
    stopped: &AtomicBool,
    mut chunk: &[u8],
) {
    while !chunk.is_empty() {
        let active = pauser.lock().ok().and_then(|guard| {
            guard.as_ref().and_then(|rule| {
                (!rule.after.is_empty()).then(|| {
                    (
                        rule.after.clone(),
                        rule.pause,
                        rule.next_from,
                        rule.hits.clone(),
                    )
                })
            })
        });
        let Some((after, pause, next_from, hits)) = active else {
            if let Ok(mut out) = sink.lock() {
                out.extend_from_slice(chunk);
                len.store(out.len(), Ordering::Relaxed);
            }
            break;
        };
        let split = if let Ok(mut out) = sink.lock() {
            let old_len = out.len();
            let overlap = after.len().saturating_sub(1);
            let tail_start = old_len.saturating_sub(overlap).max(next_from.min(old_len));
            let tail_len = old_len - tail_start;
            let mut window = Vec::with_capacity(tail_len + chunk.len());
            window.extend_from_slice(&out[tail_start..old_len]);
            window.extend_from_slice(chunk);
            if let Some(pos) = find(&window, &after, 0) {
                let end_in_window = pos + after.len();
                let take = end_in_window.saturating_sub(tail_len).min(chunk.len());
                out.extend_from_slice(&chunk[..take]);
                len.store(out.len(), Ordering::Relaxed);
                Some((take, out.len()))
            } else {
                out.extend_from_slice(chunk);
                len.store(out.len(), Ordering::Relaxed);
                None
            }
        } else {
            None
        };
        let Some((take, new_from)) = split else {
            break;
        };
        if let Ok(mut guard) = pauser.lock()
            && let Some(rule) = guard.as_mut()
        {
            rule.next_from = new_from;
        }
        hits.fetch_add(1, Ordering::SeqCst);
        let until = Instant::now() + pause;
        while Instant::now() < until && !stopped.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        chunk = &chunk[take..];
    }
}

impl Drop for Pty {
    /// Close the slave and collect the reader (it ends once no slave is open; given up after 2 s).
    fn drop(&mut self) {
        self.slave = None;
        self.stop.store(true, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            let started = Instant::now();
            while !reader.is_finished() && started.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if reader.is_finished() {
                let _ = reader.join();
            }
        }
    }
}

/// A started `hoh`: killed and reaped when dropped if it is still running, so a test that fails early leaves no
/// process behind (M1T08R-04).
pub struct Hoh(pub Child);

impl Drop for Hoh {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

impl Pty {
    pub fn new(rows: u16, cols: u16) -> R<Pty> {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        let name = ptsname(&master, Vec::new())?;
        let slave = rustix::fs::open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        tcsetwinsize(
            &slave,
            Winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )?;
        let master = std::fs::File::from(master);
        let mut reader = master.try_clone()?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        let len = Arc::new(AtomicUsize::new(0));
        let measured = len.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let quiet = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let quieted = quiet.clone();
        let pause: Arc<Mutex<Option<PauseRule>>> = Arc::new(Mutex::new(None));
        let pauser = pause.clone();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let tick = Timespec {
                tv_sec: 0,
                tv_nsec: 20_000_000,
            };
            // Ends with EIO once every slave descriptor is closed, or when asked to stop: its copy of the master
            // must close too for the terminal to hang up.
            while !stopped.load(Ordering::SeqCst) {
                let mut fds = [PollFd::new(&reader, PollFlags::IN)];
                match rustix::event::poll(&mut fds, Some(&tick)) {
                    Ok(0) => {
                        quieted.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    Err(rustix::io::Errno::INTR) => continue,
                    Ok(_) => {}
                    Err(_) => break,
                }
                match reader.read(&mut buf) {
                    Ok(n @ 1..) => {
                        deliver_chunk(&sink, &measured, &pauser, &stopped, &buf[..n]);
                    }
                    _ => break,
                }
            }
        });
        Ok(Pty {
            master: Some(master),
            slave: Some(slave),
            output,
            len,
            stop,
            quiet,
            pause,
            reader: Some(reader),
        })
    }

    /// Test-only: whenever `after` completes in bytes read after this call, deliver up through `after`,
    /// pause the reader for `pause` without holding the output lock, and then deliver subsequent bytes.
    pub fn pause_after_every(&self, after: &[u8], pause: Duration) -> ReaderPause {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let from = self.output.lock().map(|o| o.len()).unwrap_or(0);
        if let Ok(mut guard) = self.pause.lock() {
            *guard = Some(PauseRule {
                after: after.to_vec(),
                pause,
                next_from: from,
                hits: hits.clone(),
            });
        }
        ReaderPause {
            state: self.pause.clone(),
            hits,
        }
    }

    /// Wait (at most `timeout`) until everything written to the terminal before this call is in [`Pty::output`]: the
    /// reader appends what it reads on its own thread, so right after a program exits its last bytes can still be
    /// unread (two TUI tests failed so under load: "the alternate screen was not left"; ADR-022 decision 10, v2). Once
    /// nothing more is written (its writer gone), a poll that starts after this call and finds nothing to read shows
    /// that all of it was read and appended (the reader appends each read before it polls again); the second quiet
    /// poll counted from here is one that started after this call. A reader that has ended has read all it will. Its one
    /// error is a [`NotDrained`] carrying `timeout` (LOW21-R-401).
    pub fn drained(&self, timeout: Duration) -> R {
        let from = self.quiet.load(Ordering::SeqCst);
        let end = Instant::now() + timeout;
        while self.quiet.load(Ordering::SeqCst) < from + 2
            && !self
                .reader
                .as_ref()
                .is_none_or(std::thread::JoinHandle::is_finished)
        {
            if Instant::now() >= end {
                return Err(Box::new(NotDrained { timeout }));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// Hang the terminal up as closing its window does: every descriptor of the master is closed (the reader's
    /// copy first), so the kernel hangs up the slave and sends SIGHUP to the session it is the controlling terminal
    /// of. The test's own slave stays open, hung up.
    pub fn hang_up(&mut self) -> R {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            reader.join().map_err(|_| "the PTY reader panicked")?;
        }
        self.master = None;
        Ok(())
    }

    /// The slave side, for a child's stdin, stdout or stderr.
    pub fn stdio(&self) -> R<Stdio> {
        let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
        let cloned = slave
            .try_clone()
            .map_err(|e| format!("pty slave dup: {e}"))?;
        Ok(Stdio::from(cloned))
    }

    /// Clone the slave side in raw mode for in-process simulated TUI tests of PTY helpers.
    pub fn raw_slave(&self) -> R<std::fs::File> {
        use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
        let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
        let cloned = slave.try_clone()?;
        let mut termios = tcgetattr(&cloned)?;
        termios.make_raw();
        tcsetattr(&cloned, OptionalActions::Now, &termios)?;
        Ok(std::fs::File::from(cloned))
    }

    /// `stty -g` of the terminal.
    pub fn stty(&self) -> R<String> {
        let out = Command::new("stty")
            .arg("-g")
            .stdin(self.stdio()?)
            .output()
            .map_err(|e| format!("stty -g spawn: {e}"))?;
        if !out.status.success() {
            return Err(format!("stty -g: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    /// What is waiting to be read on the terminal (typed and not read by any program), within `timeout`.
    pub fn unread_input(&self, timeout: Duration) -> R<Vec<u8>> {
        let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
        let wait = Timespec {
            tv_sec: i64::try_from(timeout.as_secs())?,
            tv_nsec: i64::from(timeout.subsec_nanos()),
        };
        let mut fds = [PollFd::new(slave, PollFlags::IN)];
        if rustix::event::poll(&mut fds, Some(&wait))? == 0 {
            return Ok(Vec::new());
        }
        let mut buf = [0u8; 4096];
        let n = rustix::io::read(slave, &mut buf)?;
        Ok(buf[..n].to_vec())
    }

    /// The terminal's foreground process group, asked of its master (on the slave, tcgetpgrp(3) answers only the
    /// processes whose controlling terminal it is).
    pub fn foreground(&self) -> R<u32> {
        let master = self.master.as_ref().ok_or("the terminal was hung up")?;
        Ok(u32::try_from(
            rustix::termios::tcgetpgrp(master)?.as_raw_pid(),
        )?)
    }

    /// Resize the terminal as its window would be: the kernel then sends SIGWINCH to its foreground process group.
    pub fn resize(&self, rows: u16, cols: u16) -> R {
        let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
        tcsetwinsize(
            slave,
            Winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )?;
        Ok(())
    }

    /// Stop or restart the terminal's output, as Ctrl+S and Ctrl+Q or a stalled link do: a program writing to it
    /// meanwhile is held in write(2).
    pub fn hold_output(&self, held: bool) -> R {
        let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
        tcflow(slave, if held { Action::OOff } else { Action::OOn })?;
        Ok(())
    }

    /// Wait until the terminal's input queue holds `bytes` bytes typed and not yet read.
    pub fn wait_for_queued(&self, bytes: u64, timeout: Duration) -> R {
        let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
        let end = Instant::now() + timeout;
        loop {
            let queued = rustix::io::ioctl_fionread(slave)?;
            if queued == bytes {
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(
                    format!("{queued} bytes queued, not {bytes}, after {timeout:?}").into(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Type `bytes` and wait until `hoh` has read them. A write to the master reaches the input queue later, so an
    /// empty queue right after it proves nothing (M1T08R-33): `hoh` is stopped while they are typed, they are seen
    /// waiting in the queue, and once it continues they are seen gone; nothing else reads this terminal. Anything typed
    /// before must have been read already. Under a tracer (`strace -f`) a stopped process shows `t`, not `T`, and is
    /// not taken for stopped: the handshake then fails, so run the PTY tests untraced (M1T08R-37).
    pub fn send_and_wait_until_read(&mut self, hoh: &Hoh, bytes: &[u8], timeout: Duration) -> R {
        signal(hoh, rustix::process::Signal::STOP)?;
        let continued = (|| {
            wait_for_state(hoh, 'T', timeout)?;
            self.send(bytes)?;
            self.wait_for_queued(u64::try_from(bytes.len())?, timeout)
        })();
        signal(hoh, rustix::process::Signal::CONT)?;
        continued?;
        self.wait_for_queued(0, timeout)
    }

    /// [`Pty::send_and_wait_until_read`] for the program in the terminal's foreground ([`foreground_child`]),
    /// signalled by its pid and start time: for a caller that holds no [`Hoh`] (T06S4-F8-L1). Returns that pid and
    /// start time. Bytes still queued at `timeout` after it resumed are [`ScrollStepError::NotRead`] (LOW21-R-105). A
    /// SIGSTOP or SIGCONT call that fails is a [`SignalFailed`] naming that signal and the pid, its `io::Error` kept as
    /// the cause (LOW21-R-502); an error while the program is stopped comes before a SIGCONT that fails too.
    fn send_and_wait_until_read_by_foreground(
        &mut self,
        bytes: &[u8],
        timeout: Duration,
    ) -> R<(u32, String)> {
        use rustix::process::Signal;
        let (pid, start) = foreground_child(self)?;
        let failed = |signal: &'static str| move |cause| SignalFailed { signal, pid, cause };
        if !hoh_agents::identity::signal_if_same(pid, &start, Signal::STOP)
            .map_err(failed("SIGSTOP"))?
        {
            return Err(format!("the terminal's foreground program {pid} is gone").into());
        }
        let continued = (|| {
            wait_for_pid_state(pid, 'T', timeout)?;
            self.send(bytes)?;
            self.wait_for_queued(u64::try_from(bytes.len())?, timeout)
        })();
        let resumed = hoh_agents::identity::signal_if_same(pid, &start, Signal::CONT)
            .map_err(failed("SIGCONT"));
        continued?;
        if !resumed? {
            return Err(
                format!("the terminal's foreground program {pid} ended while stopped").into(),
            );
        }
        if self.wait_for_queued(0, timeout).is_err() {
            let slave = self.slave.as_ref().ok_or("the PTY is closed")?;
            return Err(Box::new(ScrollStepError::NotRead {
                key: bytes.to_vec(),
                queued: rustix::io::ioctl_fionread(slave)?,
                timeout,
            }));
        }
        Ok((pid, start))
    }

    /// Type `bytes` as the user would.
    pub fn send(&mut self, bytes: &[u8]) -> R {
        let master = self.master.as_mut().ok_or("the terminal was hung up")?;
        master.write_all(bytes)?;
        master.flush()?;
        Ok(())
    }

    /// Shared counter of [`Pty::output`]'s length. Safe to read from another thread.
    pub fn len_probe(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.len)
    }

    /// Everything the program wrote so far.
    pub fn output(&self) -> Vec<u8> {
        self.output.lock().map(|o| o.clone()).unwrap_or_default()
    }

    /// Wait until `text` has been drawn after byte `from` of the output (escape sequences and whitespace ignored, as
    /// a full-screen program skips unchanged cells); the output length at that point.
    pub fn wait_for(&self, text: &str, from: usize, timeout: Duration) -> R<usize> {
        let want = squash(text.as_bytes());
        let started = Instant::now();
        loop {
            let out = self.output();
            if squash(&out[from.min(out.len())..]).contains(&want) {
                return Ok(out.len());
            }
            if started.elapsed() > timeout {
                return Err(format!(
                    "{text:?} not drawn within {timeout:?}; screen text: {:?}",
                    squash(&out[from.min(out.len())..])
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// `bytes` hold no UTF-8 U+FFFD. The vt100 parser behind [`screen`] drops that character, so a snapshot
/// can show a cut that a real terminal draws as a replacement glyph. U+FFFD is the three bytes EF BF BD.
pub fn has_no_replacement(bytes: &[u8]) -> R {
    // U+FFFD in the U+0800..=U+FFFF form 1110xxxx 10xxxxxx 10xxxxxx is 1110_1111 10_111111 10_111101.
    const REPLACEMENT: [u8; 3] = [0xEF, 0xBF, 0xBD];
    match bytes
        .windows(REPLACEMENT.len())
        .position(|window| window == REPLACEMENT)
    {
        Some(at) => Err(format!("U+FFFD at byte {at}").into()),
        None => Ok(()),
    }
}

/// Text without escape sequences (CSI, OSC and two-byte ones) and whitespace.
pub fn squash(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            if !c.is_whitespace() && !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// A snapshot helper: the screen a terminal of the given rows and columns shows after the bytes.
pub type Screen = dyn Fn(&[u8], u16, u16) -> R<String>;

/// What a terminal of `rows` x `cols` shows after `bytes`, as [`screen`] gives it, once [`erase_check`] found that
/// [`screen`] shows nothing that was erased or overwritten (docs/adr/ADR-031.md decision 14): a snapshot helper that
/// fails its counter-example is refused, never used, and there is no fallback to [`squash`].
pub fn snapshot(bytes: &[u8], rows: u16, cols: u16) -> R<String> {
    erase_check(&screen)?;
    screen(bytes, rows, cols)
}

/// Wait (at most `timeout`) until the screen of `pty` (a terminal of `rows` x `cols`) as [`snapshot`] gives it for all
/// its output so far satisfies `want`; that screen.
pub fn screen_until(
    pty: &Pty,
    rows: u16,
    cols: u16,
    timeout: Duration,
    want: impl Fn(&str) -> bool,
) -> R<String> {
    let end = Instant::now() + timeout;
    loop {
        let screen = snapshot(&pty.output(), rows, cols)?;
        if want(&screen) {
            return Ok(screen);
        }
        if Instant::now() > end {
            return Err(
                format!("the screen was not as wanted within {timeout:?}:\n{screen}").into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Every frame `bytes` drew on a terminal of `rows` x `cols`, from byte `from` on, as [`screen`] gives one: what stood on
/// it each time a frame ended with [`SHOW_CURSOR`], or with [`HIDE_CURSOR`] when it has no cursor (the block list has the
/// focus). Two looks at a screen miss what was there between them.
pub fn frames(bytes: &[u8], from: usize, rows: u16, cols: u16) -> R<Vec<String>> {
    Ok(frames_at(bytes, from, rows, cols)?
        .into_iter()
        .map(|(_, frame)| frame)
        .collect())
}

/// [`frames`], each with the byte it ended before. A frame that ended before something was handed to the program (the
/// output's length then, [`Pty::len_probe`]) cannot show it.
pub fn frames_at(bytes: &[u8], from: usize, rows: u16, cols: u16) -> R<Vec<(usize, String)>> {
    let size = |n: u16| {
        std::num::NonZeroU16::new(n).ok_or("a terminal has at least one row and one column")
    };
    let mut parser = vt100::Parser::new(size(rows)?, size(cols)?, 0);
    let (mut at, mut frames) = (0, Vec::new());
    while let Some(shown) = [SHOW_CURSOR, HIDE_CURSOR]
        .into_iter()
        .filter_map(|end| find(bytes, end, at))
        .min()
    {
        parser.process(&bytes[at..shown]);
        at = shown;
        if shown >= from {
            frames.push((shown, trimmed(parser.screen())));
        }
        at += SHOW_CURSOR.len();
        parser.process(&bytes[shown..at]);
    }
    Ok(frames)
}

/// How many of `rows`, from the first one on, are `text` laid out in an area `cols` cells wide that begins at their
/// first cell; `None` when they are not `text` whole. Only what a terminal and a wrap take away is given back: the
/// blanks a row ends with, and a break where what comes next (the next word, or inside a word the next glyph) did not
/// fit on the row before. A blank that is missing, added or doubled inside a row is another text. The first row is blank
/// only when `text` begins with blanks and a word that does not fit beside them.
pub fn wrapped(rows: &[&str], text: &str, cols: usize) -> Option<usize> {
    use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};
    let mut rest = text.trim_end();
    for (n, row) in rows.iter().enumerate() {
        let row = row.trim_end();
        rest = rest.strip_prefix(row)?;
        if rest.is_empty() {
            return Some(n + 1);
        }
        let next = rest.trim_start_matches(' ');
        let blanks = rest.len() - next.len();
        let unfit = if blanks > 0 {
            next.split(' ').next().map_or(0, |word| word.width())
        } else {
            next.chars().next().and_then(|c| c.width()).unwrap_or(0)
        };
        if row.is_empty() && (n > 0 || blanks == 0) || row.width() + blanks + unfit <= cols {
            return None;
        }
        rest = next;
    }
    None
}

/// The screen a terminal of `rows` x `cols` shows after `bytes`: each row's text without its trailing blanks, the rows
/// joined by LF, trailing empty rows dropped.
pub fn screen(bytes: &[u8], rows: u16, cols: u16) -> R<String> {
    let size = |n: u16| {
        std::num::NonZeroU16::new(n).ok_or("a terminal has at least one row and one column")
    };
    let mut parser = vt100::Parser::new(size(rows)?, size(cols)?, 0);
    parser.process(bytes);
    Ok(trimmed(parser.screen()))
}

fn trimmed(screen: &vt100::Screen) -> String {
    let rows: Vec<String> = screen
        .contents()
        .split('\n')
        .map(|row| row.trim_end().to_owned())
        .collect();
    let used = rows
        .iter()
        .rposition(|r| !r.is_empty())
        .map_or(0, |i| i + 1);
    rows[..used].join("\n")
}

/// The erase counter-examples (docs/adr/ADR-031.md decision 14) `screen` must pass: a project name written and the
/// screen then cleared (`ESC[2J`), a line written and then erased (`ESC[2K`), a word overwritten in place after a
/// carriage return and the rest of its line erased (`ESC[K`), and a run id drawn on the alternate screen that was
/// left. None of what was erased may show, and what was written after it must.
pub fn erase_check(screen: &Screen) -> R {
    let cases: [(&[u8], &[&str], &[&str]); 4] = [
        (
            b"project-erased\r\n\x1b[2J\x1b[Hshown",
            &["project-erased"],
            &["shown"],
        ),
        (b"line-erased\x1b[2K\rkept", &["line-erased"], &["kept"]),
        (
            b"PAUSED-overwritten\rRUNNING\x1b[K",
            &["PAUSED", "overwritten"],
            &["RUNNING"],
        ),
        (
            b"main\x1b[?1049h\x1b[Hrun-on-alternate\x1b[?1049l",
            &["run-on-alternate"],
            &["main"],
        ),
    ];
    for (bytes, gone, shown) in cases {
        let text = screen(bytes, 24, 80)?;
        if let Some(left) = gone.iter().find(|g| text.contains(**g)) {
            return Err(format!(
                "the snapshot helper shows {left:?}, which {:?} erased or overwrote: {text:?}",
                String::from_utf8_lossy(bytes)
            )
            .into());
        }
        if let Some(missing) = shown.iter().find(|s| !text.contains(**s)) {
            return Err(format!(
                "the snapshot helper does not show {missing:?}, which {:?} left on the screen: {text:?}",
                String::from_utf8_lossy(bytes)
            )
            .into());
        }
    }
    Ok(())
}

/// `hoh args…` in `project` with the PTY as its controlling terminal and stdio, in an environment isolated in `home`
/// ([`isolate`]).
pub fn spawn_in(
    pty: &Pty,
    project: &Path,
    home: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> R<Hoh> {
    spawn(pty, true, project, home, args, env)
}

/// As [`spawn_in`], but in a session of its own without a controlling terminal: the PTY is only its stdio, so a
/// hang-up sends it no SIGHUP.
pub fn spawn_without_ctty_in(pty: &Pty, project: &Path, home: &Path) -> R<Hoh> {
    spawn(pty, false, project, home, &[], &[])
}

/// What a stand-in agent answers to every command (attach.rs's fake agents): a version, and a help that offers nothing
/// HoH drives an agent by, so a host's registry finds it unsupported for good and never runs it again.
const STAND_IN: &str = "#!/bin/sh\necho 'stand-in agent 0.0.0 (hoh PTY tests)'\n";

/// `command`'s environment cleared and isolated in `home`: HOME `home`; XDG_RUNTIME_DIR `<home>/run` (0700, where no
/// user manager answers, so a host is started directly); PATH `<home>/agents` (stand-ins for codex, claude and pi, so
/// no agent installed on this machine is ever run, by `hoh` or by a host it starts) then /usr/bin:/bin.
pub fn isolate(command: &mut Command, home: &Path) -> R {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let (agents, runtime) = (home.join("agents"), home.join("run"));
    std::fs::create_dir_all(&agents)?;
    std::fs::create_dir_all(&runtime)?;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    // Written once: a stand-in's file never changes after (the stamps a host's look compares).
    for agent in ["codex", "claude", "pi"] {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(agents.join(agent))
        {
            Ok(mut file) => file.write_all(STAND_IN.as_bytes())?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut path = agents.into_os_string();
    path.push(":/usr/bin:/bin");
    command
        .env_clear()
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("PATH", path);
    Ok(())
}

/// The longest Unix socket path (`sockaddr_un`), as the host checks it before it binds.
const SOCKET_PATH_MAX: usize = 107;

/// `project`'s host socket `.hoh/host.sock` fits [`SOCKET_PATH_MAX`]; else the host's own words for it, before anything
/// starts (M3C-01: with a long TMPDIR the host refuses to start and the test sees only a Workspace that never connects).
pub fn socket_fits(project: &Path) -> R {
    let socket = project.join(".hoh/host.sock");
    if socket.as_os_str().len() > SOCKET_PATH_MAX {
        return Err(format!(
            "the socket path {} is longer than {SOCKET_PATH_MAX} bytes (a shorter TMPDIR is needed)",
            socket.display()
        )
        .into());
    }
    Ok(())
}

fn spawn(
    pty: &Pty,
    ctty: bool,
    project: &Path,
    home: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> R<Hoh> {
    socket_fits(project)?;
    let mut cmd = Command::new("setsid");
    isolate(&mut cmd, home)?;
    if ctty {
        cmd.arg("--ctty");
    }
    cmd.arg(env!("CARGO_BIN_EXE_hoh"))
        .args(args)
        .current_dir(project)
        .env("TERM", "xterm-256color")
        .stdin(pty.stdio()?)
        .stdout(pty.stdio()?)
        .stderr(pty.stdio()?);
    for (k, v) in env {
        cmd.env(k, v);
    }
    Ok(Hoh(cmd.spawn()?))
}

/// The exit status of `child` within `timeout`; killed and an error otherwise.
pub fn exit_within(Hoh(child): &mut Hoh, timeout: Duration) -> R<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("hoh did not exit within {timeout:?}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Wait until `hoh` is in `state` (`/proc/<pid>/stat`: `T` stopped).
fn wait_for_state(Hoh(child): &Hoh, state: char, timeout: Duration) -> R {
    wait_for_pid_state(child.id(), state, timeout)
}

/// [`wait_for_state`] of process `pid`.
fn wait_for_pid_state(pid: u32, state: char, timeout: Duration) -> R {
    let path = format!("/proc/{pid}/stat");
    let end = Instant::now() + timeout;
    loop {
        let stat = std::fs::read_to_string(&path)?;
        // The state follows the command name, which is in parentheses and may hold anything.
        let now = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.trim_start().chars().next());
        if now == Some(state) {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(format!("hoh not in state {state} within {timeout:?} ({now:?})").into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Wait until `hoh` (its main thread) is inside write(2), as its `/proc/<pid>/syscall` says.
pub fn in_write(Hoh(child): &Hoh, timeout: Duration) -> R {
    #[cfg(target_arch = "x86_64")]
    const WRITE: &str = "1";
    #[cfg(target_arch = "aarch64")]
    const WRITE: &str = "64";
    let path = format!("/proc/{}/syscall", child.id());
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if std::fs::read_to_string(&path)?.split(' ').next() == Some(WRITE) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(format!("hoh was not seen in write(2) within {timeout:?}").into())
}

/// Wait until `hoh`'s main thread is inside poll(2) or ppoll(2), as its `/proc/<pid>/syscall` says: once a drawn
/// frame's text was seen, reaching the stdin poll shows every write(2) of that draw (including cursor placement)
/// has returned and the event loop is idle waiting for input.
pub fn in_poll(Hoh(child): &Hoh, timeout: Duration) -> R {
    in_input_wait(child.id(), timeout)
}

/// Bytes queued on process `pid`'s stdin (the application PTY slave), via `/proc/<pid>/fd/0`.
///
/// A zombie still occupies `/proc/<pid>`, and opening `fd/0` returns EACCES (code 13) until the
/// parent reaps it. That reader is gone, so the queue is empty. A live process that denies the
/// open stays an error (an SSH or tmux pane we cannot see must not look like a drained queue).
pub fn queued_pid(pid: u32) -> R<u64> {
    let file = match std::fs::File::open(format!("/proc/{pid}/fd/0")) {
        Ok(file) => file,
        Err(err) if stdin_queue_gone(pid, &err)? => return Ok(0),
        // A live EACCES must stay an `io::Error` so the drain loop can retry until the
        // process is actually a zombie. Anything else is named: `/dev/tty` is ENXIO here.
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return Err(err.into()),
        Err(err) => return Err(format!("open /proc/{pid}/fd/0: {err}").into()),
    };
    match rustix::io::ioctl_fionread(&file) {
        Ok(n) => Ok(n),
        Err(err) => {
            let io = std::io::Error::from(err);
            if stdin_queue_gone(pid, &io)? {
                Ok(0)
            } else if io.kind() == std::io::ErrorKind::PermissionDenied {
                Err(io.into())
            } else {
                Err(format!("FIONREAD /proc/{pid}/fd/0: {io}").into())
            }
        }
    }
}

/// `true` when `err` is the EACCES a zombie (or an already-reaped pid) produces on `fd/0`.
fn stdin_queue_gone(pid: u32, err: &std::io::Error) -> R<bool> {
    if err.kind() != std::io::ErrorKind::PermissionDenied {
        return Ok(false);
    }
    Ok(matches!(proc_state(pid)?, Some('Z') | Some('X') | None))
}

/// A direct child's main thread must be waiting to read fd 0. HoH waits on
/// stdin alone or stdin and the block wake fd (tui::wait). A handler polling
/// only its own pipe has not finished the key (LOW21-R-304).
pub fn in_input_wait(pid: u32, timeout: Duration) -> R {
    wait_for_input(pid, timeout, false)
}

/// For the keyboard matrix's supervised panes only. A reparented server can
/// make syscall unreadable under Yama. Here the recorder and HoH are known
/// pollers of stdin. The wchan establishes only a poll, never the descriptor.
/// A readable syscall still has to pass the same fd check as a direct child.
pub fn in_pane_wait(pid: u32, timeout: Duration) -> R {
    wait_for_input(pid, timeout, true)
}

fn wait_for_input(pid: u32, timeout: Duration, pane: bool) -> R {
    use std::os::unix::fs::FileExt as _;
    input_wait_by(
        pid,
        timeout,
        pane,
        |address, fds| std::fs::File::open(format!("/proc/{pid}/mem"))?.read_exact_at(fds, address),
        &mut |path| std::fs::read_to_string(path),
    )
}

/// Linux poll and ppoll take the same first two arguments: a pointer to
/// pollfd and its element count. Read only those entries (one or two in
/// these fixtures). Each is an int fd, a short events and a short revents.
fn polls_stdin(
    syscall: &str,
    read_fds: &impl Fn(u64, &mut [u8]) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    let mut args = syscall.split_whitespace().skip(1);
    let mut hex = || u64::from_str_radix(args.next()?.strip_prefix("0x")?, 16).ok();
    let (Some(address), Some(count @ 1..=2)) = (hex(), hex()) else {
        return Ok(false);
    };
    let mut entries = [[0u8; 8]; 2];
    let fds = &mut entries[..count as usize];
    read_fds(address, fds.as_flattened_mut())?;
    Ok(fds.iter().any(|fd| {
        fd[..4] == 0_i32.to_ne_bytes()
            && u16::from_ne_bytes([fd[4], fd[5]]) & PollFlags::IN.bits() != 0
    }))
}

/// The sampler with injectable proc reads. Confirm that the same syscall
/// still brackets the pollfd read. Only a denied syscall in a pane permits
/// the wchan fallback. A failed sample can race a change of syscall or
/// process exit. Check the state before retrying at 2 ms intervals and
/// keep the last read error for the deadline (PK6A1-R-100, R-102).
pub fn input_wait_by(
    pid: u32,
    timeout: Duration,
    pane: bool,
    read_fds: impl Fn(u64, &mut [u8]) -> std::io::Result<()>,
    read: &mut dyn FnMut(&str) -> std::io::Result<String>,
) -> R {
    #[cfg(target_arch = "x86_64")]
    const POLL: &[&str] = &["7", "271"];
    #[cfg(target_arch = "aarch64")]
    const POLL: &[&str] = &["73"];
    let syscall = format!("/proc/{pid}/syscall");
    let stat = format!("/proc/{pid}/stat");
    let end = Instant::now() + timeout;
    let mut last_error = None;
    while Instant::now() < end {
        let first = read(&syscall);
        let fallback =
            matches!(&first, Err(e) if pane && e.kind() == std::io::ErrorKind::PermissionDenied);
        let sample = first.and_then(|text| {
            Ok(text.split(' ').next().is_some_and(|n| POLL.contains(&n))
                && polls_stdin(&text, &read_fds)?
                && Instant::now() < end
                && read(&syscall)? == text)
        });
        let waiting = match sample {
            Ok(waiting) => waiting,
            Err(e) => match proc_state_from(read(&stat)) {
                Ok(None | Some('Z' | 'X')) => {
                    return Err(format!("pid {pid} ended while waiting for input: {e}").into());
                }
                Ok(Some(_)) if fallback => read(&format!("/proc/{pid}/wchan"))?.contains("poll"),
                Ok(Some(_)) => {
                    last_error = Some(e);
                    false
                }
                Err(why) => {
                    last_error = Some(std::io::Error::other(format!(
                        "{e} (reading {stat}: {why})"
                    )));
                    false
                }
            },
        };
        if waiting && Instant::now() < end {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    if let Some(error) = last_error {
        return Err(error.into());
    }
    Err(format!("pid {pid} was not seen waiting for input within {timeout:?}").into())
}

/// `/proc/<pid>/stat` state letter after the command name; `None` when the process is gone: no entry (`ENOENT`), or
/// `ESRCH` from a read that found the task released since its lookup (FLAKE-33).
pub fn proc_state(pid: u32) -> R<Option<char>> {
    proc_state_from(std::fs::read(format!("/proc/{pid}/stat")))
}

fn proc_state_from(read: std::io::Result<impl AsRef<[u8]>>) -> R<Option<char>> {
    let stat = match read {
        Ok(stat) => stat,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let state = hoh_agents::identity::after_command_name(stat.as_ref())
        .and_then(|rest| rest.trim_start().chars().next())
        .ok_or("missing process state in /proc stat")?;
    Ok(Some(state))
}

/// The program in `pty`'s foreground, with its start time: the leader of the terminal's foreground process group,
/// which leads its own session and which this test process started (its parent is this process), as `setsid --ctty`
/// starts `hoh` here ([`spawn_in`], `World::spawn_pty`). Anything else in the foreground is an error, never signalled.
pub fn foreground_child(pty: &Pty) -> R<(u32, String)> {
    let pid = pty.foreground()?;
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    let fields: Vec<String> = hoh_agents::identity::after_command_name(&stat)
        .ok_or("no command name in the foreground program's stat")?
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    // After the command name: state, ppid, pgrp, session, ...; the start time is the 20th.
    let field = |i: usize| fields.get(i).map(String::as_str).unwrap_or("");
    let me = std::process::id().to_string();
    if field(1) != me || field(3) != pid.to_string() {
        return Err(format!(
            "the terminal's foreground program {pid} is not a session leader this test started (ppid {}, session {})",
            field(1),
            field(3)
        )
        .into());
    }
    let start = fields
        .get(19)
        .ok_or("no start time in the foreground program's stat")?;
    Ok((pid, start.clone()))
}

/// Send `signal` to the process `child`.
pub fn signal(Hoh(child): &Hoh, signal: rustix::process::Signal) -> R {
    let pid = rustix::process::Pid::from_child(child);
    rustix::process::kill_process(pid, signal)?;
    Ok(())
}

/// Processes other than this one whose working directory is `dir` or below it.
///
/// A listing of /proc that fails is an error, not "none" (docs/adr/ADR-022.md decision 10, v2; CIR-004). A process
/// whose working directory cannot be read has gone or is another user's, so it is none of this test's.
pub fn processes_in(dir: &Path) -> R<Vec<u32>> {
    let me = std::process::id();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != me
            && std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd.starts_with(dir))
        {
            found.push(pid);
        }
    }
    Ok(found)
}

/// Every path under `dir` with its contents, sorted: equal before and after means nothing was written.
pub fn tree(dir: &Path) -> R<Vec<(PathBuf, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d)? {
            let path = entry?.path();
            if path.is_dir() {
                todo.push(path.clone());
                out.push((path, Vec::new()));
            } else {
                let bytes = std::fs::read(&path)?;
                out.push((path, bytes));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The position of `needle` in `hay` at or after `from`.
pub fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// CSI sequence ratatui emits at the end of every drawn frame that has a cursor (cursor show).
pub const SHOW_CURSOR: &[u8] = b"\x1b[?25h";

/// The one it emits at the end of a frame without a cursor, as long as [`SHOW_CURSOR`].
const HIDE_CURSOR: &[u8] = b"\x1b[?25l";

/// Which record of a frame is at `path`, `None` when there is none. `hoh` publishes each as a new file renamed over the
/// last (`debug_hold::publish`), and two that are made within one tick of the kernel's clock have the same time: a fence
/// that asked for another time alone waited for ever (FLAKE-87). The file is another one each time.
pub fn published(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let held = std::fs::metadata(path).ok()?;
    Some((
        held.modified().ok()?,
        std::os::unix::fs::MetadataExt::ino(&held),
    ))
}

const MENU_WAIT: Duration = Duration::from_secs(15);

/// Wait (at most `timeout`) until `pty`'s screen satisfies `want`, invoking `check` before every
/// poll and before accepting even a matching frame (DC-T06S4-HOLD).
pub fn screen_until_checked(
    pty: &Pty,
    rows: u16,
    cols: u16,
    timeout: Duration,
    check: &impl Fn() -> R,
    want: impl Fn(&str) -> bool,
) -> R<String> {
    let end = Instant::now() + timeout;
    loop {
        check()?;
        let screen = snapshot(&pty.output(), rows, cols)?;
        if want(&screen) {
            check()?;
            return Ok(screen);
        }
        if Instant::now() > end {
            return Err(
                format!("the screen was not as wanted within {timeout:?}:\n{screen}").into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Team and focus-picker rows. A selected row is `> role · … epoch …`.
pub fn menu_rows(screen: &str) -> Vec<(bool, String)> {
    let mut rows = Vec::new();
    for line in screen.lines() {
        let body = line.trim();
        let body = body.trim_start_matches(['│', '┃', '|']);
        let body = body.trim_end_matches(['│', '┃', '|']);
        let body = body.trim();
        let selected = body.starts_with('>');
        let body = if selected {
            body[1..].trim_start()
        } else {
            body
        };
        let Some((role, rest)) = body.split_once(" · ") else {
            continue;
        };
        let role = role.trim();
        if role.is_empty() || role.contains(' ') || !rest.contains("epoch") {
            continue;
        }
        rows.push((selected, role.to_owned()));
    }
    rows
}

/// Move the Team / Focus-picker selection to `role`, waiting after each Up/Down for the frame
/// whose selection actually moved (DC-T06S4-SELECT / T06S4-303). Never sleeps a fixed interval.
pub fn move_to_role(
    pty: &mut Pty,
    rows: u16,
    cols: u16,
    role: &str,
    mut screen: String,
    check: &impl Fn() -> R,
) -> R<String> {
    for _ in 0..24 {
        check()?;
        let menu = menu_rows(&screen);
        let cur = menu.iter().position(|(selected, _)| *selected);
        let target = menu.iter().position(|(_, name)| name == role);
        let (Some(cur), Some(target_at)) = (cur, target) else {
            return Err(format!(
                "could not see {role} among {:?}:\n{screen}",
                menu.iter()
                    .map(|(_, name)| name.as_str())
                    .collect::<Vec<_>>()
            )
            .into());
        };
        if cur == target_at {
            return Ok(screen);
        }
        let next = if cur > target_at { cur - 1 } else { cur + 1 };
        let expect = menu[next].1.clone();
        pty.send(if cur > target_at {
            b"\x1b[A"
        } else {
            b"\x1b[B"
        })?;
        screen = screen_until_checked(pty, rows, cols, Duration::from_secs(5), check, |shown| {
            menu_rows(shown)
                .iter()
                .any(|(selected, name)| *selected && name == &expect)
        })?;
    }
    Err(format!("selection did not reach {role}:\n{screen}").into())
}

/// Open Ctrl+P -> Team (index 1), move selection to `role` one observed frame at a time, press
/// Enter to Focus on `role` (handling the shared-agent disambiguation picker when the agent owns
/// multiple roles).
pub fn focus_role(pty: &mut Pty, rows: u16, cols: u16, role: &str) -> R<String> {
    focus_role_checked(pty, rows, cols, role, &|| Ok(()))
}

/// As [`focus_role`], running `check` before every wait poll and accepted frame (DC-T06S4-SELECT).
pub fn focus_role_checked(
    pty: &mut Pty,
    rows: u16,
    cols: u16,
    role: &str,
    check: &impl Fn() -> R,
) -> R<String> {
    check()?;
    let want = format!("> {role}");
    let focused_head = format!("聚焦 {role}");
    pty.send(&[0x10])?;
    screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains("命令面板")
    })?;
    pty.send(b"\x1b[B")?;
    screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains("命令面板") && s.contains("> 团队")
    })?;
    pty.send(b"\r")?;
    let opened = screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains("团队") && menu_rows(s).iter().any(|(selected, _)| *selected)
    })?;
    let screen = move_to_role(pty, rows, cols, role, opened, check)?;
    assert!(
        screen.contains(&want),
        "could not select {want} in:\n{screen}"
    );
    pty.send(b"\r")?;
    let after = screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains(&focused_head) || s.contains("选择聚焦")
    })?;
    if after.contains(&focused_head) {
        return Ok(after);
    }
    let picker = screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains("选择聚焦") && menu_rows(s).iter().any(|(selected, _)| *selected)
    })?;
    let picked = move_to_role(pty, rows, cols, role, picker, check)?;
    assert!(
        picked.contains(&want),
        "could not pick {want} in focus picker:\n{picked}"
    );
    pty.send(b"\r")?;
    screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains(&focused_head)
    })
}

/// Why [`scroll_step_checked`] gave no answer (LOW21-R-105, DC-LOW21-OWN-FRAME F1): a caller and its tests tell a key
/// never read, a key read by a program not seen back in its input wait, and a key read with no frame drawn after it.
#[derive(Debug)]
pub enum ScrollStepError {
    /// The foreground program did not read the key within the timeout: `queued` bytes are still in the input queue.
    NotRead {
        key: Vec<u8>,
        queued: u64,
        timeout: Duration,
    },
    /// The key was read, but the program was not seen back in its wait for input (`poll` on its main thread) within the
    /// timeout (DC-LOW21-OWN-FRAME F1 step 2).
    NotWaiting { key: Vec<u8>, timeout: Duration },
    /// The key was read, and no complete frame (one ending in `SHOW_CURSOR`) followed within the timeout.
    NoFrame {
        key: Vec<u8>,
        timeout: Duration,
        screen: String,
    },
}

impl std::fmt::Display for ScrollStepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRead {
                key,
                queued,
                timeout,
            } => write!(
                f,
                "scroll key {key:?} not read within {timeout:?}: {queued} bytes still queued"
            ),
            Self::NotWaiting { key, timeout } => write!(
                f,
                "scroll key {key:?} was read, but the program was not seen back in its input wait within {timeout:?}"
            ),
            Self::NoFrame {
                key,
                timeout,
                screen,
            } => write!(
                f,
                "scroll key {key:?}: no complete frame after it was read within {timeout:?}; screen:\n{screen}"
            ),
        }
    }
}

impl std::error::Error for ScrollStepError {}

/// Send one scroll key (`key`) and answer from a frame drawn after the foreground program read and handled it
/// (DC-LOW21-OWN-FRAME F1): `(screen, screen != prev)`. The answer is the program's state after its synchronous handling
/// of the key; an effect the key starts that lands later (an asynchronous load) is not waited for. The program must
/// read its input and wait for it in `poll`/`ppoll` on its main thread, and redraw on SIGWINCH (hoh does: its event
/// loop's `paint_then_wait`, and signal-hook's SIGWINCH flag marks the frame dirty). No timed settle: each wait ends on
/// what it waits for, or at its `timeout`.
///
/// Its outcomes, closed (DC-LOW21-OUTCOMES C1; LOW21-R-500..R-506), step by step in this order. An error ends the step
/// where it arises and no later step runs: an error before step 1 types the key leaves it untyped, one before step 4
/// leaves the fence unasked (its call never made), one before step 5 looks for no frame. An error a call gives is
/// returned unchanged: its type (a caller downcasts it) and, for an `io::Error`, its errno.
/// - `check`'s error, unchanged: `check` runs before step 1, before every look for a frame in step 5 (looks at least
///   20 ms apart), and once more on the frame found before it is the answer.
/// 1. The key is proven read: the program ([`foreground_child`]) is stopped while it is typed, the key is seen queued,
///    the program resumed, the key seen gone. Errors, in this order:
///    - [`foreground_child`]'s: "the terminal was hung up" (its master closed, [`Pty::hang_up`]); the terminal's
///      foreground group or its leader's `/proc/<pid>/stat` unreadable (that call's `io::Error`); the foreground program
///      not a session leader this test started (named with its pid, ppid and session). Nothing typed.
///    - [`SignalFailed`] `{ signal: "SIGSTOP", pid, cause }`: the SIGSTOP call failed (reachable: the call opens a pidfd
///      and reads the stat file, so one free descriptor is too few, EMFILE), nothing typed; "the terminal's foreground
///      program {pid} is gone" when it was not delivered (the program is the caller's child, not reaped while the step
///      runs: not reached by a caller that keeps that premise).
///    - While the program is stopped: the stop not seen within `timeout` ("hoh not in state T within {timeout} (..)"),
///      or `/proc/<pid>/stat` not readable as text (that read's `io::Error`: `InvalidData` for a command name that is
///      not UTF-8), the key never typed; the key's write to the terminal failing (its `io::Error`); the key not seen
///      queued ("{n} bytes queued, not {len}, after {timeout:?}"; FIONREAD's `io::Error`). SIGCONT is sent after each of
///      them, and such an error is the answer even when that SIGCONT fails too (the program then stays stopped).
///    - [`SignalFailed`] `{ signal: "SIGCONT", pid, cause }`: the SIGCONT call failed (as SIGSTOP's), the key typed and
///      queued and the program left stopped; "the terminal's foreground program {pid} ended while stopped" when it was
///      not delivered.
///    - [`ScrollStepError::NotRead`] `{ key, queued, timeout }`: `queued` bytes (all of the key, or what a read of part of
///      it left) still queued `timeout` after the resume (FIONREAD's `io::Error` when that count cannot be read).
/// 2. The same program (pid and start time) is seen back in its wait for input ([`in_input_wait`]) after step 1 saw the
///    queue empty: a wait begun after the read means all it did for the key on its main thread, its paint included, is
///    done. If the wait fails, check its start time and state again. Read errors other than absence propagate.
///    "the terminal's foreground program {pid} ended after it read the key: {why}" means it is gone, the start
///    time changed, or it ended without being reaped (Z or X). Only the same live program can give
///    [`ScrollStepError::NotWaiting`] `{ key, timeout }`. Once it is seen waiting:
///    [`foreground_child`]'s errors, and "the terminal's foreground program {pid} changed after it read the key" when the
///    foreground program (pid or start time) is another.
/// 3. Its output is drained ([`Pty::drained`]); `from` is the output's length then. Error: its [`NotDrained`]
///    `{ timeout }`, returned unchanged (LOW21-R-401).
/// 4. The fence: SIGWINCH to it by pid and start time ([`send_fence`], its call [`hoh_agents::identity::signal_if_same`],
///    or the answer of a [`FenceFault`] a test armed with [`fail_fences`]; counted by [`watch_fences`]). Errors:
///    "SIGWINCH was not delivered: the terminal's foreground program {pid} is gone"; [`SignalFailed`] `{ signal:
///    "SIGWINCH", pid, cause }` when the call fails, its `io::Error` kept as `cause` and
///    [`std::error::Error::source`], the errno unchanged (LOW21-R-402).
/// 5. The answer: the FIRST complete frame that ends after `from`, its end the last byte of an exact `SHOW_CURSOR`
///    (`ESC [ ? 2 5 h`; a sequence that differs from it in any byte ends no frame, LOW21-R-400), the screen judged
///    ([`snapshot`]) up to that end, never with a byte after it: `Ok((screen, screen != prev))`. The first observation
///    must precede the deadline, even if the preceding check took time. The final check may finish later.
///    None within `timeout`: [`ScrollStepError::NoFrame`] `{ key, timeout, screen }`, `screen` the whole screen
///    (every row) of all output so far, never "unchanged". A terminal of zero rows or zero columns has no screen.
///    With `rows` or `cols` 0 [`snapshot`] gives "a terminal has at least one row and one column" instead of the frame or
///    `NoFrame` (the size is looked at only here, after the key was read and the fence sent; LOW21-R-505). [`snapshot`]'s
///    erase check fails only for another screen helper: unreachable with [`screen`].
pub fn scroll_step_checked(
    pty: &mut Pty,
    rows: u16,
    cols: u16,
    key: &[u8],
    prev: &str,
    timeout: Duration,
    check: &impl Fn() -> R,
) -> R<(String, bool)> {
    scroll_step(pty, (rows, cols), key, prev, timeout, check, None)
}

/// TEST-010-01 (FLAKE-89). A Workspace PageUp can trigger an asynchronous
/// load. Keep the same read and redraw fence, then look for the first complete
/// frame whose body moved. A changed event hint alone cannot advance the page.
/// At the top a complete stationary page is an answer once the wait expires.
pub fn workspace_page_up(
    pty: &mut Pty,
    rows: u16,
    cols: u16,
    prev: &str,
    timeout: Duration,
    body: impl Fn(&str) -> Vec<String>,
) -> R<(String, bool)> {
    scroll_step(
        pty,
        (rows, cols),
        b"\x1b[5~",
        prev,
        timeout,
        &|| Ok(()),
        Some(&body),
    )
}

type BodyRows<'a> = &'a dyn Fn(&str) -> Vec<String>;

fn scroll_step(
    pty: &mut Pty,
    (rows, cols): (u16, u16),
    key: &[u8],
    prev: &str,
    timeout: Duration,
    check: &impl Fn() -> R,
    body: Option<BodyRows<'_>>,
) -> R<(String, bool)> {
    let page = body.map(|rows| (rows, rows(prev)));
    check()?;
    let (pid, start) = pty.send_and_wait_until_read_by_foreground(key, timeout)?;
    if let Err(e) = in_input_wait(pid, timeout) {
        if hoh_agents::identity::start_id(pid)?.as_ref() != Some(&start)
            || matches!(proc_state(pid)?, None | Some('Z' | 'X'))
        {
            return Err(format!(
                "the terminal's foreground program {pid} ended after it read the key: {e}"
            )
            .into());
        }
        return Err(Box::new(ScrollStepError::NotWaiting {
            key: key.to_vec(),
            timeout,
        }));
    }
    let (now, now_start) = foreground_child(pty)?;
    if now != pid || now_start != start {
        return Err(format!(
            "the terminal's foreground program {pid} changed after it read the key"
        )
        .into());
    }
    pty.drained(timeout)?;
    let mut from = pty.output().len();
    send_fence(pid, &start, fence_call)?;
    let end = Instant::now() + timeout;
    let mut stationary = None;
    loop {
        check()?;
        let out = pty.output();
        // Date this observation before accepting anything from it (LOW21-R-305).
        if Instant::now() >= end {
            if let Some(screen) = stationary {
                return Ok((screen, false));
            }
            return Err(Box::new(ScrollStepError::NoFrame {
                key: key.to_vec(),
                timeout,
                screen: snapshot(&out, rows, cols)?,
            }));
        }
        // One read can contain a status update, a page and a later redraw.
        while let Some(frame_end) = first_frame_end(&out, from) {
            let screen = snapshot(&out[..frame_end], rows, cols)?;
            if let Some((body, previous)) = &page
                && body(&screen) == *previous
            {
                stationary = Some(screen);
                from = frame_end;
                continue;
            }
            check()?;
            let changed = screen != prev;
            return Ok((screen, changed));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The most displayed rows the status reader follows with Down: one press per row and the press
/// that finds the end (T06S4-201 R-103). The largest page the tests draw is TEST-011-04's 8×40 one:
/// 40 columns is the narrowest width any caller uses (the others are 80 or wider, where facts wrap
/// less) and its facts take 53 displayed rows there, measured on 4591b65f. The old cap of 45
/// presses stopped 8 rows short of its end without saying so. 256 is nearly five times that page: a
/// page that grows still reaches its end, and a page that never stops scrolling fails within 256
/// presses, each one frame, instead of running on.
pub const STATUS_PAGE_MAX_ROWS: usize = 256;

/// Press Down until a press changes nothing: the end of the page. Returns the number of presses. A
/// page still scrolling after `max_rows` presses is an error naming the size: the reader must not
/// stop short of the end without saying so, or the caller's negative assertions cover only part of
/// the page (T06S4-201 R-103).
fn press_down_to_the_end(
    rows: u16,
    cols: u16,
    max_rows: usize,
    mut press: impl FnMut() -> R<bool>,
) -> R<usize> {
    for pressed in 1..=max_rows {
        if !press()? {
            return Ok(pressed);
        }
    }
    Err(format!(
        "status page {rows}x{cols}: {max_rows} Down presses without reaching the end of the page"
    )
    .into())
}

/// A signal to the terminal's foreground program that could not be sent (LOW21-R-303): which signal, to which pid, and
/// the failed call as its cause ([`std::error::Error::source`]).
#[derive(Debug)]
pub struct SignalFailed {
    pub signal: &'static str,
    pub pid: u32,
    pub cause: std::io::Error,
}

impl std::fmt::Display for SignalFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} to the terminal's foreground program {} could not be sent: {}",
            self.signal, self.pid, self.cause
        )
    }
}

impl std::error::Error for SignalFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

/// Step 4 of [`scroll_step_checked`], the fence: SIGWINCH to `pid` while it is the process started at `start`, through
/// `send` ([`hoh_agents::identity::signal_if_same`] there; a stub in its unit test). Not delivered (the process gone)
/// is an error naming SIGWINCH and `pid`; a call that fails is a [`SignalFailed`] naming them, its cause kept.
pub fn send_fence(
    pid: u32,
    start: &str,
    send: impl FnOnce(u32, &str, rustix::process::Signal) -> std::io::Result<bool>,
) -> R {
    match send(pid, start, rustix::process::Signal::WINCH) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "SIGWINCH was not delivered: the terminal's foreground program {pid} is gone"
        )
        .into()),
        Err(cause) => Err(Box::new(SignalFailed {
            signal: "SIGWINCH",
            pid,
            cause,
        })),
    }
}

/// What a fence on this thread answers instead of signalling while a [`FenceFaultGuard`] lives (test-only,
/// LOW21-R-402): the call fails with this errno, or answers "not delivered".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FenceFault {
    Errno(i32),
    NotDelivered,
}

/// What fences asked while a [`FenceFault`] was armed: (pid, start time, signal), in order.
pub type FenceAsked = Vec<(u32, String, rustix::process::Signal)>;

thread_local! {
    /// What the fences of this thread answer while armed (a [`FenceFault`] of [`fail_fences`]; `None`, the call made, of
    /// [`watch_fences`]) and what each fence asked while armed.
    static FENCE_FAULT: std::cell::RefCell<Option<(Option<FenceFault>, FenceAsked)>> =
        const { std::cell::RefCell::new(None) };
}

/// Arms `fault` for the fences of [`scroll_step_checked`] on this thread until the guard is dropped (test-only,
/// LOW21-R-402): the fence's call is not made; [`send_fence`] gets `fault`'s answer at the call boundary instead.
pub fn fail_fences(fault: FenceFault) -> FenceFaultGuard {
    FENCE_FAULT.with(|armed| *armed.borrow_mut() = Some((Some(fault), Vec::new())));
    FenceFaultGuard(())
}

/// Records the fences of [`scroll_step_checked`] on this thread until the guard is dropped, each call made as without
/// it (test-only, LOW21-R-500, R-508): what a step asked of the fence ([`FenceFaultGuard::asked`]) is counted at its call,
/// whatever the program noted of the signals it handled.
pub fn watch_fences() -> FenceFaultGuard {
    FENCE_FAULT.with(|armed| *armed.borrow_mut() = Some((None, Vec::new())));
    FenceFaultGuard(())
}

/// Disarms [`fail_fences`] and [`watch_fences`] when dropped.
pub struct FenceFaultGuard(());

impl FenceFaultGuard {
    /// What the fences asked while armed.
    pub fn asked(&self) -> FenceAsked {
        FENCE_FAULT.with(|armed| {
            armed
                .borrow()
                .as_ref()
                .map(|(_, asked)| asked.clone())
                .unwrap_or_default()
        })
    }
}

impl Drop for FenceFaultGuard {
    fn drop(&mut self) {
        FENCE_FAULT.with(|armed| *armed.borrow_mut() = None);
    }
}

/// The fence's call ([`send_fence`]'s `send`): [`hoh_agents::identity::signal_if_same`], or the answer of a
/// [`FenceFault`] armed on this thread; recorded with what it was asked while [`fail_fences`] or [`watch_fences`] is
/// armed.
fn fence_call(pid: u32, start: &str, signal: rustix::process::Signal) -> std::io::Result<bool> {
    let fault = FENCE_FAULT.with(|armed| {
        armed.borrow_mut().as_mut().and_then(|(fault, asked)| {
            asked.push((pid, start.to_owned(), signal));
            *fault
        })
    });
    match fault {
        Some(FenceFault::Errno(errno)) => Err(std::io::Error::from_raw_os_error(errno)),
        Some(FenceFault::NotDelivered) => Ok(false),
        None => hoh_agents::identity::signal_if_same(pid, start, signal),
    }
}

/// The end (just past its `SHOW_CURSOR`) of the first complete frame in `out` that ends after byte `from`.
fn first_frame_end(out: &[u8], from: usize) -> Option<usize> {
    find(
        out,
        SHOW_CURSOR,
        (from + 1).saturating_sub(SHOW_CURSOR.len()),
    )
    .map(|at| at + SHOW_CURSOR.len())
}

/// Open Ctrl+P -> Status page (index 4), scroll through every line with frame synchronisation,
/// collect all unique lines, then Esc and wait for the status page to close.
pub fn read_status_page(pty: &mut Pty, rows: u16, cols: u16) -> R<String> {
    read_status_page_checked(pty, rows, cols, &|| Ok(()))
}

/// As [`read_status_page`], running `check` before every poll and accepted frame.
pub fn read_status_page_checked(
    pty: &mut Pty,
    rows: u16,
    cols: u16,
    check: &impl Fn() -> R,
) -> R<String> {
    check()?;
    pty.send(&[0x10])?;
    screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
        s.contains("命令面板")
    })?;
    for label in ["> 团队", "> 聚焦", "> 分屏", "> 状态"] {
        pty.send(b"\x1b[B")?;
        screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| {
            s.contains("命令面板") && s.contains(label)
        })?;
    }
    pty.send(b"\r")?;
    let mut screen =
        screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| s.contains("mode "))?;
    let mut seen: Vec<String> = Vec::new();
    let mut add = |text: &str| {
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !seen.iter().any(|existing| existing == trimmed) {
                seen.push(trimmed.to_owned());
            }
        }
    };
    add(&screen);
    press_down_to_the_end(rows, cols, STATUS_PAGE_MAX_ROWS, || {
        let (next, changed) = scroll_step_checked(
            pty,
            rows,
            cols,
            b"\x1b[B",
            &screen,
            Duration::from_secs(5),
            check,
        )?;
        screen = next;
        add(&screen);
        Ok(changed)
    })?;
    let last_status = screen;
    pty.send(b"\x1b")?;
    screen_until_checked(pty, rows, cols, MENU_WAIT, check, |s| s != last_status)?;
    check()?;
    Ok(seen.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::{R, STATUS_PAGE_MAX_ROWS, press_down_to_the_end};

    /// A page of `rows` displayed rows read from its first: every press but the last changes the screen.
    fn page(rows: usize) -> impl FnMut() -> R<bool> {
        let mut pressed = 0;
        move || {
            pressed += 1;
            Ok(pressed < rows)
        }
    }

    /// T06S4-201 fix 1 (R-103): the reader follows the longest page the tests draw to its end.
    /// TEST-011-04's page at 40 columns takes 53 displayed rows (measured on 4591b65f); the old cap
    /// of 45 presses stopped 8 rows short of its end without saying so.
    #[test]
    fn status_reader_reaches_the_end_of_the_longest_page() -> R {
        for rows in [53, STATUS_PAGE_MAX_ROWS] {
            assert_eq!(
                press_down_to_the_end(8, 40, STATUS_PAGE_MAX_ROWS, page(rows))?,
                rows,
                "a page of {rows} rows"
            );
        }
        Ok(())
    }

    /// The bound is a guard, not a silent stop: a page still scrolling when it is hit is an error
    /// that names the size.
    #[test]
    fn status_reader_names_the_size_when_the_bound_is_hit() {
        let err = press_down_to_the_end(8, 40, 4, page(5))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("status page 8x40") && err.contains("4 Down presses"),
            "{err}"
        );
    }
}

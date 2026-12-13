//! `m4_measure tui`: the release TUI driver (M4-T10 S2-B; plan §4 P1; docs/adr/ADR-042.md decision 1, the TUI row).
//!
//! The driver runs in its literal scope like the SSE driver (launcher service + `hoh-m4-driver-<exec>-<path>-run.scope`,
//! taskset 0-3, read back and registered by `scripts/product/m4measure/tui_path.py`). It owns the PTY master and is
//! the outer terminal: its CLOCK_MONOTONIC ([`parts::mono_ns`]) is every sample's clock, its own (pid, start_time) the
//! timer, the TUI's (pid, start_time) the renderer.
//!
//! 1. Opens a PTY (master: RDWR|NOCTTY|CLOEXEC; the slave opened NOCTTY) at the first size, starts the counting proxy
//!    ([`crate::proxy`]) on the project's host socket and writes `D/ready.json`; waits for `D/release`.
//! 2. Starts the TUI: `setsid --ctty --wait systemd-run --user --scope --unit=<tui unit> --slice=<slice> <envelope> --
//!    taskset -c 0-3 <hoh> attach <run>`, the slave as its stdin, stdout and stderr. The driver is not a session leader,
//!    so `setsid` does not fork: it makes the child a session leader and takes the slave (its fd 0) as its controlling
//!    terminal (TIOCSCTTY), then `systemd-run` moves itself into the new literal scope and becomes `taskset`, then
//!    `hoh`: one pid from the spawn on, the driver's child. `attach_start_mono_ns` is taken just before the spawn.
//! 3. Waits for the first frame (top bar, empty editor, status line at the first size, the cursor after the prompt),
//!    then for a quiet screen (`stable_mono_ns`, only when the full quiet window was observed: DC-T10S2B-OBS O4);
//!    writes `D/tui.json` (identity, unit, the slave's rdev, the master's foreground group) and waits for
//!    `D/tui-registered.json`, the orchestrator's readback and guardian registration of the TUI's scope and process.
//! 4. Inputs, closed loop (DC-T10S2B-OBS O1, O2): before each, every chunk read so far is applied and the screen must
//!    show the previous input's expected post-state (the chain precondition), else that sample is retracted and the
//!    size's run is OBSERVATION_INVALID. `start_mono_ns` is taken just before the `write()` (or the TIOCSWINSZ) and
//!    the input is `sent` as soon as the write succeeded. `visible_mono_ns` is a CLOCK_MONOTONIC read taken after the
//!    parser consumed the chunk holding the first frame end ([`crate::screen::Frame`], r2 F1: ratatui's `CSI ?25h`
//!    and the CUP after it, or `CSI ?25l`) at which the screen satisfies the input's predicate
//!    ([`crate::screen::Predicate`]: the expected editor row with the cursor where the TUI leaves it, the
//!    transcript's expected top row, or the whole frame of the new size after a clear that followed the TIOCSWINSZ,
//!    r2 F2), by the code that ran that parse; the chunk must have been read at or after the start (`read_mono_ns`,
//!    kept as a diagnostic) and the stamp must be within the per-input bound. An input not seen within its bound is
//!    `sent`, not `seen`, never resent: the driver waits for a quiet screen and checks the chain there. A seen sample
//!    is written to its file once a later check confirms the whole draft (a single-line draft on screen); a chain
//!    break retracts every sample not yet confirmed, each with its expected line and cursor, the frame it was first
//!    seen in and the frame that retracted it. Every settle's outcome (quiet, cap, eof) is in the result's log; a cap
//!    or the TUI's end at an input's or a size's end is OBSERVATION_INVALID.
//! 5. Ends by hanging up (the master closed: the TUI's terminal is gone), waits for its child, stops the proxy (SIGTERM,
//!    its starter's child), writes `D/result.json`. On SIGTERM, SIGINT or SIGHUP, on a failed required predicate, on
//!    an OBSERVATION_INVALID chain and on any error the same teardown runs before the exit (143 on a signal, 1 on a
//!    failure).
//!
//! Records: `D/samples/tui_input-<size>.jsonl` (judge.terminal_p95's sample: kind `input`, size, id `<size>/<k>`,
//! start/visible/latency, read_mono_ns, frame_index, clock `outer_pty`, timer, start_reader (the timer:
//! tui_judge.start_identity)), `D/samples/tui_screen-<size>.jsonl` (each state the screen model changed to: `mono_ns`
//! the read time as in round 1, read and parse times, sha256 of the rows, cursor, the frame ends the chunk held) and `D/result.json` (sent, seen, unseen, retracted, interrupted and unconfirmed ids per size, the
//! observation's validity, the clocks `{boot_id, time_ns}` of the driver and the proxy, DC-T10S2A-CLOCKS, the attach
//! instants, the TUI's and the proxy's exits).
//!
//! Plans (O5): edit units on ASCII text. Without `--plan`, per size whole units until `--inputs N` inputs (the resize
//! counts as the second size's first): `m4in:<u>` typed, Ctrl+J, Backspace (rejoins the line: a doubled Ctrl+J shows
//! at once), then the word erased by Backspace or, with `--submits`, submitted by Enter (each Enter on exactly its
//! unique `m4in:<u>`); every size starts with an empty draft. A `--plan` file (component tests) names the steps:
//! `[{"size": "80x24", "resize_hold_ms": null, "steps": [{"key": "char", "text": "a", "hold_ms": 800, "double": false,
//! "require": false}, ...]}, ...]`. Every plan is checked when it is built ([`validate_plan`]): printable ASCII, every
//! input changes what the screen shows, no resize to the size the terminal has (r2 F2), a Ctrl+J is followed by the Backspace that rejoins its line, a size other than
//! the last ends with an empty draft. `hold_ms` makes the driver ask the test, before the input, to suspend the
//! slave's output (D/hold-<k>.json, then D/hold-<k>.on) and wait after the outcome for its resumption
//! (D/hold-<k>.off); `double` sends the key's bytes twice in one write while the model takes it once; `require` fails
//! the driver when the input is not seen.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::parts;
use crate::screen::{Frame, PROMPT, Predicate, Screen, Size};

pub type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const MS: i64 = 1_000_000;
const SECOND: i64 = 1_000_000_000;
pub const OUTER_CLOCK: &str = "outer_pty";
const ENVELOPE: [&str; 6] = [
    "-p",
    "MemoryMax=8589934592",
    "-p",
    "MemorySwapMax=0",
    "-p",
    "CPUQuota=400%",
];

// ---- shared with the proxy -----------------------------------------------------------------------------------------

/// `--name value` options and bare `--flag`s.
#[derive(Debug, Default)]
pub struct Opts(BTreeMap<String, Option<String>>);

impl Opts {
    pub fn parse(argv: &[String]) -> R<Opts> {
        let mut out = BTreeMap::new();
        let mut i = 0;
        while i < argv.len() {
            let name = argv[i]
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {:?}", argv[i]))?;
            let value = argv.get(i + 1).filter(|v| !v.starts_with("--")).cloned();
            i += if value.is_some() { 2 } else { 1 };
            out.insert(name.to_owned(), value);
        }
        Ok(Opts(out))
    }
    pub fn get(&self, name: &str) -> R<&str> {
        self.opt(name)
            .ok_or_else(|| format!("--{name} is required").into())
    }
    pub fn opt(&self, name: &str) -> Option<&str> {
        self.0.get(name).and_then(|v| v.as_deref())
    }
    pub fn num<T: std::str::FromStr>(&self, name: &str) -> R<T>
    where
        T::Err: std::fmt::Display,
    {
        self.get(name)?
            .parse()
            .map_err(|e| format!("--{name}: {e}").into())
    }
    pub fn num_or<T: std::str::FromStr>(&self, name: &str, default: T) -> R<T>
    where
        T::Err: std::fmt::Display,
    {
        if self.opt(name).is_some() {
            self.num(name)
        } else {
            Ok(default)
        }
    }
    pub fn flag(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

/// /proc/<pid>/stat's start time (field 22, clock ticks since boot).
pub fn start_time(pid: u32) -> R<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat_fields(&stat)?
        .get(19)
        .ok_or("stat: starttime")?
        .parse()?)
}

/// The fields after `(comm)` of a /proc/<pid>/stat line: index 0 is field 3 (state).
fn stat_fields(stat: &str) -> R<Vec<&str>> {
    Ok(stat
        .rsplit_once(')')
        .ok_or("stat")?
        .1
        .split_whitespace()
        .collect())
}

/// {pid, start_time} of a live process, start_time an integer (tui_judge's identities).
pub fn identity(pid: u32) -> R<Value> {
    Ok(json!({"pid": pid, "start_time": start_time(pid)?}))
}

/// The clock identity a sample's clocks are compared by (DC-T10S2A-CLOCKS): one boot, one time namespace.
pub fn clock() -> R<Value> {
    Ok(json!({
        "boot_id": std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        "time_ns": std::fs::read_link("/proc/self/ns/time")?.to_string_lossy(),
    }))
}

pub fn write_json(path: &Path, value: &Value) -> R {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// A JSON file's value once it parses, within `limit`; a raised `term` ends the wait.
pub fn wait_file(path: &Path, limit: Duration, term: &AtomicBool) -> R<Value> {
    let end = parts::mono_ns() + i64::try_from(limit.as_nanos())?;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(value) = serde_json::from_str(&text)
        {
            return Ok(value);
        }
        if term.load(Ordering::SeqCst) {
            return Err(Stop::Signal.into());
        }
        if parts::mono_ns() > end {
            return Err(format!("{} did not appear within {limit:?}", path.display()).into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Why the driver stops before its plan's end.
#[derive(Debug)]
pub enum Stop {
    Signal,
    Required(String),
    /// A chain check failed (DC-T10S2B-OBS O2): the size's run is OBSERVATION_INVALID.
    Invalid(String),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Signal => write!(f, "signal"),
            Stop::Required(id) => write!(f, "required input {id} not seen"),
            Stop::Invalid(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Stop {}

/// The driver starts the proxy as its own executable's `proxy` role: `m4_measure proxy ...`.
fn relaunch(role: &str, args: &[String]) -> R<Command> {
    let mut c = Command::new(std::env::current_exe()?);
    c.arg(role).args(args);
    Ok(c)
}

// ---- the plan ------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Backspace,
    CtrlJ,
    Enter,
    /// A transcript page: the plan names the screen row of the transcript's top and the row it expects there.
    PageUp {
        row: usize,
        top: String,
    },
    PageDown {
        row: usize,
        top: String,
    },
}

impl Key {
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Key::Char(c) => c.to_string().into_bytes(),
            Key::Backspace => vec![0x7f],
            Key::CtrlJ => vec![0x0a],
            Key::Enter => vec![0x0d],
            Key::PageUp { .. } => b"\x1b[5~".to_vec(),
            Key::PageDown { .. } => b"\x1b[6~".to_vec(),
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Key::Char(_) => "char",
            Key::Backspace => "backspace",
            Key::CtrlJ => "ctrl_j",
            Key::Enter => "enter",
            Key::PageUp { .. } => "page_up",
            Key::PageDown { .. } => "page_down",
        }
    }

    /// What makes the key visible after the draft `expected` (the draft after the key).
    pub fn predicate(&self, expected: &Draft) -> Predicate {
        match self {
            Key::PageUp { row, top } | Key::PageDown { row, top } => Predicate::TopRow {
                row: *row,
                text: top.clone(),
                line: expected.line().to_owned(),
            },
            _ => Predicate::Editor(expected.line().to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub key: Key,
    pub hold_ms: Option<u64>,
    pub double: bool,
    pub require: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase {
    pub size: Size,
    pub resize_hold_ms: Option<u64>,
    pub steps: Vec<Step>,
}

impl Step {
    fn of(key: Key) -> Step {
        Step {
            key,
            hold_ms: None,
            double: false,
            require: false,
        }
    }
}

/// The default plan (DC-T10S2B-OBS O5): whole edit units, `count` inputs per size at least (the resize is the second
/// size's first). A unit types the unique `m4in:<u>`, Ctrl+J, the Backspace that rejoins the line, then submits the
/// draft by Enter (`submits`) or erases it by Backspace: every size starts with an empty draft.
pub fn default_plan(sizes: &[Size], count: usize, submits: bool) -> Vec<Phase> {
    let mut unit = 0;
    sizes
        .iter()
        .enumerate()
        .map(|(n, &size)| {
            let resize = usize::from(n > 0);
            let mut steps = Vec::new();
            while resize + steps.len() < count {
                unit += 1;
                let word = format!("m4in:{unit}");
                steps.extend(word.chars().map(|c| Step::of(Key::Char(c))));
                steps.extend([Key::CtrlJ, Key::Backspace].map(Step::of));
                if submits {
                    steps.push(Step::of(Key::Enter));
                } else {
                    steps.extend(word.chars().map(|_| Step::of(Key::Backspace)));
                }
            }
            Phase {
                size,
                resize_hold_ms: None,
                steps,
            }
        })
        .collect()
}

/// A plan the driver can prove (DC-T10S2B-OBS O2, O5): typed text is printable ASCII (R-113: a grapheme the outer
/// model cannot replay is outside the observed input range) and fits the editor row; every input's expected
/// post-state differs from its pre-state; a Ctrl+J is followed by the Backspace that rejoins its line (a doubled
/// Ctrl+J adds an empty line the editor row cannot show; the rejoining Backspace shows it at the next input); a size
/// other than the last ends with an empty draft (the next size starts empty).
pub fn validate_plan(phases: &[Phase]) -> R {
    let mut draft = Draft::default();
    for (n, phase) in phases.iter().enumerate() {
        let size = phase.size.name();
        // r2 F2: ratatui redraws nothing for a resize to the size it has (ratatui-core 0.1.2
        // src/terminal/resize.rs:64-73): such a resize could never be seen.
        if n > 0 && phases[n - 1].size == phase.size {
            return Err(format!("plan {size}: a resize to the current size").into());
        }
        let room = usize::from(phase.size.cols) - PROMPT.len() - 1;
        let mut page: Option<(usize, String)> = None;
        for (i, step) in phase.steps.iter().enumerate() {
            let at = format!("plan {size} step {}", i + 1);
            if let Key::Char(c) = step.key
                && !(' '..='~').contains(&c)
            {
                return Err(format!("{at}: {c:?} is not printable ASCII").into());
            }
            let mut after = draft.clone();
            after.apply(&step.key);
            if after.line().len() > room {
                return Err(format!("{at}: the line is wider than the editor row").into());
            }
            match &step.key {
                Key::PageUp { row, top } | Key::PageDown { row, top } => {
                    if page.as_ref() == Some(&(*row, top.clone())) {
                        return Err(format!("{at}: the page shows what the screen shows").into());
                    }
                    page = Some((*row, top.clone()));
                }
                _ if after.line() == draft.line() => {
                    return Err(format!("{at}: the input leaves the editor row as it was").into());
                }
                Key::CtrlJ if phase.steps.get(i + 1).map(|s| &s.key) != Some(&Key::Backspace) => {
                    return Err(format!(
                        "{at}: a Ctrl+J is followed by the Backspace that rejoins it"
                    )
                    .into());
                }
                _ => {}
            }
            draft = after;
        }
        if n + 1 < phases.len() && draft != Draft::default() {
            return Err(format!("plan {size}: the size ends with a draft").into());
        }
    }
    Ok(())
}

pub fn parse_plan(value: &Value) -> R<Vec<Phase>> {
    let phases = value.as_array().ok_or("plan: a list of phases")?;
    phases
        .iter()
        .map(|phase| {
            let size = Size::parse(phase["size"].as_str().ok_or("plan: size")?)?;
            let steps = phase["steps"]
                .as_array()
                .ok_or("plan: steps")?
                .iter()
                .map(|s| {
                    let key = match s["key"].as_str().ok_or("plan: key")? {
                        "char" => {
                            let mut chars = s["text"].as_str().ok_or("plan: text")?.chars();
                            match (chars.next(), chars.next()) {
                                (Some(c), None) => Key::Char(c),
                                _ => return Err("plan: a char step has one character".into()),
                            }
                        }
                        "backspace" => Key::Backspace,
                        "ctrl_j" => Key::CtrlJ,
                        "enter" => Key::Enter,
                        page @ ("page_up" | "page_down") => {
                            let row = usize::try_from(
                                s["row"].as_u64().ok_or("plan: a page step's row")?,
                            )?;
                            let top = s["top"]
                                .as_str()
                                .ok_or("plan: a page step's top")?
                                .to_owned();
                            if page == "page_up" {
                                Key::PageUp { row, top }
                            } else {
                                Key::PageDown { row, top }
                            }
                        }
                        other => return Err(format!("plan: key {other:?}").into()),
                    };
                    Ok(Step {
                        key,
                        hold_ms: s["hold_ms"].as_u64(),
                        double: s["double"].as_bool().unwrap_or(false),
                        require: s["require"].as_bool().unwrap_or(false),
                    })
                })
                .collect::<R<Vec<_>>>()?;
            Ok(Phase {
                size,
                resize_hold_ms: phase["resize_hold_ms"].as_u64(),
                steps,
            })
        })
        .collect()
}

/// The draft as the driver expects the editor to hold it: its lines; the editor row shows the last (the cursor's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft(Vec<String>);

impl Default for Draft {
    fn default() -> Self {
        Draft(vec![String::new()])
    }
}

impl Draft {
    pub fn apply(&mut self, key: &Key) {
        match key {
            Key::Char(c) => self.last_mut().push(*c),
            Key::Backspace => {
                if self.last_mut().pop().is_none() && self.0.len() > 1 {
                    self.0.pop();
                }
            }
            Key::CtrlJ => self.0.push(String::new()),
            Key::Enter => *self = Draft::default(),
            Key::PageUp { .. } | Key::PageDown { .. } => {}
        }
    }
    fn last_mut(&mut self) -> &mut String {
        if self.0.is_empty() {
            self.0.push(String::new());
        }
        let at = self.0.len() - 1;
        &mut self.0[at]
    }
    pub fn line(&self) -> &str {
        self.0.last().map_or("", String::as_str)
    }
    /// The editor row shows the whole draft: a check of it confirms every effect so far.
    pub fn single_line(&self) -> bool {
        self.0.len() == 1
    }
    /// The draft as text (lines joined by `\n`): what an Enter submits.
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.0.join("\n")
    }
}

// ---- the driver ----------------------------------------------------------------------------------------------------

enum Chunk {
    Bytes(i64, Vec<u8>),
    End(i64),
}

struct Pty {
    master: Option<Arc<OwnedFd>>,
    slave: Option<OwnedFd>,
    path: PathBuf,
    rdev: u64,
}

fn winsize(size: Size) -> rustix::termios::Winsize {
    rustix::termios::Winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Pty {
    fn master(&self) -> R<Arc<OwnedFd>> {
        self.master
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| "the master is closed".into())
    }

    fn open(size: Size) -> R<Pty> {
        use rustix::pty::OpenptFlags;
        let master =
            rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        rustix::pty::grantpt(&master)?;
        rustix::pty::unlockpt(&master)?;
        let path = PathBuf::from(
            rustix::pty::ptsname(&master, Vec::new())?
                .into_string()
                .map_err(|_| "ptsname is not UTF-8")?,
        );
        let slave = rustix::fs::open(
            &path,
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        let rdev = rustix::fs::fstat(&slave)?.st_rdev;
        rustix::termios::tcsetwinsize(&master, winsize(size))?;
        Ok(Pty {
            master: Some(Arc::new(master)),
            slave: Some(slave),
            path,
            rdev,
        })
    }
}

/// Reads the master and stamps each chunk with its read time (a diagnostic: the visible time is taken after the parse).
fn reader(master: Arc<OwnedFd>, stop: Arc<AtomicBool>, tx: mpsc::Sender<Chunk>) {
    let mut buf = vec![0u8; 1 << 16];
    let tick = rustix::time::Timespec {
        tv_sec: 0,
        tv_nsec: 20_000_000,
    };
    while !stop.load(Ordering::SeqCst) {
        let mut fds = [rustix::event::PollFd::new(
            &*master,
            rustix::event::PollFlags::IN,
        )];
        match rustix::event::poll(&mut fds, Some(&tick)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(_) => break,
        }
        match rustix::io::read(&*master, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let at = parts::mono_ns();
                if tx.send(Chunk::Bytes(at, buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
            // EIO: every slave descriptor is closed (the TUI ended; the driver dropped its own after the spawn).
            Err(_) => break,
        }
    }
    let _ = tx.send(Chunk::End(parts::mono_ns()));
}

/// One input's outcome (O1, r2 F1): `read` the read time of the chunk holding the first frame end at which the
/// predicate held, `visible` the stamp taken after that chunk's parse, `frame` the screen at that frame end.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Seen {
        read: i64,
        visible: i64,
        frame: Frame,
    },
    /// It held only after the per-input deadline (the stamp is checked, not the read time).
    Late {
        read: i64,
        visible: i64,
        frame: Frame,
    },
    /// It first held on a chunk read before the input's start: no effect of this input (O2).
    Premature {
        read: i64,
        visible: i64,
        frame: Frame,
    },
    Unseen,
}

/// What a settle observed (O4): only `Quiet` publishes a stable time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// No chunk for the full settle window; `stable_mono_ns` is the stamp after the last chunk's parse.
    Quiet { stable_mono_ns: i64 },
    /// The bound was reached while output continued.
    Cap,
    /// The reader ended (the TUI's terminal is gone).
    Eof,
}

/// The state the screen must show after an input (the next input's precondition, O2).
#[derive(Debug, Clone)]
struct Expect {
    size: String,
    id: String,
    predicate: Predicate,
    single_line: bool,
}

/// A seen sample not yet confirmed by a check of the whole draft; a retraction records its expected state and the
/// frame it was first seen in (R-306).
#[derive(Debug, Clone)]
struct Pending {
    size: String,
    id: String,
    line: Value,
    expected: Value,
    first_seen: Value,
}

struct Driver {
    dir: PathBuf,
    samples: PathBuf,
    term: Arc<AtomicBool>,
    timer: Value,
    pty: Option<Pty>,
    screen: Screen,
    rx: Option<mpsc::Receiver<Chunk>>,
    reader_stop: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
    ended_at: Option<i64>,
    last_hash: String,
    last_cursor: (u16, u16),
    last_parsed: i64,
    current: Option<String>,
    tui: Option<Child>,
    tui_identity: Option<Value>,
    proxy: Option<Child>,
    proxy_ready: Option<Value>,
    draft: Draft,
    bound_ns: i64,
    settle_ns: i64,
    expect: Option<Expect>,
    pending: Vec<Pending>,
    sent: BTreeMap<String, Vec<String>>,
    seen: BTreeMap<String, Vec<String>>,
    unseen: Vec<Value>,
    retracted: Vec<Value>,
    interrupted: Vec<Value>,
    invalid: Option<Value>,
    attach: serde_json::Map<String, Value>,
    log: Vec<Value>,
    /// Test builds only: the parse is delayed by this much (O1's proof).
    #[cfg(test)]
    parse_delay: Duration,
    /// Test builds only: the input's write takes this much longer.
    #[cfg(test)]
    write_delay: Duration,
}

/// `tui --dir D --project P --run RUN --hoh HOH --tui-unit U --slice S [--no-expansion] [--sizes 80x24,180x40]
/// [--inputs N] [--submits] [--plan F] [--bound-ms B] [--settle-ms Q] [--first-screen-s T]`.
pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv)?;
    let term = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&term))?;
    }
    let dir = PathBuf::from(opts.get("dir")?);
    let phases = match opts.opt("plan") {
        Some(plan) => parse_plan(&serde_json::from_slice(&std::fs::read(plan)?)?)?,
        None => {
            let sizes = opts
                .opt("sizes")
                .unwrap_or("80x24,180x40")
                .split(',')
                .map(Size::parse)
                .collect::<Result<Vec<_>, _>>()?;
            default_plan(&sizes, opts.num_or("inputs", 20)?, opts.flag("submits"))
        }
    };
    validate_plan(&phases)?;
    let first = phases.first().ok_or("an empty plan")?.size;
    let mut d = Driver::new(
        dir.clone(),
        first,
        opts.num_or::<i64>("bound-ms", 2000)? * MS,
        opts.num_or::<i64>("settle-ms", 300)? * MS,
        term,
    )?;
    let body = d.body(&opts, &phases);
    let (ended_by, code) = match &body {
        Ok(()) => ("done".to_owned(), 0),
        Err(e) => match e.downcast_ref::<Stop>() {
            Some(Stop::Signal) => ("signal".to_owned(), 143),
            Some(stop @ Stop::Required(_)) => (format!("predicate: {stop}"), 1),
            Some(stop @ Stop::Invalid(_)) => (format!("observation_invalid: {stop}"), 1),
            None => (format!("error: {e}"), 1),
        },
    };
    let teardown = d.finish();
    let unconfirmed: Vec<Value> = d
        .pending
        .iter()
        .map(|p| json!({"size": p.size, "id": p.id}))
        .collect();
    let result = json!({
        "ended_by": ended_by,
        "driver": d.timer,
        "clocks": {"driver": clock()?, "proxy": d.proxy_ready.as_ref().map(|r| r["clock"].clone())},
        "pty": d.pty.as_ref().map(|p| json!({"path": p.path, "rdev": p.rdev})),
        "attach": d.attach,
        "tui": d.tui_identity,
        "proxy": d.proxy_ready,
        "sent": d.sent,
        "seen": d.seen,
        "unseen": d.unseen,
        "retracted": d.retracted,
        "interrupted": d.interrupted,
        "unconfirmed": unconfirmed,
        "observation": d.invalid.clone().unwrap_or_else(|| json!({"status": "valid"})),
        "final_editor": d.screen.editor_row(),
        "final_state": d.screen.state(),
        "teardown": teardown,
        "log": d.log,
    });
    write_json(&dir.join("result.json"), &result)?;
    Ok(code)
}

impl Driver {
    fn new(
        dir: PathBuf,
        first: Size,
        bound_ns: i64,
        settle_ns: i64,
        term: Arc<AtomicBool>,
    ) -> R<Driver> {
        let samples = dir.join("samples");
        std::fs::create_dir_all(&samples)?;
        Ok(Driver {
            dir,
            samples,
            term,
            timer: identity(std::process::id())?,
            pty: None,
            screen: Screen::new(first)?,
            rx: None,
            reader_stop: Arc::new(AtomicBool::new(false)),
            reader: None,
            ended_at: None,
            last_hash: String::new(),
            last_cursor: (0, 0),
            last_parsed: parts::mono_ns(),
            current: None,
            tui: None,
            tui_identity: None,
            proxy: None,
            proxy_ready: None,
            draft: Draft::default(),
            bound_ns,
            settle_ns,
            expect: None,
            pending: Vec::new(),
            sent: BTreeMap::new(),
            seen: BTreeMap::new(),
            unseen: Vec::new(),
            retracted: Vec::new(),
            interrupted: Vec::new(),
            invalid: None,
            attach: serde_json::Map::new(),
            log: Vec::new(),
            #[cfg(test)]
            parse_delay: Duration::ZERO,
            #[cfg(test)]
            write_delay: Duration::ZERO,
        })
    }

    fn body(&mut self, opts: &Opts, phases: &[Phase]) -> R {
        let first = phases[0].size;
        let project = PathBuf::from(opts.get("project")?);
        self.pty = Some(Pty::open(first)?);
        self.start_proxy(&project)?;
        let pty = self.pty.as_ref().ok_or("pty")?;
        write_json(
            &self.dir.join("ready.json"),
            &json!({"driver": self.timer, "clock": clock()?, "pty": {"path": pty.path, "rdev": pty.rdev},
                    "proxy": self.proxy_ready, "size": first.name()}),
        )?;
        wait_file(
            &self.dir.join("release"),
            Duration::from_secs(600),
            &self.term,
        )?;
        self.start_tui(opts, &project)?;
        self.first_screen(first, opts.num_or("first-screen-s", 60)?)?;
        self.publish_tui(opts)?;
        wait_file(
            &self.dir.join("tui-registered.json"),
            Duration::from_secs(60),
            &self.term,
        )?;
        self.plan(phases)
    }

    /// The first frame of the first size within `seconds` of the attach start, then a quiet screen (O4: only a full
    /// quiet window gives `stable_mono_ns`; a cap or the TUI's end fails the attach).
    fn first_screen(&mut self, first: Size, seconds: i64) -> R {
        let start = self.attach_i64("start_mono_ns")?;
        // The TUI's first draw resizes nothing: no clear to wait for (r2 F2).
        let frame = Predicate::Frame {
            size: first,
            line: String::new(),
            after_clear: None,
        };
        match self.wait(&frame, start, start + seconds * SECOND)? {
            Outcome::Seen { read, visible, .. } => {
                self.attach
                    .insert("first_screen_mono_ns".into(), json!(visible));
                self.attach
                    .insert("first_screen_read_mono_ns".into(), json!(read));
            }
            _ if self.ended_at.is_some() => {
                return Err("the TUI ended before its first screen".into());
            }
            _ => return Err("the TUI drew no first screen".into()),
        }
        let settled = self.settle(5 * SECOND)?;
        self.log_settle("first-screen", settled);
        match settled {
            Settled::Quiet { stable_mono_ns } => {
                self.attach.insert("settled".into(), json!("quiet"));
                self.attach
                    .insert("stable_mono_ns".into(), json!(stable_mono_ns));
            }
            Settled::Cap => {
                self.attach.insert("settled".into(), json!("cap"));
                return Err("the first screen did not settle within 5 s".into());
            }
            Settled::Eof => {
                self.attach.insert("settled".into(), json!("eof"));
                return Err("the TUI ended before its first screen settled".into());
            }
        }
        self.expect = Some(Expect {
            size: first.name(),
            id: "first-screen".into(),
            predicate: frame,
            single_line: true,
        });
        Ok(())
    }

    fn plan(&mut self, phases: &[Phase]) -> R {
        for (n, phase) in phases.iter().enumerate() {
            let size = phase.size.name();
            let mut k = 0;
            if n > 0 {
                k += 1;
                self.resize(phase, &format!("{size}/{k}"))?;
            }
            for step in &phase.steps {
                k += 1;
                self.key(&size, step, &format!("{size}/{k}"))?;
            }
            // O2: the size's last input is checked by a final read after a quiet screen.
            self.drain()?;
            self.settled(&format!("{size}/end"))?;
            self.check_chain(&format!("{size}/end"))?;
        }
        Ok(())
    }

    fn attach_i64(&self, name: &str) -> R<i64> {
        self.attach
            .get(name)
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("attach.{name}").into())
    }

    fn start_proxy(&mut self, project: &Path) -> R {
        let ready = self.dir.join("proxy-ready.json");
        let args: Vec<String> = [
            "--project",
            &project.to_string_lossy(),
            "--log",
            &self.dir.join("proxy.jsonl").to_string_lossy(),
            "--ready",
            &ready.to_string_lossy(),
            "--parent",
            &std::process::id().to_string(),
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let child = relaunch("proxy", &args)?
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(self.dir.join("proxy.stdout"))?)
            .stderr(std::fs::File::create(self.dir.join("proxy.stderr"))?)
            .spawn()?;
        self.proxy = Some(child);
        let end = parts::mono_ns() + 30 * SECOND;
        loop {
            if let Ok(text) = std::fs::read_to_string(&ready)
                && let Ok(value) = serde_json::from_str::<Value>(&text)
            {
                self.proxy_ready = Some(value);
                return Ok(());
            }
            if let Some(proxy) = self.proxy.as_mut()
                && let Some(status) = proxy.try_wait()?
            {
                return Err(format!("the proxy ended before it was ready: {status}").into());
            }
            if self.term.load(Ordering::SeqCst) {
                return Err(Stop::Signal.into());
            }
            if parts::mono_ns() > end {
                return Err("the proxy was not ready within 30 s".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The reader thread on the master: every chunk it reads goes to the driver in order.
    fn start_reader(&mut self) -> R {
        let (tx, rx) = mpsc::channel();
        let master = self.pty.as_ref().ok_or("pty")?.master()?;
        let stop = Arc::clone(&self.reader_stop);
        self.reader = Some(std::thread::spawn(move || reader(master, stop, tx)));
        self.rx = Some(rx);
        Ok(())
    }

    fn start_tui(&mut self, opts: &Opts, project: &Path) -> R {
        // The driver's own slave descriptor goes with the spawn (R-200): once the TUI ends, no slave is open and the
        // master reads EIO at once.
        let slave = self
            .pty
            .as_mut()
            .ok_or("pty")?
            .slave
            .take()
            .ok_or("slave")?;
        let mut c = Command::new("setsid");
        c.args([
            "--ctty",
            "--wait",
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
        ]);
        if opts.flag("no-expansion") {
            c.arg("--expand-environment=no");
        }
        c.arg(format!("--unit={}", opts.get("tui-unit")?))
            .arg(format!("--slice={}", opts.get("slice")?))
            .args(ENVELOPE)
            .args(["--", "taskset", "-c", "0-3"])
            .arg(opts.get("hoh")?)
            .arg("attach")
            .arg(opts.get("run")?)
            .current_dir(project)
            .env_remove("COLUMNS")
            .env_remove("LINES")
            .env("TERM", "xterm-256color")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        self.start_reader()?;
        let start = parts::mono_ns();
        let child = c.spawn()?;
        drop(c);
        self.attach.insert("start_mono_ns".into(), json!(start));
        self.attach.insert("child_pid".into(), json!(child.id()));
        self.tui = Some(child);
        Ok(())
    }

    /// The TUI's identity as the driver sees it, for the orchestrator's readback: the child's pid and start time,
    /// its stat's session, tty_nr and tpgid against the slave's rdev, the master's foreground group.
    fn publish_tui(&mut self, opts: &Opts) -> R {
        let pid = self.tui.as_ref().ok_or("tui")?.id();
        let pty = self.pty.as_ref().ok_or("pty")?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let fields = stat_fields(&stat)?;
        let field = |n: usize| -> R<i64> { Ok(fields.get(n - 3).ok_or("stat field")?.parse()?) };
        let foreground = rustix::termios::tcgetpgrp(&*pty.master()?)?
            .as_raw_nonzero()
            .get();
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"))?;
        let value = json!({
            "pid": pid, "start_time": start_time(pid)?, "exe": exe,
            "unit": format!("{}.scope", opts.get("tui-unit")?),
            "session": field(6)?, "pgrp": field(5)?, "tty_nr": field(7)?, "tpgid": field(8)?,
            "master_foreground": foreground, "pty": {"path": pty.path, "rdev": pty.rdev},
            "attach": self.attach,
        });
        self.tui_identity = Some(json!({"pid": pid, "start_time": value["start_time"]}));
        write_json(&self.dir.join("tui.json"), &value)
    }

    /// Apply one chunk to the screen and stamp the parse (O1: the CLOCK_MONOTONIC read after the parser consumed the
    /// chunk, by the code that ran the parse); record the state when the screen or the cursor changed (`mono_ns` the
    /// read time as in round 1, R-310). The stamp and the frame ends the chunk held, in order (r2 F1).
    fn feed(&mut self, read: i64, bytes: &[u8]) -> R<(i64, Vec<Frame>)> {
        #[cfg(test)]
        if !self.parse_delay.is_zero() {
            std::thread::sleep(self.parse_delay);
        }
        let frames = self.screen.feed(bytes);
        let parsed = parts::mono_ns();
        self.last_parsed = parsed;
        let hash = self.screen.hash();
        let cursor = self.screen.cursor();
        // A chunk that ends a frame always has its record (r3 F3, R-413): the visible instant's record exists however
        // the reads cut the output, also when the frame end's bytes change neither the text nor the cursor.
        if hash != self.last_hash || cursor != self.last_cursor || !frames.is_empty() {
            let size = self.screen.size().name();
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.samples.join(format!("tui_screen-{size}.jsonl")))?;
            writeln!(
                file,
                "{}",
                json!({"size": size, "mono_ns": read, "read_mono_ns": read, "parsed_mono_ns": parsed,
                       "hash": hash, "cursor": [cursor.0, cursor.1], "input": self.current,
                       "frame_ends": frames.iter().map(|f| f.index).collect::<Vec<_>>()})
            )?;
            self.last_hash = hash;
            self.last_cursor = cursor;
        }
        Ok((parsed, frames))
    }

    /// Receive one chunk until `deadline`; None on the deadline or the reader's end; a raised term flag (checked every
    /// 50 ms) stops.
    fn next(&mut self, deadline: i64) -> R<Option<(i64, Vec<u8>)>> {
        loop {
            if self.term.load(Ordering::SeqCst) {
                return Err(Stop::Signal.into());
            }
            let now = parts::mono_ns();
            if now >= deadline || self.ended_at.is_some() {
                return Ok(None);
            }
            let wait = Duration::from_nanos(u64::try_from((deadline - now).min(50 * MS))?);
            let rx = self.rx.as_ref().ok_or("reader")?;
            match rx.recv_timeout(wait) {
                Ok(Chunk::Bytes(at, bytes)) => return Ok(Some((at, bytes))),
                Ok(Chunk::End(at)) => self.ended_at = Some(at),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => self.ended_at = Some(now),
            }
        }
    }

    /// Apply every chunk already read (the state before an input's start).
    fn drain(&mut self) -> R {
        while let Some((at, bytes)) = self.next_ready()? {
            self.feed(at, &bytes)?;
        }
        Ok(())
    }

    fn next_ready(&mut self) -> R<Option<(i64, Vec<u8>)>> {
        let rx = self.rx.as_ref().ok_or("reader")?;
        match rx.try_recv() {
            Ok(Chunk::Bytes(at, bytes)) => Ok(Some((at, bytes))),
            Ok(Chunk::End(at)) => {
                self.ended_at = Some(at);
                Ok(None)
            }
            Err(_) => Ok(None),
        }
    }

    /// The first frame end at which `predicate` holds, until `deadline` (O1, O2, r2 F1: a predicate is evaluated at
    /// frame ends only, each frame end of a chunk in order): seen when the chunk holding that frame end was read at
    /// or after `start` and its parse stamp is within the deadline.
    fn wait(&mut self, predicate: &Predicate, start: i64, deadline: i64) -> R<Outcome> {
        while let Some((read, bytes)) = self.next(deadline)? {
            let (visible, frames) = self.feed(read, &bytes)?;
            if let Some(frame) = frames.into_iter().find(|f| predicate.holds_at(f)) {
                if read < start {
                    return Ok(Outcome::Premature {
                        read,
                        visible,
                        frame,
                    });
                }
                if visible > deadline {
                    return Ok(Outcome::Late {
                        read,
                        visible,
                        frame,
                    });
                }
                return Ok(Outcome::Seen {
                    read,
                    visible,
                    frame,
                });
            }
        }
        Ok(Outcome::Unseen)
    }

    /// Wait until no chunk arrived for the settle time, at most `limit` (O4).
    fn settle(&mut self, limit: i64) -> R<Settled> {
        let end = parts::mono_ns() + limit;
        let mut stable = self.last_parsed;
        loop {
            let quiet_until = parts::mono_ns() + self.settle_ns;
            if quiet_until > end {
                return Ok(Settled::Cap);
            }
            match self.next(quiet_until)? {
                Some((read, bytes)) => stable = self.feed(read, &bytes)?.0,
                None if self.ended_at.is_some() => return Ok(Settled::Eof),
                None => {
                    return Ok(Settled::Quiet {
                        stable_mono_ns: stable,
                    });
                }
            }
        }
    }

    /// A quiet screen where the chain is checked; its outcome is logged (R-311); a cap, or the TUI's end, is
    /// OBSERVATION_INVALID: no quiet screen, no check.
    fn settled(&mut self, at: &str) -> R {
        let settled = self.settle(5 * SECOND)?;
        self.log_settle(at, settled);
        match settled {
            Settled::Quiet { .. } => Ok(()),
            Settled::Cap => self.invalidate(at, "the screen did not settle within 5 s"),
            Settled::Eof => self.invalidate(at, "the TUI ended before the screen settled"),
        }
    }

    fn log_settle(&mut self, at: &str, settled: Settled) {
        let outcome = match settled {
            Settled::Quiet { .. } => "quiet",
            Settled::Cap => "cap",
            Settled::Eof => "eof",
        };
        self.log.push(json!({"settle": at, "outcome": outcome}));
    }

    /// O2: the screen shows the previous input's expected post-state. A check of a single-line draft confirms every
    /// pending sample (written to its file, counted seen); a failed check retracts them and the size's run is
    /// OBSERVATION_INVALID.
    fn check_chain(&mut self, at: &str) -> R {
        let Some(expect) = self.expect.clone() else {
            return Ok(());
        };
        if expect.predicate.holds(&self.screen) {
            if expect.single_line {
                self.confirm()?;
            }
            return Ok(());
        }
        self.invalidate(
            at,
            &format!(
                "the screen left {} after {}",
                expect.predicate.text(),
                expect.id
            ),
        )
    }

    /// The size's run is OBSERVATION_INVALID: the pending samples are retracted, each with its own expected line
    /// (untrimmed) and cursor, the frame it was first seen in and the frame that retracted it (R-306).
    fn invalidate(&mut self, at: &str, why: &str) -> R {
        let expect = self.expect.as_ref();
        let size = self.screen.size();
        let failed = json!({"status": "OBSERVATION_INVALID", "size": expect.map(|e| e.size.clone()),
                            "after": expect.map(|e| e.id.clone()), "checked_at": at, "why": why,
                            "expected": expect.map(|e| e.predicate.text()),
                            "expected_state": expect.map(|e| e.predicate.expected(size)),
                            "shown": self.screen.state()});
        let retracted_state = self.screen.frame().map(Frame::state);
        for p in std::mem::take(&mut self.pending) {
            self.retracted.push(json!({"size": p.size, "id": p.id, "sample": p.line,
                                       "expected_line": p.expected["line"], "expected_cursor": p.expected["cursor"],
                                       "first_seen": p.first_seen, "retracted_state": retracted_state,
                                       "failed": failed}));
        }
        self.invalid = Some(failed);
        Err(Stop::Invalid(format!("{why} ({at})")).into())
    }

    fn confirm(&mut self) -> R {
        for p in std::mem::take(&mut self.pending) {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.samples.join(format!("tui_input-{}.jsonl", p.size)))?;
            writeln!(file, "{}", p.line)?;
            self.seen.entry(p.size).or_default().push(p.id);
        }
        Ok(())
    }

    fn hold(&mut self, id: &str, k: &str, hold_ms: u64) -> R {
        write_json(
            &self.dir.join(format!("hold-{k}.json")),
            &json!({"id": id, "hold_ms": hold_ms}),
        )?;
        wait_file(
            &self.dir.join(format!("hold-{k}.on")),
            Duration::from_secs(10),
            &self.term,
        )?;
        Ok(())
    }

    fn unhold(&mut self, k: &str, hold_ms: u64) -> R {
        let limit = Duration::from_millis(hold_ms) + Duration::from_secs(10);
        let off = wait_file(&self.dir.join(format!("hold-{k}.off")), limit, &self.term)?;
        self.log.push(json!({"hold": k, "off": off}));
        Ok(())
    }

    fn write_input(&self, master: &OwnedFd, bytes: &[u8]) -> R {
        #[cfg(test)]
        if !self.write_delay.is_zero() {
            std::thread::sleep(self.write_delay);
        }
        write_all(master, bytes)
    }

    /// R-108: an input is sent as soon as its write succeeded.
    fn mark_sent(&mut self, size: &str, id: &str) {
        self.sent
            .entry(size.to_owned())
            .or_default()
            .push(id.to_owned());
    }

    /// Wait for the input's predicate; a signal during the wait leaves it sent and interrupted.
    fn outcome(
        &mut self,
        size: &str,
        id: &str,
        what: &str,
        start: i64,
        predicate: &Predicate,
    ) -> R<Outcome> {
        match self.wait(predicate, start, start + self.bound_ns) {
            Err(e) => {
                if matches!(e.downcast_ref::<Stop>(), Some(Stop::Signal)) {
                    self.interrupted.push(
                        json!({"size": size, "id": id, "input": what, "start_mono_ns": start}),
                    );
                }
                Err(e)
            }
            ok => ok,
        }
    }

    /// The outcome recorded: a seen sample pends until a check confirms it; a late or unseen one is unseen.
    fn record(
        &mut self,
        size: &str,
        id: &str,
        start: i64,
        outcome: Outcome,
        what: &str,
        predicate: &Predicate,
    ) {
        let expected = predicate.text();
        match outcome {
            Outcome::Seen {
                read,
                visible,
                frame,
            } => self.pending.push(Pending {
                size: size.to_owned(),
                id: id.to_owned(),
                line: json!({"kind": "input", "size": size, "id": id, "start_mono_ns": start,
                             "visible_mono_ns": visible, "latency_ns": visible - start, "read_mono_ns": read,
                             "frame_index": frame.index, "clock": OUTER_CLOCK, "timer": self.timer,
                             "start_reader": self.timer, "input": what, "expected": expected}),
                expected: predicate.expected(frame.size),
                first_seen: frame.state(),
            }),
            Outcome::Late { read, visible, .. } | Outcome::Premature { read, visible, .. } => {
                let status = if matches!(outcome, Outcome::Late { .. }) {
                    "late"
                } else {
                    "premature"
                };
                self.unseen.push(json!({"size": size, "id": id, "input": what, "start_mono_ns": start,
                                        "status": status, "read_mono_ns": read, "visible_mono_ns": visible,
                                        "expected": expected, "screen_editor": self.screen.editor_row()}));
            }
            Outcome::Unseen => {
                self.unseen.push(json!({"size": size, "id": id, "input": what, "start_mono_ns": start,
                                        "status": "timeout", "expected": expected,
                                        "screen_editor": self.screen.editor_row()}));
            }
        }
    }

    /// After the outcome: a premature state is OBSERVATION_INVALID; an input not seen is never resent: a quiet
    /// screen, then the chain is checked at once (a doubled key or a late redraw shows at this input).
    fn after(&mut self, id: &str, outcome: Outcome, require: bool) -> R {
        match outcome {
            Outcome::Seen { .. } => Ok(()),
            Outcome::Premature { .. } => self.invalidate(
                id,
                "the expected state was on screen from bytes read before the input",
            ),
            Outcome::Late { .. } | Outcome::Unseen => {
                self.settled(id)?;
                self.check_chain(id)?;
                if require {
                    return Err(Stop::Required(id.to_owned()).into());
                }
                Ok(())
            }
        }
    }

    fn key(&mut self, size: &str, step: &Step, id: &str) -> R {
        let k = id.replace('/', "-");
        self.drain()?;
        self.check_chain(id)?;
        self.current = Some(id.to_owned());
        let mut expected = self.draft.clone();
        expected.apply(&step.key);
        let predicate = step.key.predicate(&expected);
        if predicate.holds(&self.screen) {
            return self.invalidate(id, "the expected state is on screen before the input");
        }
        if let Some(ms) = step.hold_ms {
            self.hold(id, &k, ms)?;
        }
        let mut bytes = step.key.bytes();
        if step.double {
            bytes.extend(step.key.bytes());
        }
        let master = self.pty.as_ref().ok_or("pty")?.master()?;
        let start = parts::mono_ns();
        self.write_input(&master, &bytes)?;
        self.mark_sent(size, id);
        let outcome = self.outcome(size, id, step.key.name(), start, &predicate)?;
        let seen = outcome.clone();
        self.draft = expected;
        self.expect = Some(Expect {
            size: size.to_owned(),
            id: id.to_owned(),
            predicate: predicate.clone(),
            single_line: self.draft.single_line(),
        });
        self.record(size, id, start, seen, step.key.name(), &predicate);
        if let Some(ms) = step.hold_ms {
            self.unhold(&k, ms)?;
        }
        self.after(id, outcome, step.require)?;
        self.current = None;
        Ok(())
    }

    fn resize(&mut self, phase: &Phase, id: &str) -> R {
        let size = phase.size.name();
        let k = id.replace('/', "-");
        self.drain()?;
        self.check_chain(id)?;
        self.current = Some(id.to_owned());
        // r2 F2: the new size's frame is seen only after a clear parsed after the TIOCSWINSZ (ratatui's
        // clear_viewport); every clear parsed so far is before it.
        let predicate = Predicate::Frame {
            size: phase.size,
            line: self.draft.line().to_owned(),
            after_clear: Some(self.screen.clears()),
        };
        if let Some(ms) = phase.resize_hold_ms {
            self.hold(id, &k, ms)?;
        }
        let master = self.pty.as_ref().ok_or("pty")?.master()?;
        let start = parts::mono_ns();
        rustix::termios::tcsetwinsize(&*master, winsize(phase.size))?;
        self.mark_sent(&size, id);
        self.screen.resize(phase.size)?;
        let outcome = self.outcome(&size, id, "resize", start, &predicate)?;
        self.expect = Some(Expect {
            size: size.clone(),
            id: id.to_owned(),
            predicate: predicate.clone(),
            single_line: self.draft.single_line(),
        });
        self.record(&size, id, start, outcome.clone(), "resize", &predicate);
        if let Some(ms) = phase.resize_hold_ms {
            self.unhold(&k, ms)?;
        }
        self.after(id, outcome, false)?;
        self.current = None;
        Ok(())
    }

    /// Hang up the TUI, wait for it, stop the proxy: on every path. What was proven.
    fn finish(&mut self) -> Value {
        let mut out = serde_json::Map::new();
        // The reader ends within its poll tick; then the master's last descriptor closes: the slave hangs up.
        self.reader_stop.store(true, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.rx = None;
        if let Some(pty) = self.pty.as_mut() {
            // The last reference: dropping it closes the master.
            let closed = pty.master.take().map(Arc::try_unwrap).map(|m| m.is_ok());
            out.insert("master_closed".into(), json!(closed));
            pty.slave = None;
        }
        out.insert("hangup_mono_ns".into(), json!(parts::mono_ns()));
        if let Some(mut tui) = self.tui.take() {
            out.insert("tui".into(), end_child(&mut tui, 10));
        }
        if let Some(mut proxy) = self.proxy.take() {
            let pid = rustix::process::Pid::from_raw(i32::try_from(proxy.id()).unwrap_or(0));
            if let Some(pid) = pid
                && proxy.try_wait().ok().flatten().is_none()
            {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
            out.insert("proxy".into(), end_child(&mut proxy, 10));
        }
        Value::Object(out)
    }
}

/// Wait for a child of the driver for `seconds`, then SIGKILL it (its pid is the driver's own child) and reap it.
fn end_child(child: &mut Child, seconds: i64) -> Value {
    let end = parts::mono_ns() + seconds * SECOND;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                use std::os::unix::process::ExitStatusExt as _;
                return json!({"pid": child.id(), "exit": status.code(), "signal": status.signal(),
                              "ended_mono_ns": parts::mono_ns(), "killed": false});
            }
            Ok(None) if parts::mono_ns() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let status = child.wait().ok().and_then(|s| s.code());
                return json!({"pid": child.id(), "exit": status, "killed": true,
                              "ended_mono_ns": parts::mono_ns()});
            }
        }
    }
}

fn write_all(fd: &OwnedFd, mut bytes: &[u8]) -> R {
    while !bytes.is_empty() {
        match rustix::io::write(fd, bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::testing::{Tui, editor, ratatui_frame};

    fn size(text: &str) -> Size {
        Size::parse(text).unwrap()
    }

    fn raw(fd: &OwnedFd) {
        let mut t = rustix::termios::tcgetattr(fd).unwrap();
        t.make_raw();
        rustix::termios::tcsetattr(fd, rustix::termios::OptionalActions::Now, &t).unwrap();
    }

    fn int(v: &Value) -> i64 {
        v.as_i64().unwrap_or_else(|| panic!("not an integer: {v}"))
    }

    fn char_step(c: char) -> Step {
        Step::of(Key::Char(c))
    }

    /// The driver stopped with OBSERVATION_INVALID, else a failure naming `what`.
    fn assert_invalid(r: R, what: &str) {
        match r {
            Err(e) if matches!(e.downcast_ref::<Stop>(), Some(Stop::Invalid(_))) => {}
            other => panic!("{what}: {other:?}"),
        }
    }

    /// A driver on a real PTY (the slave raw, as the TUI sets it) whose screen shows the first frame. With
    /// `own_reader` the driver's reader thread reads the master; else the test hands the driver its chunks and their
    /// read times (`tx`) and reads the keys from the slave itself.
    struct H {
        d: Driver,
        slave: Option<OwnedFd>,
        tx: Option<mpsc::Sender<Chunk>>,
        dir: tempfile::TempDir,
    }

    impl H {
        fn new(first: &str, bound_ms: i64, own_reader: bool) -> H {
            let dir = tempfile::Builder::new()
                .prefix("t10s2bf-")
                .tempdir()
                .unwrap();
            let first = size(first);
            let term = Arc::new(AtomicBool::new(false));
            let mut d = Driver::new(
                dir.path().to_path_buf(),
                first,
                bound_ms * MS,
                100 * MS,
                term,
            )
            .unwrap();
            let mut pty = Pty::open(first).unwrap();
            let slave = pty.slave.take().unwrap();
            raw(&slave);
            d.pty = Some(pty);
            let tx = if own_reader {
                d.start_reader().unwrap();
                None
            } else {
                let (tx, rx) = mpsc::channel();
                d.rx = Some(rx);
                Some(tx)
            };
            d.screen.feed(&ratatui_frame(first, ""));
            d.expect = Some(Expect {
                size: first.name(),
                id: "first-screen".into(),
                predicate: Predicate::Frame {
                    size: first,
                    line: String::new(),
                    after_clear: None,
                },
                single_line: true,
            });
            H {
                d,
                slave: Some(slave),
                tx,
                dir,
            }
        }

        fn lines(&self, name: &str) -> Vec<Value> {
            std::fs::read_to_string(self.dir.path().join("samples").join(name))
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }

        fn samples(&self, size: &str) -> Vec<Value> {
            self.lines(&format!("tui_input-{size}.jsonl"))
        }

        fn frames(&self, size: &str) -> Vec<Value> {
            self.lines(&format!("tui_screen-{size}.jsonl"))
        }

        /// The fake TUI: each key it reads from the slave goes to `on_key` with the driver's channel.
        fn on_keys(
            &mut self,
            mut on_key: impl FnMut(u8, &mpsc::Sender<Chunk>) + Send + 'static,
        ) -> std::thread::JoinHandle<()> {
            let slave = self.slave.take().unwrap();
            let tx = self.tx.clone().unwrap();
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                while let Ok(n) = rustix::io::read(&slave, &mut buf) {
                    if n == 0 {
                        return;
                    }
                    for &b in &buf[..n] {
                        on_key(b, &tx);
                    }
                }
            })
        }

        /// The fake TUI on the slave with the driver's own reader: it draws the editor row after each key.
        fn echo(&mut self, at: Size) -> std::thread::JoinHandle<()> {
            let slave = self.slave.take().unwrap();
            std::thread::spawn(move || {
                let mut line = String::new();
                let mut buf = [0u8; 64];
                while let Ok(n) = rustix::io::read(&slave, &mut buf) {
                    if n == 0 {
                        return;
                    }
                    for &b in &buf[..n] {
                        match b {
                            0x7f => {
                                line.pop();
                            }
                            b' '..=b'~' => line.push(char::from(b)),
                            _ => {}
                        }
                    }
                    if write_all(&slave, &editor(at, &line)).is_err() {
                        return;
                    }
                }
            })
        }

        /// Stop the driver's reader and close the master: the fake's slave reads end.
        fn close(mut self, fake: std::thread::JoinHandle<()>) {
            self.d.reader_stop.store(true, Ordering::SeqCst);
            if let Some(r) = self.d.reader.take() {
                r.join().unwrap();
            }
            self.d.rx = None;
            self.d.pty = None;
            self.tx = None;
            fake.join().unwrap();
        }
    }

    /// The end of a size: a quiet screen, then the chain's final check (it confirms the pending samples).
    fn end_size(d: &mut Driver) -> R {
        d.drain()?;
        d.settled("end")?;
        d.check_chain("end")
    }

    /// O1 (R-100): the visible time is the stamp after the parse, not the read time: a parse delayed by D makes the
    /// sample D later (the read time stays as a diagnostic), and the screen record has the frame at that stamp.
    /// Kills N10 (a parse delay with the read time kept as the visible time).
    #[test]
    fn t10s2b_visible_is_stamped_after_the_parse_not_at_the_read() {
        let small = size("80x24");
        let mut h = H::new("80x24", 2000, true);
        let fake = h.echo(small);
        h.d.parse_delay = Duration::from_millis(120);
        h.d.key("80x24", &char_step('q'), "80x24/1").unwrap();
        let returned = parts::mono_ns();
        end_size(&mut h.d).unwrap();
        let samples = h.samples("80x24");
        assert_eq!(samples.len(), 1, "{samples:?}");
        let s = &samples[0];
        let (start, read, visible) = (
            int(&s["start_mono_ns"]),
            int(&s["read_mono_ns"]),
            int(&s["visible_mono_ns"]),
        );
        assert!(read >= start, "{s}");
        assert!(
            visible - read >= 120 * MS,
            "the visible time is not after the delayed parse: {s}"
        );
        assert!(visible - start >= 120 * MS, "{s}");
        assert!(visible <= returned, "{s}");
        assert_eq!(int(&s["latency_ns"]), visible - start);
        // R-114: the recorder names the start's reader, the timer.
        assert_eq!(s["start_reader"], h.d.timer, "{s}");
        assert!(
            h.frames("80x24")
                .iter()
                .any(|f| f["parsed_mono_ns"] == s["visible_mono_ns"]
                    && f["read_mono_ns"] == s["read_mono_ns"]
                    && f["input"] == "80x24/1"),
            "no screen record at the visible instant: {:?}",
            h.frames("80x24")
        );
        h.close(fake);
    }

    /// O1: the per-input deadline is checked against the stamp after the parse: a chunk read within the bound whose
    /// parse ends after it is late, not seen.
    #[test]
    fn t10s2b_the_deadline_is_checked_against_the_parse_stamp() {
        let small = size("80x24");
        let mut h = H::new("80x24", 100, true);
        let fake = h.echo(small);
        h.d.parse_delay = Duration::from_millis(250);
        h.d.key("80x24", &char_step('q'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        assert_eq!(h.d.sent["80x24"], ["80x24/1"]);
        assert!(h.d.seen.is_empty(), "{:?}", h.d.seen);
        assert!(h.samples("80x24").is_empty());
        assert_eq!(h.d.unseen.len(), 1, "{:?}", h.d.unseen);
        assert_eq!(h.d.unseen[0]["status"], "late", "{:?}", h.d.unseen);
        h.close(fake);
    }

    /// O1: the start is taken before the write: a write that takes 150 ms is inside the sample. Kills N06 (the start
    /// taken after the write returned).
    #[test]
    fn t10s2b_the_write_is_inside_the_sample() {
        let small = size("80x24");
        let mut h = H::new("80x24", 2000, true);
        let fake = h.echo(small);
        h.d.write_delay = Duration::from_millis(150);
        h.d.key("80x24", &char_step('w'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let s = &h.samples("80x24")[0];
        assert!(int(&s["latency_ns"]) >= 150 * MS, "{s}");
        h.close(fake);
    }

    /// O3 (R-102): after TIOCSWINSZ the model keeps its rows (no clear); the resize is seen at the chunk that
    /// completes the new size's frame (top bar, status line on the new bottom row, editor row, cursor), never at an
    /// earlier chunk that only starts it, and its visible time is that chunk's parse stamp. Kills N01 (500 ms added to
    /// the visible time) and N03 (the first chunk after the resize accepted).
    #[test]
    fn t10s2b_a_resize_sample_ends_at_the_completed_frame_of_the_new_size() {
        let (small, large) = (size("80x24"), size("180x40"));
        let mut h = H::new("80x24", 2000, false);
        let frame = ratatui_frame(large, "");
        // Cut inside the status line: the top bar, the editor row and a bottom row's first cells are drawn.
        let status = String::from_utf8_lossy(&frame).find(" build").unwrap();
        let cut = status + " build".len();
        let (done_tx, done_rx) = mpsc::channel();
        let pty = h.d.pty.as_ref().unwrap();
        let master = pty.master().unwrap();
        let tx = h.tx.clone().unwrap();
        let fake = std::thread::spawn(move || {
            // The resize reaches the fake as the master's new window size.
            while rustix::termios::tcgetwinsize(&*master).unwrap().ws_col != large.cols {
                std::thread::sleep(Duration::from_millis(1));
            }
            let first = parts::mono_ns();
            // r2 F2: ratatui clears the viewport (`CSI 2J`) before the new size's frame.
            tx.send(Chunk::Bytes(
                first,
                [&b"\x1b[2J"[..], &frame[..cut]].concat(),
            ))
            .unwrap();
            std::thread::sleep(Duration::from_millis(100));
            let second = parts::mono_ns();
            tx.send(Chunk::Bytes(second, frame[cut..].to_vec()))
                .unwrap();
            done_tx.send((first, second)).unwrap();
        });
        let phase = Phase {
            size: large,
            resize_hold_ms: None,
            steps: Vec::new(),
        };
        h.d.resize(&phase, "180x40/1").unwrap();
        let returned = parts::mono_ns();
        let (first, second) = done_rx.recv().unwrap();
        end_size(&mut h.d).unwrap();
        let s = &h.samples("180x40")[0];
        assert_eq!(s["input"], "resize");
        assert_eq!(
            int(&s["read_mono_ns"]),
            second,
            "seen at the chunk that started the frame ({first}): {s}"
        );
        assert!(int(&s["visible_mono_ns"]) >= second, "{s}");
        assert!(
            int(&s["visible_mono_ns"]) <= returned,
            "the visible time is after the resize returned: {s}"
        );
        assert!(
            h.frames("180x40")
                .iter()
                .any(|f| f["parsed_mono_ns"] == s["visible_mono_ns"]
                    && f["cursor"] == json!([38, 2])),
            "{:?}",
            h.frames("180x40")
        );
        let _ = small;
        fake.join().unwrap();
        h.close(std::thread::spawn(|| {}));
    }

    /// O2 (R-101): bytes read before the input's write never make it seen, even when a later chunk (an SGR) arrives
    /// after the write: the expected state was on screen before the input could have made it, OBSERVATION_INVALID.
    /// Kills N07 (the check of the read time against the start removed).
    #[test]
    fn t10s2b_bytes_read_before_the_write_never_make_an_input_seen() {
        let small = size("80x24");
        let mut h = H::new("80x24", 500, false);
        let fake = h.on_keys(move |key, tx| {
            if key == b'c' {
                // Read "before the write" (a stale chunk still queued), then an SGR read after it. The driver may
                // have stopped at the stale chunk and `close()` dropped its receiver before this late send (fix 2b,
                // Q4): a send that finds no receiver is no failure of the fake.
                tx.send(Chunk::Bytes(1, editor(small, "c"))).unwrap();
                let _ = tx.send(Chunk::Bytes(parts::mono_ns(), b"\x1b[0m".to_vec()));
            }
        });
        let r = h.d.key("80x24", &char_step('c'), "80x24/1");
        assert_invalid(r, "seen from bytes read before the write");
        assert_eq!(h.d.sent["80x24"], ["80x24/1"]);
        assert!(
            h.d.seen.is_empty() && h.d.pending.is_empty(),
            "{:?}",
            h.d.seen
        );
        assert_eq!(h.d.unseen[0]["status"], "premature", "{:?}", h.d.unseen);
        assert_eq!(
            h.d.invalid.as_ref().unwrap()["status"],
            "OBSERVATION_INVALID"
        );
        h.close(fake);
    }

    /// O2 (R-101): a page step whose expected top row is already on screen cannot prove an effect and is never sent;
    /// with a different top row, an incomplete CSI or the new row with the cursor still on it is not the frame: the
    /// step is seen at the chunk that returns the cursor to the editor.
    #[test]
    fn t10s2b_a_stale_top_row_and_an_incomplete_csi_are_not_an_effect() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        // r2 F1: the frame ends at `CSI ?25h` and the CUP.
        h.d.screen.feed(b"\x1b[2;1Hold\x1b[?25h\x1b[23;3H");
        let stale = Step::of(Key::PageUp {
            row: 1,
            top: "old".into(),
        });
        let r = h.d.key("80x24", &stale, "80x24/1");
        assert_invalid(
            r,
            "a page step whose top row is already on screen was taken",
        );
        assert!(!h.d.sent.contains_key("80x24"), "{:?}", h.d.sent);

        let mut h = H::new("80x24", 1000, false);
        h.d.screen.feed(b"\x1b[2;1Hold\x1b[?25h\x1b[23;3H");
        let (done_tx, done_rx) = mpsc::channel();
        let fake = h.on_keys(move |key, tx| {
            if key == b'~' {
                for part in [&b"\x1b[2"[..], b";1Hnew", b"\x1b[?25h\x1b[23;3H"] {
                    std::thread::sleep(Duration::from_millis(30));
                    let at = parts::mono_ns();
                    tx.send(Chunk::Bytes(at, part.to_vec())).unwrap();
                    done_tx.send(at).unwrap();
                }
            }
        });
        let page = Step::of(Key::PageUp {
            row: 1,
            top: "new".into(),
        });
        h.d.key("80x24", &page, "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let reads: Vec<i64> = done_rx.try_iter().collect();
        let s = &h.samples("80x24")[0];
        assert_eq!(int(&s["read_mono_ns"]), reads[2], "{s} {reads:?}");
        let _ = small;
        h.close(fake);
    }

    /// O2 (R-101): a key the TUI took twice, drawn in two chunks (the first shows the expected row, the second the
    /// doubled one), is retracted at the next input's check, and at the size's final check when it was the last.
    #[test]
    fn t10s2b_a_doubled_key_split_over_two_chunks_is_retracted() {
        let small = size("80x24");
        for at_end in [false, true] {
            let mut h = H::new("80x24", 1000, false);
            let (late_tx, late_rx) = mpsc::channel();
            let fake = h.on_keys(move |key, tx| {
                if key == b'c' {
                    tx.send(Chunk::Bytes(parts::mono_ns(), editor(small, "c")))
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                    tx.send(Chunk::Bytes(parts::mono_ns(), editor(small, "cc")))
                        .unwrap();
                    late_tx.send(()).unwrap();
                }
            });
            h.d.key("80x24", &char_step('c'), "80x24/1").unwrap();
            late_rx.recv().unwrap();
            let r = if at_end {
                end_size(&mut h.d)
            } else {
                h.d.key("80x24", &char_step('d'), "80x24/2")
            };
            assert_invalid(
                r,
                &format!(
                    "a doubled key kept (at the end: {at_end}): seen {:?}",
                    h.d.seen
                ),
            );
            assert_eq!(h.d.retracted.len(), 1, "{:?}", h.d.retracted);
            let r = &h.d.retracted[0];
            assert_eq!(r["id"], "80x24/1");
            assert_eq!(r["failed"]["expected"], "> c");
            assert_eq!(r["failed"]["shown"]["editor"], "> cc");
            assert!(h.d.seen.is_empty(), "{:?}", h.d.seen);
            assert!(h.samples("80x24").is_empty());
            assert_eq!(h.d.sent["80x24"], ["80x24/1"], "the next input is not sent");
            h.close(fake);
        }
    }

    /// O4 (R-107): settle tells the full quiet window (stable time: the last parse), the cap reached while output
    /// continued, and the reader's end apart.
    #[test]
    fn t10s2b_settle_tells_quiet_cap_and_eof_apart() {
        let mut h = H::new("80x24", 1000, false);
        // The test keeps a sender: the stream's end is no reader's end.
        let tx = h.tx.clone().unwrap();
        let stream = std::thread::spawn(move || {
            for i in 0..60 {
                if tx
                    .send(Chunk::Bytes(
                        parts::mono_ns(),
                        format!("\x1b[5;1H{i}").into_bytes(),
                    ))
                    .is_err()
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        // 100 ms quiet windows within 600 ms while a chunk comes every 20 ms: the cap.
        assert_eq!(h.d.settle(600 * MS).unwrap(), Settled::Cap);
        stream.join().unwrap();
        // The stream ended: quiet, stable at the last chunk's parse.
        let Settled::Quiet { stable_mono_ns } = h.d.settle(2 * SECOND).unwrap() else {
            panic!("not quiet");
        };
        assert_eq!(stable_mono_ns, h.d.last_parsed);
        assert!(stable_mono_ns <= parts::mono_ns() - 100 * MS);
        // The reader's end.
        let (tx, rx) = mpsc::channel();
        h.d.rx = Some(rx);
        tx.send(Chunk::End(parts::mono_ns())).unwrap();
        assert_eq!(h.d.settle(2 * SECOND).unwrap(), Settled::Eof);
        h.close(std::thread::spawn(|| {}));
    }

    /// O4 (R-107): a first screen that keeps changing past the cap has no stable time; the attach fails.
    #[test]
    fn t10s2b_a_first_screen_that_never_settles_has_no_stable_time() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        h.d.screen = Screen::new(small).unwrap();
        h.d.expect = None;
        let tx = h.tx.take().unwrap();
        let start = parts::mono_ns();
        h.d.attach.insert("start_mono_ns".into(), json!(start));
        let stream = std::thread::spawn(move || {
            let _ = tx.send(Chunk::Bytes(parts::mono_ns(), ratatui_frame(small, "")));
            for i in 0..400 {
                if tx
                    .send(Chunk::Bytes(
                        parts::mono_ns(),
                        format!("\x1b[5;1H{i}\x1b[23;3H").into_bytes(),
                    ))
                    .is_err()
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        match h.d.first_screen(small, 10) {
            Err(e) => assert_eq!(e.to_string(), "the first screen did not settle within 5 s"),
            Ok(()) => panic!("a stable time was published: {:?}", h.d.attach),
        }
        assert!(h.d.attach.contains_key("first_screen_mono_ns"));
        assert!(
            !h.d.attach.contains_key("stable_mono_ns"),
            "{:?}",
            h.d.attach
        );
        assert_eq!(h.d.attach["settled"], "cap");
        h.d.rx = None;
        stream.join().unwrap();
        h.close(std::thread::spawn(|| {}));
    }

    /// R-108: an input is sent as soon as its write succeeded: a signal after the TUI received it leaves it sent and
    /// interrupted.
    #[test]
    fn t10s2b_an_input_is_sent_when_its_write_succeeded() {
        let mut h = H::new("80x24", 2000, false);
        let term = Arc::clone(&h.d.term);
        let fake = h.on_keys(move |key, _| {
            if key == b'u' {
                term.store(true, Ordering::SeqCst);
            }
        });
        let err = h.d.key("80x24", &char_step('u'), "80x24/1").unwrap_err();
        assert!(
            matches!(err.downcast_ref::<Stop>(), Some(Stop::Signal)),
            "{err}"
        );
        assert_eq!(
            h.d.sent.get("80x24").map(Vec::as_slice),
            Some(&["80x24/1".to_owned()][..]),
            "the written input is not sent"
        );
        assert_eq!(h.d.interrupted.len(), 1, "{:?}", h.d.interrupted);
        assert_eq!(h.d.interrupted[0]["id"], "80x24/1");
        h.close(fake);
    }

    /// The submitted drafts of a plan: each Enter's draft, per size.
    fn submits(plan: &[Phase]) -> Vec<(String, String)> {
        let mut draft = Draft::default();
        let mut out = Vec::new();
        for phase in plan {
            assert_eq!(
                draft,
                Draft::default(),
                "{} starts with a draft",
                phase.size.name()
            );
            for step in &phase.steps {
                if step.key == Key::Enter {
                    out.push((phase.size.name(), draft.text()));
                }
                draft.apply(&step.key);
            }
        }
        out
    }

    /// O5 (R-103): the default plan is whole edit units; every size starts with an empty draft and has at least its
    /// count of inputs; each Enter submits exactly one unique `m4in:<k>`. Kills N08 (every draft `m4in:1`).
    #[test]
    fn t10s2b_default_plan_submits_each_unique_draft_once() {
        let sizes = [size("80x24"), size("180x40")];
        for count in [20, 1000] {
            let plan = default_plan(&sizes, count, true);
            validate_plan(&plan).unwrap();
            for (n, phase) in plan.iter().enumerate() {
                assert!(usize::from(n > 0) + phase.steps.len() >= count);
            }
            let sent = submits(&plan);
            let mut seen = std::collections::BTreeSet::new();
            for (k, (size, draft)) in sent.iter().enumerate() {
                assert_eq!(*draft, format!("m4in:{}", k + 1), "{size}: submit {k}");
                assert!(seen.insert(draft.clone()), "{size}: {draft} twice");
            }
            assert!(
                sent.iter().any(|(s, _)| s == "80x24") && sent.iter().any(|(s, _)| s == "180x40")
            );
        }
    }

    /// O5, O2 (R-113): a plan is printable ASCII, every input changes the screen, a Ctrl+J is followed by the
    /// Backspace that rejoins it, a size other than the last ends with an empty draft.
    #[test]
    fn t10s2b_plans_are_ascii_and_every_input_changes_the_screen() {
        let plan = |steps: Value| {
            parse_plan(&json!([{"size": "80x24", "steps": steps}, {"size": "180x40", "steps": []}]))
                .unwrap()
        };
        let char_ = |t: &str| json!({"key": "char", "text": t});
        let key = |k: &str| json!({"key": k});
        let page = |t: &str| json!({"key": "page_up", "row": 1, "top": t});
        for (why, steps) in [
            (
                "not printable ASCII",
                json!([char_("中"), key("backspace")]),
            ),
            ("leaves the editor row", json!([key("backspace")])),
            (
                "leaves the editor row",
                json!([key("ctrl_j"), key("backspace")]),
            ),
            (
                "followed by the Backspace",
                json!([char_("a"), key("ctrl_j"), char_("x")]),
            ),
            ("shows what the screen shows", json!([page("t"), page("t")])),
            ("ends with a draft", json!([char_("a")])),
        ] {
            match validate_plan(&plan(steps.clone())) {
                Err(e) => assert!(e.to_string().contains(why), "{steps}: {e}"),
                Ok(()) => panic!("{steps}: accepted ({why})"),
            }
        }
        validate_plan(&plan(json!([
            char_("a"),
            key("ctrl_j"),
            key("backspace"),
            key("backspace"),
            page("t"),
            page("u")
        ])))
        .unwrap();
    }

    #[test]
    fn t10s2_draft_follows_the_editor_keys() {
        let mut d = Draft::default();
        for key in [Key::Char('a'), Key::Char('b'), Key::CtrlJ, Key::Char('x')] {
            d.apply(&key);
        }
        assert_eq!(d.line(), "x");
        d.apply(&Key::Backspace);
        assert_eq!(d.line(), "");
        d.apply(&Key::Backspace);
        assert_eq!(d.line(), "ab");
        d.apply(&Key::Enter);
        assert_eq!(d, Draft::default());
    }

    /// The default plan's units leave the draft empty. O5 changed the unit (`m4in:<u>`, Ctrl+J, the rejoining
    /// Backspace, the erase or Enter) and the split (whole units per size, so a size has at least its count).
    #[test]
    fn t10s2_default_plan_units_leave_the_draft_empty() {
        let sizes = [
            Size::parse("80x24").unwrap(),
            Size::parse("180x40").unwrap(),
        ];
        let plan = default_plan(&sizes, 32, false);
        assert_eq!(plan.len(), 2);
        let mut d = Draft::default();
        let unit = "m4in:1".len() + 2 + "m4in:1".len();
        for step in &plan[0].steps[..unit] {
            d.apply(&step.key);
        }
        assert_eq!(d, Draft::default());
        assert!(plan[0].steps.len() >= 32 && plan[1].steps.len() >= 31);
        let submits = default_plan(&sizes, 11, true);
        assert_eq!(submits[0].steps["m4in:1".len() + 2].key, Key::Enter);
    }

    /// DC-T10S2B-OBS r2 F1 (R-300): an input is seen at the chunk that ends its frame (`CSI ?25h` and the CUP after
    /// it), not at the chunk after whose parse the cursor merely reached the target: ratatui's `a` delta cut right
    /// after the key's cell (the editor row shows `> a`, the cursor after it, the status bar not yet redrawn). Kills
    /// the mutant that evaluates the predicate after every chunk.
    #[test]
    fn t10s2b_fix2_an_input_is_seen_at_the_chunk_that_ends_its_frame() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        let mut tui = Tui::new(small);
        h.d.screen = Screen::new(small).unwrap();
        h.d.screen.feed(&tui.draw("", "", 1, None));
        let delta = tui.draw("", "a", 2, None);
        let cell = b"\x1b[23;3Ha";
        let cut = delta.windows(cell.len()).position(|w| w == cell).unwrap() + cell.len();
        assert!(
            cut + 6 < delta.len(),
            "{:?}",
            String::from_utf8_lossy(&delta)
        );
        let (reads_tx, reads_rx) = mpsc::channel();
        let fake = h.on_keys(move |key, tx| {
            if key == b'a' {
                for part in [&delta[..cut], &delta[cut..]] {
                    let at = parts::mono_ns();
                    tx.send(Chunk::Bytes(at, part.to_vec())).unwrap();
                    reads_tx.send(at).unwrap();
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
        });
        h.d.key("80x24", &char_step('a'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let reads: Vec<i64> = reads_rx.try_iter().collect();
        let s = &h.samples("80x24")[0];
        assert_eq!(
            int(&s["read_mono_ns"]),
            reads[1],
            "seen inside the frame (its first chunk read at {}): {s}",
            reads[0]
        );
        assert!(s["frame_index"].is_u64(), "{s}");
        h.close(fake);
    }

    /// F1, R-306: a retraction records the retracted sample's own expected line untrimmed and its cursor, the state it
    /// was first seen in (rows, cursor, frame index) and the state that retracted it: `ab ` seen with the cursor
    /// after the space, then a late frame shows `ab` (the space gone) before the next input.
    #[test]
    fn t10s2b_fix2_a_retraction_keeps_the_expected_line_cursor_and_both_states() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        let mut tui = Tui::new(small);
        h.d.screen = Screen::new(small).unwrap();
        h.d.screen.feed(&tui.draw("", "", 1, None));
        let (late_tx, late_rx) = mpsc::channel();
        let mut line = String::new();
        let mut events = 1;
        let fake = h.on_keys(move |key, tx| {
            line.push(char::from(key));
            events += 1;
            tx.send(Chunk::Bytes(
                parts::mono_ns(),
                tui.draw("", &line, events, None),
            ))
            .unwrap();
            if key == b' ' {
                std::thread::sleep(Duration::from_millis(50));
                events += 1;
                tx.send(Chunk::Bytes(
                    parts::mono_ns(),
                    tui.draw("", "ab", events, None),
                ))
                .unwrap();
                late_tx.send(()).unwrap();
            }
        });
        for (k, c) in ['a', 'b', ' '].into_iter().enumerate() {
            h.d.key("80x24", &char_step(c), &format!("80x24/{}", k + 1))
                .unwrap();
        }
        late_rx.recv().unwrap();
        assert_invalid(
            h.d.key("80x24", &char_step('c'), "80x24/4"),
            "the space's sample was kept",
        );
        assert_eq!(h.d.retracted.len(), 1, "{:?}", h.d.retracted);
        let r = &h.d.retracted[0];
        assert_eq!(r["id"], "80x24/3");
        assert_eq!(r["expected_line"], "ab ", "{r}");
        assert_eq!(r["expected_cursor"], json!([22, 5]), "{r}");
        let first = &r["first_seen"];
        assert_eq!(first["cursor"], json!([22, 5]), "{r}");
        assert_eq!(first["rows"][22], "> ab", "{r}");
        let retracted = &r["retracted_state"];
        assert_eq!(retracted["cursor"], json!([22, 4]), "{r}");
        assert_eq!(retracted["rows"].as_array().map(Vec::len), Some(24), "{r}");
        assert!(
            int(&retracted["frame_index"]) > int(&first["frame_index"]),
            "{r}"
        );
        h.close(fake);
    }

    /// F2 (R-305): a resize to the current size is rejected when the plan is built (ratatui redraws nothing for it);
    /// a width-only resize is seen only at the first frame end after the clear that follows the TIOCSWINSZ
    /// (clear_viewport's `CSI 2J`), never on the old layout plus an SGR (the reviewer's case) or plus a cursor placement
    /// (a frame end before the clear).
    #[test]
    fn t10s2b_fix2_a_resize_is_seen_only_at_a_frame_after_its_clear() {
        for sizes in [
            json!([{"size": "80x24", "steps": []}, {"size": "80x24", "steps": []}]),
            json!([{"size": "80x24", "steps": []}, {"size": "180x40", "steps": []},
                   {"size": "180x40", "steps": []}]),
        ] {
            match validate_plan(&parse_plan(&sizes).unwrap()) {
                Err(e) => assert!(e.to_string().contains("the current size"), "{e}"),
                Ok(()) => panic!("a resize to the current size was accepted: {sizes}"),
            }
        }
        let wide = size("180x24");
        let phase = Phase {
            size: wide,
            resize_hold_ms: None,
            steps: Vec::new(),
        };
        // (why, chunks after the resize, the chunk it is seen at)
        let sgr = b"\x1b[0m".to_vec();
        let cursor = b"\x1b[?25h\x1b[23;3H".to_vec();
        let cleared = [&b"\x1b[2J"[..], &ratatui_frame(wide, "")].concat();
        for (why, chunks, seen_at) in [
            ("the old layout plus an SGR", vec![sgr.clone()], None),
            // A frame end of the new size without the clear: the old layout still on screen.
            ("the old layout and a cursor placement", vec![cursor], None),
            (
                "an SGR, then the clear and the new size's frame",
                vec![sgr, cleared],
                Some(2),
            ),
        ] {
            let mut h = H::new("80x24", 300, false);
            let master = h.d.pty.as_ref().unwrap().master().unwrap();
            let tx = h.tx.clone().unwrap();
            let (reads_tx, reads_rx) = mpsc::channel();
            let fake = std::thread::spawn(move || {
                while rustix::termios::tcgetwinsize(&*master).unwrap().ws_col != wide.cols {
                    std::thread::sleep(Duration::from_millis(1));
                }
                for c in chunks {
                    let at = parts::mono_ns();
                    tx.send(Chunk::Bytes(at, c)).unwrap();
                    reads_tx.send(at).unwrap();
                    std::thread::sleep(Duration::from_millis(30));
                }
            });
            let r = h.d.resize(&phase, "180x24/1");
            fake.join().unwrap();
            let reads: Vec<i64> = reads_rx.try_iter().collect();
            match seen_at {
                None => {
                    assert_invalid(r, why);
                    assert!(
                        h.d.seen.is_empty() && h.d.pending.is_empty(),
                        "{why}: {:?}",
                        h.d.pending
                    );
                }
                Some(n) => {
                    r.unwrap();
                    end_size(&mut h.d).unwrap();
                    let s = &h.samples("180x24")[0];
                    assert_eq!(int(&s["read_mono_ns"]), reads[n - 1], "{why}: {s}");
                }
            }
            h.close(std::thread::spawn(|| {}));
        }
    }

    /// R-311: the TUI's end (the reader's EOF) when the driver settles after an input is OBSERVATION_INVALID, never an
    /// error beside a valid observation; the settle's outcome is in the driver's log.
    #[test]
    fn t10s2b_fix2_an_eof_at_an_inputs_end_is_observation_invalid() {
        let mut h = H::new("80x24", 200, false);
        let fake = h.on_keys(move |key, tx| {
            if key == b'q' {
                tx.send(Chunk::End(parts::mono_ns())).unwrap();
            }
        });
        let r = h.d.key("80x24", &char_step('q'), "80x24/1");
        assert_invalid(r, "the TUI's end after an input");
        assert_eq!(
            h.d.invalid.as_ref().unwrap()["status"],
            "OBSERVATION_INVALID"
        );
        assert!(
            h.d.log
                .iter()
                .any(|l| l["settle"] == "80x24/1" && l["outcome"] == "eof"),
            "{:?}",
            h.d.log
        );
        h.close(fake);
    }

    /// R-310 (O9 additive): the screen record keeps `mono_ns` with its round-1 meaning, the chunk's read time, beside
    /// the read and parse stamps.
    #[test]
    fn t10s2b_fix2_the_screen_record_keeps_mono_ns_as_the_read_time() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        h.d.feed(12_345, &editor(small, "z")).unwrap();
        let frames = h.frames("80x24");
        let last = frames.last().unwrap();
        assert_eq!(last["mono_ns"], 12_345, "{last}");
        assert_eq!(last["read_mono_ns"], 12_345, "{last}");
        h.close(std::thread::spawn(|| {}));
    }

    /// DC-T10S2B-OBS r3 F3 (R-413, LEAD-S2B-301; the reviewer's split.log case): the frame end arrives in a later
    /// chunk than the frame's last screen change (`q` and the cursor after it in one read, the frame's final CUP
    /// alone in the next, which changes neither the rows nor the cursor). The screen record of the visible instant
    /// still exists: the chunk that ends the frame is recorded with its read and parse stamps and its frame end.
    #[test]
    fn t10s2b_fix3_a_frame_end_alone_in_its_chunk_has_its_screen_record() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        let mut tui = Tui::new(small);
        h.d.screen = Screen::new(small).unwrap();
        h.d.feed(1_000, &tui.draw("", "", 1, None)).unwrap();
        let delta = tui.draw("", "q", 1, None);
        let cut = delta.iter().rposition(|&b| b == 0x1b).unwrap();
        assert_eq!(
            &delta[cut..],
            b"\x1b[23;4H",
            "{:?}",
            String::from_utf8_lossy(&delta)
        );
        h.d.current = Some("80x24/1".into());
        let (_, first) = h.d.feed(2_000, &delta[..cut]).unwrap();
        assert!(first.is_empty(), "{first:?}");
        let (parsed, frames) = h.d.feed(3_000, &delta[cut..]).unwrap();
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert!(Predicate::Editor("q".into()).holds_at(&frames[0]));
        let rows = h.frames("80x24");
        assert!(
            rows.iter().any(|r| r["read_mono_ns"] == 3_000
                && r["parsed_mono_ns"] == parsed
                && r["input"] == "80x24/1"
                && r["cursor"] == json!([22, 3])
                && r["frame_ends"] == json!([frames[0].index])),
            "no screen record at the visible instant: {rows:?}"
        );
        h.close(std::thread::spawn(|| {}));
    }
}

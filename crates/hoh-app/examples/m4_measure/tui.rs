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
//! 3. Waits for the first frame (top bar, empty editor, status line at the first size), then for a quiet screen
//!    (`stable_mono_ns`); writes `D/tui.json` (identity, unit, the slave's rdev, the master's foreground group) and
//!    waits for `D/tui-registered.json`, the orchestrator's readback and guardian registration of the TUI's scope and
//!    process.
//! 4. Inputs, closed loop: before each, every chunk read so far is applied; `start_mono_ns` is taken just before the
//!    `write()` (or the TIOCSWINSZ); `visible_mono_ns` is the read time of the first chunk, read at or after the start,
//!    after which the screen satisfies the input's predicate ([`crate::screen::Predicate`]: the editor row EQUALS the
//!    expected draft, or the first frame of the new size). The next input goes only after that or after the per-input
//!    bound; an input not seen within its bound is `sent`, not `seen`, never resent: the driver waits for a quiet screen
//!    and takes the editor's line from it.
//! 5. Ends by hanging up (the master closed: the TUI's terminal is gone), waits for its child, stops the proxy (SIGTERM,
//!    its starter's child), writes `D/result.json`. On SIGTERM, SIGINT or SIGHUP, on a failed required predicate and on
//!    any error the same teardown runs before the exit (143 on a signal, 1 on a failure).
//!
//! Records: `D/samples/tui_input-<size>.jsonl` (judge.terminal_p95's sample: kind `input`, size, id `<size>/<k>`,
//! start/visible/latency, clock `outer_pty`, timer), `D/samples/tui_screen-<size>.jsonl` (each frame the screen model
//! changed to: read time, sha256 of the rows, cursor) and `D/result.json` (sent, seen and unseen ids per size, the
//! clocks `{boot_id, time_ns}` of the driver and the proxy, DC-T10S2A-CLOCKS, the attach instants, the TUI's exit).
//!
//! Plans: without `--plan`, per size `--inputs N` editor keys in units `m4in:<u>` typed, Ctrl+J, `x`, Backspace twice,
//! then the word erased by Backspace (or submitted by Enter with `--submits`: unique drafts); the second size starts
//! with its resize. A `--plan` file (component tests) names the steps: `[{"size": "80x24", "resize_hold_ms": null,
//! "steps": [{"key": "char", "text": "a", "hold_ms": 800, "double": false, "require": false}, ...]}, ...]`. `hold_ms`
//! makes the driver ask the test, before the input, to suspend the slave's output (D/hold-<k>.json, then
//! D/hold-<k>.on) and wait after the outcome for its resumption (D/hold-<k>.off); `double` sends the key's bytes twice
//! in one write while the model takes it once; `require` fails the driver when the input is not seen.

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
use crate::screen::{Predicate, Screen, Size, editor_text};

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
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Signal => write!(f, "signal"),
            Stop::Required(id) => write!(f, "required input {id} not seen"),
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
            },
            _ => Predicate::Editor(expected.line().to_owned()),
        }
    }

    /// The text a sample records as expected.
    pub fn expected_text(&self, expected: &Draft) -> String {
        match self {
            Key::PageUp { row, top } | Key::PageDown { row, top } => format!("row {row}: {top}"),
            _ => editor_text(expected.line()),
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

/// The default plan: per size, `count` editor keys in units that leave the draft empty again.
pub fn default_plan(sizes: &[Size], count: usize, submits: bool) -> Vec<Phase> {
    let mut unit = 0;
    sizes
        .iter()
        .map(|&size| {
            let mut steps = Vec::new();
            while steps.len() < count {
                unit += 1;
                let word = format!("m4in:{unit}");
                steps.extend(word.chars().map(|c| Step::of(Key::Char(c))));
                steps.extend(
                    [Key::CtrlJ, Key::Char('x'), Key::Backspace, Key::Backspace].map(Step::of),
                );
                if submits {
                    steps.push(Step::of(Key::Enter));
                } else {
                    steps.extend(word.chars().map(|_| Step::of(Key::Backspace)));
                }
            }
            steps.truncate(count);
            Phase {
                size,
                resize_hold_ms: None,
                steps,
            }
        })
        .collect()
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
    /// After an unseen input: the line the screen shows replaces the cursor's line.
    pub fn resync(&mut self, line: String) {
        *self.last_mut() = line;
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
            // EIO: every slave descriptor is closed (the TUI ended and the driver closed its own).
            Err(_) => break,
        }
    }
    let _ = tx.send(Chunk::End(parts::mono_ns()));
}

/// One input's outcome.
enum Outcome {
    Seen(i64),
    Unseen,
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
    current: Option<String>,
    tui: Option<Child>,
    tui_identity: Option<Value>,
    proxy: Option<Child>,
    proxy_ready: Option<Value>,
    draft: Draft,
    bound_ns: i64,
    settle_ns: i64,
    sent: BTreeMap<String, Vec<String>>,
    seen: BTreeMap<String, Vec<String>>,
    unseen: Vec<Value>,
    attach: serde_json::Map<String, Value>,
    log: Vec<Value>,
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
    let samples = dir.join("samples");
    std::fs::create_dir_all(&samples)?;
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
    let first = phases.first().ok_or("an empty plan")?.size;
    let mut d = Driver {
        dir: dir.clone(),
        samples,
        term: Arc::clone(&term),
        timer: identity(std::process::id())?,
        pty: None,
        screen: Screen::new(first)?,
        rx: None,
        reader_stop: Arc::new(AtomicBool::new(false)),
        reader: None,
        ended_at: None,
        last_hash: String::new(),
        current: None,
        tui: None,
        tui_identity: None,
        proxy: None,
        proxy_ready: None,
        draft: Draft::default(),
        bound_ns: opts.num_or::<i64>("bound-ms", 2000)? * MS,
        settle_ns: opts.num_or::<i64>("settle-ms", 300)? * MS,
        sent: BTreeMap::new(),
        seen: BTreeMap::new(),
        unseen: Vec::new(),
        attach: serde_json::Map::new(),
        log: Vec::new(),
    };
    let body = d.body(&opts, &phases);
    let (ended_by, code) = match &body {
        Ok(()) => ("done".to_owned(), 0),
        Err(e) => match e.downcast_ref::<Stop>() {
            Some(Stop::Signal) => ("signal".to_owned(), 143),
            Some(stop @ Stop::Required(_)) => (format!("predicate: {stop}"), 1),
            None => (format!("error: {e}"), 1),
        },
    };
    let teardown = d.finish();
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
        "final_editor": d.screen.editor_row(),
        "teardown": teardown,
        "log": d.log,
    });
    write_json(&dir.join("result.json"), &result)?;
    Ok(code)
}

impl Driver {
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
        let first_screen_s: i64 = opts.num_or("first-screen-s", 60)?;
        let start = self.attach_i64("start_mono_ns")?;
        let frame = Predicate::Frame {
            size: first,
            line: String::new(),
        };
        match self.wait(&frame, start, start + first_screen_s * SECOND)? {
            Outcome::Seen(at) => {
                self.attach.insert("first_screen_mono_ns".into(), json!(at));
            }
            Outcome::Unseen => return Err("the TUI drew no first screen".into()),
        }
        let stable = self.settle(5 * SECOND)?;
        self.attach.insert("stable_mono_ns".into(), json!(stable));
        self.publish_tui(opts)?;
        wait_file(
            &self.dir.join("tui-registered.json"),
            Duration::from_secs(60),
            &self.term,
        )?;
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

    fn start_tui(&mut self, opts: &Opts, project: &Path) -> R {
        let pty = self.pty.as_ref().ok_or("pty")?;
        let slave = pty.slave.as_ref().ok_or("slave")?;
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
            .stderr(Stdio::from(slave.try_clone()?));
        let (tx, rx) = mpsc::channel();
        let master = pty.master()?;
        let stop = Arc::clone(&self.reader_stop);
        self.reader = Some(std::thread::spawn(move || reader(master, stop, tx)));
        self.rx = Some(rx);
        let start = parts::mono_ns();
        let child = c.spawn()?;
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

    /// Apply one chunk to the screen; record the frame when the screen changed.
    fn feed(&mut self, at: i64, bytes: &[u8]) -> R {
        self.screen.feed(bytes);
        let hash = self.screen.hash();
        if hash != self.last_hash {
            let (row, col) = self.screen.cursor();
            let size = self.screen.size().name();
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.samples.join(format!("tui_screen-{size}.jsonl")))?;
            writeln!(
                file,
                "{}",
                json!({"size": size, "mono_ns": at, "hash": hash, "cursor": [row, col], "input": self.current})
            )?;
            self.last_hash = hash;
        }
        Ok(())
    }

    /// Receive one chunk until `deadline`; None on the deadline or a raised term flag (checked every 50 ms).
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

    /// Wait for the first chunk read at or after `start` after which `predicate` holds, until `deadline`.
    fn wait(&mut self, predicate: &Predicate, start: i64, deadline: i64) -> R<Outcome> {
        while let Some((at, bytes)) = self.next(deadline)? {
            self.feed(at, &bytes)?;
            if at >= start && predicate.holds(&self.screen) {
                return Ok(Outcome::Seen(at));
            }
        }
        Ok(Outcome::Unseen)
    }

    /// Wait until no chunk arrived for the settle time (at most `limit`); the read time of the last chunk applied.
    fn settle(&mut self, limit: i64) -> R<i64> {
        let end = parts::mono_ns() + limit;
        let mut last = parts::mono_ns();
        loop {
            let quiet_until = (parts::mono_ns() + self.settle_ns).min(end);
            match self.next(quiet_until)? {
                Some((at, bytes)) => {
                    self.feed(at, &bytes)?;
                    last = at;
                }
                None => return Ok(last),
            }
            if parts::mono_ns() >= end {
                return Ok(last);
            }
        }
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

    fn sample(
        &mut self,
        size: &str,
        id: &str,
        start: i64,
        outcome: &Outcome,
        what: &str,
        expected: &str,
    ) -> R {
        self.sent
            .entry(size.to_owned())
            .or_default()
            .push(id.to_owned());
        match *outcome {
            Outcome::Seen(visible) => {
                self.seen
                    .entry(size.to_owned())
                    .or_default()
                    .push(id.to_owned());
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.samples.join(format!("tui_input-{size}.jsonl")))?;
                writeln!(
                    file,
                    "{}",
                    json!({"kind": "input", "size": size, "id": id, "start_mono_ns": start,
                           "visible_mono_ns": visible, "latency_ns": visible - start, "clock": OUTER_CLOCK,
                           "timer": self.timer, "input": what, "expected": expected})
                )?;
            }
            Outcome::Unseen => {
                self.unseen.push(json!({"size": size, "id": id, "input": what, "start_mono_ns": start,
                                        "expected": expected, "screen_editor": self.screen.editor_row()}));
            }
        }
        Ok(())
    }

    fn key(&mut self, size: &str, step: &Step, id: &str) -> R {
        let k = id.replace('/', "-");
        self.drain()?;
        self.current = Some(id.to_owned());
        let mut expected = self.draft.clone();
        expected.apply(&step.key);
        let predicate = step.key.predicate(&expected);
        if let Some(ms) = step.hold_ms {
            self.hold(id, &k, ms)?;
        }
        let mut bytes = step.key.bytes();
        if step.double {
            bytes.extend(step.key.bytes());
        }
        let master = self.pty.as_ref().ok_or("pty")?.master()?;
        let start = parts::mono_ns();
        write_all(&master, &bytes)?;
        let outcome = self.wait(&predicate, start, start + self.bound_ns)?;
        if let Some(ms) = step.hold_ms {
            self.unhold(&k, ms)?;
        }
        self.sample(
            size,
            id,
            start,
            &outcome,
            step.key.name(),
            &step.key.expected_text(&expected),
        )?;
        match outcome {
            Outcome::Seen(_) => self.draft = expected,
            Outcome::Unseen => {
                // Never resent: wait for a quiet screen and take the cursor's line from it.
                self.settle(5 * SECOND)?;
                self.draft = expected;
                if let Some(line) = self.screen.editor_line() {
                    self.draft.resync(line);
                }
                if step.require {
                    return Err(Stop::Required(id.to_owned()).into());
                }
            }
        }
        self.current = None;
        Ok(())
    }

    fn resize(&mut self, phase: &Phase, id: &str) -> R {
        let size = phase.size.name();
        let k = id.replace('/', "-");
        self.drain()?;
        self.current = Some(id.to_owned());
        let predicate = Predicate::Frame {
            size: phase.size,
            line: self.draft.line().to_owned(),
        };
        if let Some(ms) = phase.resize_hold_ms {
            self.hold(id, &k, ms)?;
        }
        let master = self.pty.as_ref().ok_or("pty")?.master()?;
        let start = parts::mono_ns();
        rustix::termios::tcsetwinsize(&*master, winsize(phase.size))?;
        self.screen.resize(phase.size)?;
        let outcome = self.wait(&predicate, start, start + self.bound_ns)?;
        if let Some(ms) = phase.resize_hold_ms {
            self.unhold(&k, ms)?;
        }
        self.sample(
            &size,
            id,
            start,
            &outcome,
            "resize",
            &format!("frame {size}"),
        )?;
        if matches!(outcome, Outcome::Unseen) {
            self.settle(5 * SECOND)?;
        }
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

    #[test]
    fn t10s2_default_plan_units_leave_the_draft_empty() {
        let sizes = [
            Size::parse("80x24").unwrap(),
            Size::parse("180x40").unwrap(),
        ];
        let plan = default_plan(&sizes, 32, false);
        assert_eq!(plan.len(), 2);
        let mut d = Draft::default();
        let unit = "m4in:1".len() + 4 + "m4in:1".len();
        for step in &plan[0].steps[..unit] {
            d.apply(&step.key);
        }
        assert_eq!(d, Draft::default());
        assert!(plan.iter().all(|p| p.steps.len() == 32));
        let submits = default_plan(&sizes, 11, true);
        assert_eq!(submits[0].steps[10].key, Key::Enter);
    }
}

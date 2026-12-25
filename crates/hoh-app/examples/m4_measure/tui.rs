//! `m4_measure tui`: the release TUI driver (M4-T10 S2-B; plan §4 P1; docs/adr/ADR-042.md decision 1, the TUI row).
//!
//! The driver runs in its literal scope like the SSE driver (launcher service + `hoh-m4-driver-<exec>-<path>-run.scope`,
//! taskset 0-3, read back and registered by `scripts/product/m4measure/tui_path.py`). It owns the PTY master and is
//! the outer terminal: its CLOCK_MONOTONIC ([`parts::mono_ns`]) is every line's clock, its own (pid, start_time) the
//! timer, the TUI's (pid, start_time) the renderer.
//!
//! 1. Learns the measured host's token into memory (r6 B3: from `<project>/.hoh/host.json`, the file its client reads
//!    it from; a short or unprintable one is refused), writes the plan it will read to `D/driver-plan.json` (B9), opens
//!    a PTY (master: RDWR|NOCTTY|CLOEXEC; the slave opened NOCTTY) at the first size, starts the counting proxy
//!    ([`crate::proxy`]) on the project's host socket and writes `D/ready.json`; waits for `D/release`.
//! 2. Starts the TUI: `setsid --ctty --wait systemd-run --user --scope --unit=<tui unit> --slice=<slice> <envelope> --
//!    taskset -c 0-3 <hoh> attach <run>`, the slave as its stdin, stdout and stderr. The driver is not a session leader,
//!    so `setsid` does not fork: it makes the child a session leader and takes the slave (its fd 0) as its controlling
//!    terminal (TIOCSCTTY), then `systemd-run` moves itself into the new literal scope and becomes `taskset`, then
//!    `hoh`: one pid from the spawn on, the driver's child. The `attach` line is written just before the spawn, the
//!    `child` line (its pid) after it.
//! 3. Waits for the first frame (top bar, empty editor, status line at the first size, the cursor after the prompt),
//!    then for a quiet screen (the attach's `settle`, only when the full quiet window was observed: DC-T10S2B-OBS O4);
//!    writes `D/tui.json` (identity, unit, the slave's rdev, the master's foreground group) with its `tui` line and
//!    waits for `D/tui-registered.json`, the orchestrator's readback and guardian registration of the TUI's scope and
//!    process (`tui_path.registration`, R-509), whose object is logged whole as the `registered` line.
//! 4. Inputs, closed loop (DC-T10S2B-OBS O1, O2): before each, every chunk read so far is applied and the screen must
//!    show the previous input's expected post-state (the chain precondition, a `check` line). An input's `input` line
//!    is written just before the `write()` (or the TIOCSWINSZ): its mono_ns is the start. Each chunk the parser
//!    consumed is an `out` line (written after the parse by the code that ran it, with the chunk's read time and the
//!    cumulative byte offset), followed by a `frame` line per frame end it held ([`crate::screen::Frame`], r2 F1:
//!    ratatui's `CSI ?25h` and the CUP after it, or `CSI ?25l`), each the pending input's (else the phase's). The
//!    first frame at which the screen satisfies the input's predicate ([`crate::screen::Predicate`]: the expected
//!    editor row with the cursor where the TUI leaves it, the transcript's expected top row, or the whole frame of
//!    the new size after a clear that followed the TIOCSWINSZ, r2 F2) gets an `outcome` line (seen, late, premature);
//!    an input not seen within its bound a `timeout` line, never resent: the driver waits for a quiet screen and
//!    checks the chain there. Every settle's outcome (quiet, cap, eof) is a `settle` line; a cap, the TUI's end or a
//!    failed check is OBSERVATION_INVALID and stops the driver. Which inputs are samples (seen, then confirmed by a
//!    single-line draft's ok check), which are lost or retracted, is derived from the log, never stored.
//! 5. Ends by hanging up (the master closed: the TUI's terminal is gone, a `hangup` line), waits for its child
//!    (`tui_exit`), stops the proxy (SIGTERM, its starter's child; `proxy_exit`, at most 60 s: the proxy writes its
//!    evidence out first). On SIGTERM, SIGINT or SIGHUP, on a failed required predicate, on an OBSERVATION_INVALID
//!    chain and on any error the same teardown runs, after a `stop` line naming why (143 on a signal, 1 on a failure).
//!    Then the write-out (r6 B8, [`crate::proxy_env::write_out_as`]: the buffers masked, the dry replay over them, the
//!    files), and the last line, `exit`, with the process's status only.
//!
//! The replayed section (DC-T10S2B-OBS r6 A1.1 (b), B9): from the `release` line to the `hangup` line, the main thread
//! ([`Section`]) and the PTY reader thread ([`reader`]) make every nondeterministic call through [`crate::tui_env::Env`],
//! which records it; `m4_measure replay` ([`crate::tui_replay`]) runs the same code over the records. Nothing is
//! written on the timed path (A1.4): the journal, the calls and the PTY-out bytes stay in one capped buffer until the
//! write-out.
//!
//! The log (DC-T10S2B-OBS r4 P1): `D/driver.jsonl`, one JSON object per line, written at the write-out: `seq`
//! contiguous from 0, `mono_ns` (CLOCK_MONOTONIC, non-decreasing: one thread writes it), `kind` and that kind's own
//! fields, `of` the earlier line it belongs to. No line stores a duration, an end, a total, a count or a summary; the kinds and fields
//! are listed in docs/m4-fixture-verification.md and declared in `tui_path.GRAMMAR['driver']`: begin (identity, boot
//! id, time namespace), plan, proxy, release, phase, attach, child, out, frame, outcome, timeout, settle, check, tui,
//! registered, input, hangup, tui_exit, proxy_exit, stop, exit, and a detach's enter, entered, restore, left.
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
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::parts;
use crate::proxy::json_strings;
use crate::proxy_env::{self, Output, Store, holds, read_token};
use crate::proxy_replay::{digest, removed};
use crate::schema::{Reason, STAMP_MAX, tags};
use crate::screen::{Frame, PROMPT, Predicate, Screen, Size};
use crate::tui_env::{
    self, Chunk, Decoder, Env, Live, Master, Recv, Start, burst_file, hold_file, registration,
};

pub type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const MS: i64 = 1_000_000;
const SECOND: i64 = 1_000_000_000;
const ENVELOPE: [&str; 6] = [
    "-p",
    "MemoryMax=8589934592",
    "-p",
    "MemorySwapMax=0",
    "-p",
    "CPUQuota=400%",
];

// ---- shared with the proxy -----------------------------------------------------------------------------------------

/// What an option takes.
#[derive(Debug, Clone, Copy)]
pub enum Takes {
    /// Nothing: its presence is its value.
    Flag,
    Text,
    /// An integer from 0 to this, digits only.
    Number(u64),
    /// `N,N..` (empty: none): chunk lengths.
    Numbers,
}

/// An option of a command: its name, what it takes, whether the command needs it.
#[derive(Debug, Clone, Copy)]
pub struct Opt {
    pub name: &'static str,
    pub takes: Takes,
    pub required: bool,
}

impl Opt {
    pub const fn required(name: &'static str, takes: Takes) -> Opt {
        Opt {
            name,
            takes,
            required: true,
        }
    }
    pub const fn optional(name: &'static str, takes: Takes) -> Opt {
        Opt {
            name,
            takes,
            required: false,
        }
    }
}

/// A command line that is no use of the command (C13.1): exit 2 (main.rs), before anything is read, started or written.
/// It names options, never a value.
#[derive(Debug)]
pub struct Usage(pub String);

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "usage error: {}", self.0)
    }
}

impl std::error::Error for Usage {}

/// A command's options as given: `--name value` and bare `--flag`s, each of its closed list, each at most once, each
/// with the value its row says ([`Opts::parse`]).
#[derive(Debug, Default)]
pub struct Opts(BTreeMap<&'static str, String>);

fn digits(text: &str) -> Option<u64> {
    let all = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| all)
}

impl Opts {
    /// The strict parser of every command here (C13.1): an argument that is no option of `options`, an option twice, an
    /// option without its value, a number that is not one within its bound, a required option missing are usage errors.
    pub fn parse(argv: &[String], options: &[Opt]) -> Result<Opts, Usage> {
        let mut out = BTreeMap::new();
        let mut args = argv.iter().enumerate().peekable();
        while let Some((i, arg)) = args.next() {
            let option = arg
                .strip_prefix("--")
                .and_then(|name| options.iter().find(|o| o.name == name))
                .ok_or_else(|| Usage(format!("argument {i} is no option of the command")))?;
            let name = option.name;
            let value = match option.takes {
                Takes::Flag => String::new(),
                _ => args
                    .next_if(|(_, v)| !v.starts_with("--"))
                    .map(|(_, v)| v.clone())
                    .ok_or_else(|| Usage(format!("--{name} needs its value")))?,
            };
            match option.takes {
                Takes::Number(most) if digits(&value).is_none_or(|n| n > most) => {
                    return Err(Usage(format!(
                        "--{name}: not an integer from 0 to {most}, digits only"
                    )));
                }
                Takes::Numbers
                    if !(value.is_empty() || value.split(',').all(|n| digits(n).is_some())) =>
                {
                    return Err(Usage(format!("--{name}: not integers with commas between")));
                }
                _ => {}
            }
            if out.insert(name, value).is_some() {
                return Err(Usage(format!("--{name} is given twice")));
            }
        }
        match options
            .iter()
            .find(|o| o.required && !out.contains_key(o.name))
        {
            Some(o) => Err(Usage(format!("--{} is required", o.name))),
            None => Ok(Opts(out)),
        }
    }
    pub fn get(&self, name: &str) -> Result<&str, Usage> {
        self.opt(name)
            .ok_or_else(|| Usage(format!("--{name} is required")))
    }
    pub fn opt(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
    /// A number the parser took, or `default` without the option.
    pub fn num(&self, name: &str, default: u64) -> u64 {
        self.opt(name).and_then(digits).unwrap_or(default)
    }
    /// The chunk lengths the parser took.
    pub fn numbers(&self, name: &str) -> Vec<usize> {
        let list = self.opt(name).unwrap_or("").split(',');
        list.filter_map(|n| usize::try_from(digits(n)?).ok())
            .collect()
    }
    /// Whether the option was given: the fact itself, whatever its value is (R-1600, R-1703).
    pub fn given(&self, name: &str) -> bool {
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

/// `value` at `path`, whole or not there: a sibling, then a rename; neither is left when it fails.
pub fn write_json(path: &Path, value: &Value) -> R {
    let tmp = path.with_extension("tmp");
    let bytes = serde_json::to_vec_pretty(value)?;
    if let Err(e) = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Why a file's wait ended without it: the signal flag, or a failure (its text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    Signal,
    Failed(String),
}

impl From<Wait> for Box<dyn std::error::Error + Send + Sync> {
    fn from(wait: Wait) -> Self {
        match wait {
            Wait::Signal => Stop::Signal.into(),
            Wait::Failed(why) => why.into(),
        }
    }
}

/// A JSON file's value once it parses, within `limit`; a raised `term` ends the wait.
pub fn wait_json(path: &Path, limit: Duration, term: &AtomicBool) -> Result<Value, Wait> {
    let end = parts::mono_ns().saturating_add(i64::try_from(limit.as_nanos()).unwrap_or(i64::MAX));
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(value) = serde_json::from_str(&text)
        {
            return Ok(value);
        }
        if term.load(Ordering::SeqCst) {
            return Err(Wait::Signal);
        }
        if parts::mono_ns() > end {
            return Err(Wait::Failed(format!(
                "{} did not appear within {limit:?}",
                path.display()
            )));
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

/// The plan as a `--plan` file's value ([`parse_plan`] reads it back): the generated plan is written as one (B9).
pub fn plan_value(phases: &[Phase]) -> Value {
    let step = |s: &Step| {
        let mut v = json!({"key": s.key.name()});
        match &s.key {
            Key::Char(c) => v["text"] = json!(c.to_string()),
            Key::PageUp { row, top } | Key::PageDown { row, top } => {
                v["row"] = json!(row);
                v["top"] = json!(top);
            }
            _ => {}
        }
        if let Some(ms) = s.hold_ms {
            v["hold_ms"] = json!(ms);
        }
        for (name, on) in [("double", s.double), ("require", s.require)] {
            if on {
                v[name] = json!(true);
            }
        }
        v
    };
    phases
        .iter()
        .map(|p| {
            let mut v = json!({"size": p.size.name(), "steps": p.steps.iter().map(step).collect::<Vec<_>>()});
            if let Some(ms) = p.resize_hold_ms {
                v["resize_hold_ms"] = json!(ms);
            }
            v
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

pub fn winsize(size: Size) -> rustix::termios::Winsize {
    rustix::termios::Winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Opens the PTY: its master, and its slave (the TUI's command takes it).
pub(crate) fn open_pty(size: Size) -> R<(Master, OwnedFd)> {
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
    let master = Master {
        fd: Arc::new(master),
        path,
        rdev,
    };
    Ok((master, slave))
}

/// Reads the master and stamps each chunk with its read time (a diagnostic: the visible time is taken after the parse).
pub fn reader<E: Env>(env: &E) {
    let mut buf = vec![0u8; 1 << 16];
    while !env.stop() {
        match env.poll() {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(_) => break,
        }
        match env.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let at = env.clock();
                if !env.send(Chunk::Bytes(at, buf[..n].to_vec())) {
                    return;
                }
            }
            Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
            // EIO: every slave descriptor is closed (the TUI ended; the driver dropped its own after the spawn).
            Err(_) => break,
        }
    }
    env.send(Chunk::End(env.clock()));
}

/// The TUI's identity as the driver sees it, for the orchestrator's readback: the child's pid and start time, its
/// stat's session, tty_nr and tpgid against the slave's rdev, the master's foreground group: (start time, the value of
/// tui.json).
pub fn read_identity(pid: u32, unit: &str, pty: &Master) -> R<(u64, Value)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields = stat_fields(&stat)?;
    let field = |n: usize| -> R<i64> { Ok(fields.get(n - 3).ok_or("stat field")?.parse()?) };
    let foreground = rustix::termios::tcgetpgrp(&*pty.fd)?.as_raw_nonzero().get();
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))?;
    let start = start_time(pid)?;
    Ok((
        start,
        json!({
            "pid": pid, "start_time": start, "exe": exe, "unit": unit,
            "session": field(6)?, "pgrp": field(5)?, "tty_nr": field(7)?, "tpgid": field(8)?,
            "master_foreground": foreground, "pty": {"path": pty.path, "rdev": pty.rdev},
        }),
    ))
}

/// One input's outcome (O1, r2 F1): `read` the read time of the chunk holding the first frame end at which the
/// predicate held, `visible` that frame end's line's stamp (taken after the chunk's parse), `line` its seq.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Seen {
        read: i64,
        visible: i64,
        line: u64,
    },
    /// It held only after the per-input deadline (the stamp is checked, not the read time).
    Late {
        read: i64,
        visible: i64,
        line: u64,
    },
    /// It first held on a chunk read before the input's start: no effect of this input (O2).
    Premature {
        read: i64,
        visible: i64,
        line: u64,
    },
    Unseen,
}

impl Outcome {
    fn status(&self) -> Option<(&'static str, u64)> {
        match self {
            Outcome::Seen { line, .. } => Some(("seen", *line)),
            Outcome::Late { line, .. } => Some(("late", *line)),
            Outcome::Premature { line, .. } => Some(("premature", *line)),
            Outcome::Unseen => None,
        }
    }
}

/// What a settle observed (O4): only `Quiet` publishes a stable time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// No chunk for the full settle window; `stable_mono_ns` is the stamp of the last chunk's parse.
    Quiet { stable_mono_ns: i64 },
    /// The bound was reached while output continued.
    Cap,
    /// The reader ended (the TUI's terminal is gone).
    Eof,
}

/// The state the screen must show after an input (the next input's precondition, O2): the line that set it (the
/// attach for the first screen, else the input).
#[derive(Debug, Clone)]
struct Expect {
    line: u64,
    id: String,
    predicate: Predicate,
}

/// The driver's main thread from the release to the hangup (DC-T10S2B-OBS r6 A1.1 (b), B9: the replayed section), over
/// its Env: `m4_measure tui` runs it over `tui_env::Live`, `m4_measure replay` runs the same code over
/// `tui_env::Replay`. It makes no nondeterministic call of its own.
pub struct Section<'e, E: Env> {
    env: &'e E,
    start: Start,
    screen: Screen,
    ended_at: Option<i64>,
    /// The PTY bytes parsed so far (the `out` lines' offset) and the stamp of the last parse.
    parsed: u64,
    last_parsed: i64,
    /// The seqs of the lines later lines name.
    attach_line: Option<u64>,
    attach_start: Option<i64>,
    child_line: Option<u64>,
    child_pid: Option<u32>,
    phase_line: Option<u64>,
    /// The input whose outcome is pending: frames are its (else the current phase's).
    awaiting: Option<u64>,
    /// The last complete frame's line.
    last_frame: Option<u64>,
    draft: Draft,
    expect: Option<Expect>,
}

/// How the section ended: the run's exit code (0, 1, 143 on a signal), the `child` line the `tui_exit` line names,
/// the PTY-out bytes parsed at the hangup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    pub code: i32,
    pub child_line: Option<u64>,
    pub parsed: u64,
}

/// Why a run stopped before its plan's end (the `stop` line's `why`) and its exit code.
fn stopped(e: &(dyn std::error::Error + Send + Sync + 'static)) -> (String, i32) {
    match e.downcast_ref::<Stop>() {
        Some(Stop::Signal) => ("signal".to_owned(), 143),
        Some(stop @ Stop::Required(_)) => (format!("predicate: {stop}"), 1),
        Some(stop @ Stop::Invalid(_)) => (format!("observation_invalid: {stop}"), 1),
        None => (format!("error: {e}"), 1),
    }
}

impl<'e, E: Env> Section<'e, E> {
    pub fn new(env: &'e E) -> R<Section<'e, E>> {
        let start = env.start().ok_or("no starting state")?;
        let mut screen = Screen::new(start.size)?;
        if env.scanning() {
            screen.keep_text();
        }
        Ok(Section {
            env,
            start,
            screen,
            ended_at: None,
            parsed: 0,
            last_parsed: env.clock(),
            attach_line: None,
            attach_start: None,
            child_line: None,
            child_pid: None,
            phase_line: None,
            awaiting: None,
            last_frame: None,
            draft: Draft::default(),
            expect: None,
        })
    }

    /// The whole section: the plan, the `stop` line when it ended early, the hangup.
    pub fn run(mut self) -> Ended {
        let code = match self.body() {
            Ok(()) => 0,
            Err(e) => {
                let (why, code) = stopped(&*e);
                self.env.line("stop", None, json!({"why": why}));
                code
            }
        };
        self.hang_up();
        Ended {
            code,
            child_line: self.child_line,
            parsed: self.parsed,
        }
    }

    fn body(&mut self) -> R {
        let (release, _) = self.env.line("release", Some(0), json!({}));
        // B9: every key and every predicate parameter comes from the plan file the starting state names.
        let raw = self.env.read_plan()?;
        if digest(&raw) != self.start.plan_sha256 || raw.len() as u64 != self.start.plan_len {
            return Err("the plan file is not the one the release started from".into());
        }
        let value = serde_json::from_slice(&raw)?;
        let program = Program::parse(&raw, &value)?;
        let first = program.first()?;
        if first != self.start.size {
            return Err("the plan's first size is not the terminal's".into());
        }
        self.phase(first);
        self.start_tui(release)?;
        self.first_screen(first)?;
        let published = self.publish_tui()?;
        // The registration as the orchestrator wrote it (tui_path.registration, R-509): its three fields, nothing else.
        let object = self.wait_file(tui_env::REGISTERED, 60 * SECOND)?;
        let registered = registration(&object)
            .ok_or("the registration is not exactly a unit, a pid and a start time")?;
        self.env.line("registered", Some(published), registered);
        program.execute(self)
    }

    /// A file the orchestrator writes into D: its JSON value.
    fn wait_file(&self, file: &str, limit_ns: i64) -> R<Value> {
        let value = self.env.wait_file(file, limit_ns)?;
        if self.env.scanning() {
            // C1.3 decoder Json: every string of the file.
            for s in json_strings(&value) {
                self.env.decoded(Decoder::Json, 0, s.as_bytes());
            }
        }
        Ok(value)
    }

    /// A size's phase begins (its `phase` line; frames with no input pending are its).
    fn phase(&mut self, size: Size) {
        self.phase_line = Some(
            self.env
                .line("phase", Some(0), json!({"size": size.name()}))
                .0,
        );
    }

    /// The first frame of the first size within its limit of the attach start, then a quiet screen (O4: only a full
    /// quiet window gives a stable time; a cap or the TUI's end fails the attach).
    fn first_screen(&mut self, first: Size) -> R {
        let (attach, start) = self.attach_line.zip(self.attach_start).ok_or("attach")?;
        // The TUI's first draw resizes nothing: no clear to wait for (r2 F2).
        let frame = Predicate::Frame {
            size: first,
            line: String::new(),
            after_clear: None,
        };
        let deadline = start.saturating_add(self.start.first_screen_ns);
        match self.wait(&frame, start, deadline)? {
            Outcome::Seen { line, .. } => {
                self.env
                    .line("outcome", Some(line), json!({"status": "seen"}));
            }
            _ if self.ended_at.is_some() => {
                return Err("the TUI ended before its first screen".into());
            }
            _ => return Err("the TUI drew no first screen".into()),
        }
        match self.settle_logged(attach)? {
            Settled::Quiet { .. } => {}
            Settled::Cap => return Err("the first screen did not settle within 5 s".into()),
            Settled::Eof => return Err("the TUI ended before its first screen settled".into()),
        }
        self.expect = Some(Expect {
            line: attach,
            id: "first-screen".into(),
            predicate: frame,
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
                self.key(step, &format!("{size}/{k}"))?;
            }
            // O2: the size's last input is checked by a final read after a quiet screen.
            self.end_phase(&format!("{size}/end"))?;
        }
        Ok(())
    }

    /// The end of a size: every chunk read applied, a quiet screen (its settle is the phase's), the chain's check.
    fn end_phase(&mut self, at: &str) -> R {
        self.drain();
        let phase = self.phase_line.ok_or("phase")?;
        self.settled(phase, at)?;
        self.check_chain(at)
    }

    /// The reader, the attach start (its line just before the spawn), the TUI's spawn and its `child` line.
    fn start_tui(&mut self, release: u64) -> R {
        self.env.start_reader()?;
        let (attach, start) = self.env.line("attach", Some(release), json!({}));
        self.attach_line = Some(attach);
        self.attach_start = Some(start);
        let pid = self.env.spawn_tui()?;
        self.child_line = Some(self.env.line("child", Some(attach), json!({"pid": pid})).0);
        self.child_pid = Some(pid);
        Ok(())
    }

    /// The TUI's identity read back, its `tui` line, then D/tui.json for the orchestrator's readback.
    fn publish_tui(&mut self) -> R<u64> {
        let pid = self.child_pid.ok_or("tui")?;
        let (unit, start) = self.env.tui_identity(pid)?;
        let (line, _) = self.env.line(
            "tui",
            self.child_line,
            json!({"unit": unit, "pid": pid, "start_time": start}),
        );
        self.env.publish()?;
        Ok(line)
    }

    /// Journal one parsed chunk from either program. O1: only after the parser consumed it, stamp
    /// the out line with its read time, then log each frame end in order (r2 F1) against the pending
    /// input or phase. Both paths return the frames with their lines' sequence numbers and stamps.
    fn log_frames(&mut self, read: i64, len: usize, frames: Vec<Frame>) -> Vec<(Frame, u64, i64)> {
        // The offset includes any bytes of the next frame in this chunk.
        self.parsed += len as u64;
        if self.env.scanning() {
            self.decoded(&frames);
        }
        let (_, parsed) =
            self.env
                .line("out", None, json!({"read_ns": read, "offset": self.parsed}));
        self.last_parsed = parsed;
        let of = self.awaiting.or(self.phase_line);
        let mut out = Vec::with_capacity(frames.len());
        for frame in frames {
            let (seq, at) = self.env.line(
                "frame",
                of,
                json!({"end": frame.end.name(), "size": frame.size.name(),
                       "cursor": [frame.cursor.0, frame.cursor.1], "editor": frame.editor_row(), "event_seq": frame.event_seq()}),
            );
            self.last_frame = Some(seq);
            out.push((frame, seq, at));
        }
        out
    }

    /// What the screen decoded from the chunk just parsed, for the dry replay's scan: rows joined without a break, so
    /// text the terminal wrapped is whole.
    fn decoded(&mut self, frames: &[Frame]) {
        let of = self.parsed;
        // C1.3 decoder Text: the printable bytes outside the escape sequences.
        let text = self.screen.text();
        self.env.decoded(Decoder::Text, 0, &text);
        // C1.3 decoder Rows: at every frame end, and after the chunk.
        for rows in frames
            .iter()
            .map(|f| f.rows.concat())
            .chain([self.screen.rows().concat()])
        {
            self.env.decoded(Decoder::Rows, of, rows.as_bytes());
        }
    }

    /// Receive one chunk until `deadline`; None on the deadline or the reader's end; a raised term flag (checked every
    /// 50 ms) stops.
    fn next(&mut self, deadline: i64) -> R<Option<(i64, Vec<u8>)>> {
        loop {
            if self.env.term() {
                return Err(Stop::Signal.into());
            }
            let now = self.env.clock();
            if now >= deadline || self.ended_at.is_some() {
                return Ok(None);
            }
            match self.env.recv(deadline.saturating_sub(now).min(50 * MS)) {
                Recv::Chunk(Chunk::Bytes(at, bytes)) => return Ok(Some((at, bytes))),
                Recv::Chunk(Chunk::End(at)) => self.ended_at = Some(at),
                Recv::Nothing => {}
                Recv::Disconnected => self.ended_at = Some(now),
            }
        }
    }

    /// Apply every chunk already read (the state before an input's start).
    fn drain(&mut self) {
        while let Some((at, bytes)) = self.next_ready() {
            self.feed(at, &bytes);
        }
    }

    fn next_ready(&mut self) -> Option<(i64, Vec<u8>)> {
        match self.env.try_recv() {
            Recv::Chunk(Chunk::Bytes(at, bytes)) => Some((at, bytes)),
            Recv::Chunk(Chunk::End(at)) => {
                self.ended_at = Some(at);
                None
            }
            Recv::Nothing | Recv::Disconnected => None,
        }
    }

    /// The first frame end at which `predicate` holds, until `deadline` (O1, O2, r2 F1: a predicate is evaluated at
    /// frame ends only, each frame end of a chunk in order): seen when the chunk holding that frame end was read at
    /// or after `start` and its frame line's stamp is within the deadline.
    fn wait(&mut self, predicate: &Predicate, start: i64, deadline: i64) -> R<Outcome> {
        while let Some((read, bytes)) = self.next(deadline)? {
            let frames = self.feed(read, &bytes);
            if let Some((_, line, visible)) = frames.into_iter().find(|f| predicate.holds_at(&f.0))
            {
                if read < start {
                    return Ok(Outcome::Premature {
                        read,
                        visible,
                        line,
                    });
                }
                if visible > deadline {
                    return Ok(Outcome::Late {
                        read,
                        visible,
                        line,
                    });
                }
                return Ok(Outcome::Seen {
                    read,
                    visible,
                    line,
                });
            }
        }
        Ok(Outcome::Unseen)
    }

    /// Wait until no chunk arrived for the settle time, at most `limit` (O4).
    fn settle(&mut self, limit: i64) -> R<Settled> {
        let end = self.env.clock().saturating_add(limit);
        loop {
            let quiet_until = self.env.clock().saturating_add(self.start.settle_ns);
            if quiet_until > end {
                return Ok(Settled::Cap);
            }
            match self.next(quiet_until)? {
                Some((read, bytes)) => {
                    self.feed(read, &bytes);
                }
                None if self.ended_at.is_some() => return Ok(Settled::Eof),
                None => {
                    return Ok(Settled::Quiet {
                        stable_mono_ns: self.last_parsed,
                    });
                }
            }
        }
    }

    /// A settle of the point `of` (the attach, an input, a phase), its outcome logged (R-311), and a quiet screen's
    /// stable time (B1, C7.3: the stamp of the last `out` line before the quiet window; else null).
    fn settle_logged(&mut self, of: u64) -> R<Settled> {
        let settled = self.settle(5 * SECOND)?;
        let (outcome, stable) = match settled {
            Settled::Quiet { stable_mono_ns } => ("quiet", Some(stable_mono_ns)),
            Settled::Cap => ("cap", None),
            Settled::Eof => ("eof", None),
        };
        let fields = json!({"outcome": outcome, "stable_mono_ns": stable});
        self.env.line("settle", Some(of), fields);
        Ok(settled)
    }

    /// A quiet screen where the chain is checked; a cap, or the TUI's end, is OBSERVATION_INVALID: no quiet screen,
    /// no check.
    fn settled(&mut self, of: u64, at: &str) -> R {
        match self.settle_logged(of)? {
            Settled::Quiet { .. } => Ok(()),
            Settled::Cap => {
                Err(Stop::Invalid(format!("the screen did not settle within 5 s ({at})")).into())
            }
            Settled::Eof => {
                Err(Stop::Invalid(format!("the TUI ended before the screen settled ({at})")).into())
            }
        }
    }

    /// O2: the screen shows the last expectation's state: its `check` line (ok or not; a single-line draft's ok check
    /// confirms the samples seen since the last one, a failed one retracts them: the derivation reads both from the
    /// log); a failed check is OBSERVATION_INVALID.
    fn check_chain(&mut self, at: &str) -> R {
        let Some(expect) = self.expect.clone() else {
            return Ok(());
        };
        let ok = expect.predicate.holds(&self.screen);
        self.env.line("check", Some(expect.line), json!({"ok": ok}));
        if ok {
            return Ok(());
        }
        Err(Stop::Invalid(format!(
            "the screen left {} after {} ({at})",
            expect.predicate.text(),
            expect.id
        ))
        .into())
    }

    fn hold(&mut self, id: &str, k: &str, hold_ms: u64) -> R {
        self.env.write_file(
            &hold_file(k, "json"),
            &json!({"id": id, "hold_ms": hold_ms}),
        )?;
        self.wait_file(&hold_file(k, "on"), 10 * SECOND)?;
        Ok(())
    }

    fn unhold(&mut self, k: &str, hold_ms: u64) -> R {
        let limit = i64::try_from(hold_ms)?
            .saturating_mul(MS)
            .saturating_add(10 * SECOND);
        self.wait_file(&hold_file(k, "off"), limit)?;
        Ok(())
    }

    /// The bytes to the PTY, whole.
    fn write_input(&self, mut bytes: &[u8]) -> R {
        while !bytes.is_empty() {
            match self.env.write(bytes) {
                Ok(n) => bytes = bytes.get(n..).unwrap_or_default(),
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// The input's `input` line, just before its write (its start): the phase's, its key, the expected state, whether
    /// the draft after it is one line. Frames are its until its outcome.
    fn input_line(&mut self, key: &str, expected: String, single_line: bool) -> (u64, i64) {
        let (seq, start) = self.env.line(
            "input",
            self.phase_line,
            json!({"key": key, "expected": expected, "single_line": single_line}),
        );
        self.awaiting = Some(seq);
        (seq, start)
    }

    /// Wait for the input's predicate and log its outcome (`outcome` at the frame, or `timeout`).
    fn outcome(&mut self, input: u64, start: i64, predicate: &Predicate) -> R<Outcome> {
        let deadline = start.saturating_add(self.start.bound_ns);
        let outcome = self.wait(predicate, start, deadline)?;
        match outcome.status() {
            Some((status, frame)) => {
                self.env
                    .line("outcome", Some(frame), json!({"status": status}));
            }
            None => {
                self.env.line("timeout", Some(input), json!({}));
            }
        }
        self.awaiting = None;
        Ok(outcome)
    }

    /// After the outcome: a premature state is OBSERVATION_INVALID; an input not seen is never resent: a quiet
    /// screen (the input's settle), then the chain is checked at once (a doubled key or a late redraw shows here).
    fn after(&mut self, input: u64, id: &str, outcome: &Outcome, require: bool) -> R {
        match outcome {
            Outcome::Seen { .. } => Ok(()),
            Outcome::Premature { .. } => Err(Stop::Invalid(format!(
                "the expected state was on screen from bytes read before the input ({id})"
            ))
            .into()),
            Outcome::Late { .. } | Outcome::Unseen => {
                self.settled(input, id)?;
                self.check_chain(id)?;
                if require {
                    return Err(Stop::Required(id.to_owned()).into());
                }
                Ok(())
            }
        }
    }

    fn key(&mut self, step: &Step, id: &str) -> R {
        let k = id.replace('/', "-");
        self.drain();
        self.check_chain(id)?;
        let mut draft = self.draft.clone();
        draft.apply(&step.key);
        let predicate = step.key.predicate(&draft);
        if predicate.holds(&self.screen) {
            return Err(Stop::Invalid(format!(
                "the expected state is on screen before the input ({id})"
            ))
            .into());
        }
        if let Some(ms) = step.hold_ms {
            self.hold(id, &k, ms)?;
        }
        let mut bytes = step.key.bytes();
        if step.double {
            bytes.extend(step.key.bytes());
        }
        let (input, at) = self.input_line(step.key.name(), predicate.text(), draft.single_line());
        self.write_input(&bytes)?;
        let outcome = self.outcome(input, at, &predicate)?;
        self.draft = draft;
        self.expect = Some(Expect {
            line: input,
            id: id.to_owned(),
            predicate,
        });
        if let Some(ms) = step.hold_ms {
            self.unhold(&k, ms)?;
        }
        self.after(input, id, &outcome, step.require)
    }

    fn resize(&mut self, phase: &Phase, id: &str) -> R {
        let k = id.replace('/', "-");
        self.drain();
        self.check_chain(id)?;
        // r2 F2: the new size's frame is seen only after a clear parsed after the TIOCSWINSZ (ratatui's
        // clear_viewport); every clear parsed so far is before it.
        let predicate = Predicate::Frame {
            size: phase.size,
            line: self.draft.line().to_owned(),
            after_clear: Some(self.screen.clears()),
        };
        self.phase(phase.size);
        if let Some(ms) = phase.resize_hold_ms {
            self.hold(id, &k, ms)?;
        }
        let (input, start) = self.input_line("resize", predicate.text(), self.draft.single_line());
        self.env.set_winsize(phase.size, self.parsed)?;
        self.screen.resize(phase.size)?;
        let outcome = self.outcome(input, start, &predicate)?;
        self.expect = Some(Expect {
            line: input,
            id: id.to_owned(),
            predicate,
        });
        if let Some(ms) = phase.resize_hold_ms {
            self.unhold(&k, ms)?;
        }
        self.after(input, id, &outcome, false)
    }

    /// Hang up the TUI: the reader ends within its poll tick, then the master's last descriptor closes (the slave hangs
    /// up), the `hangup` line: the section's last.
    fn hang_up(&mut self) {
        self.env.stop_reader();
        self.env.join_reader();
        let closed = self.env.close();
        self.env
            .line("hangup", Some(0), json!({"master_closed": closed}));
    }
}

// ---- the process around the section: the lifecycle lines before the release and after the hangup -------------------

/// The driver process: its store, its directory, its proxy.
struct Driver {
    dir: PathBuf,
    store: Arc<Store>,
    term: Arc<AtomicBool>,
    timer: Value,
    proxy: Option<Child>,
    proxy_line: Option<u64>,
    /// The PTY was opened (a failure before the release closed it again).
    opened: bool,
    /// The measured host's token, and the plan's bytes.
    token: Vec<u8>,
    plan: Vec<u8>,
}

/// A plan file that holds the token, as bytes or in a string, is refused before measuring (B3: the plan file is an
/// output), and so is one whose keys type it ([`plan_types`]).
fn plan_holds(token: &[u8], raw: &[u8], value: &Value) -> bool {
    holds(raw, token)
        || json_strings(value)
            .iter()
            .any(|s| holds(s.as_bytes(), token))
}

/// Whether a line the plan's keys type holds the token.
fn plan_types(token: &[u8], phases: &[Phase]) -> bool {
    let mut draft = Draft::default();
    phases.iter().flat_map(|p| &p.steps).any(|step| {
        draft.apply(&step.key);
        holds(draft.line().as_bytes(), token)
    })
}

const NS_OF_MS: u64 = 1_000_000;
const NS_OF_S: u64 = 1_000_000_000;

/// `tui --dir D --project P --run RUN --hoh HOH --tui-unit U --slice S [--no-expansion] [--sizes 80x24,180x40]
/// [--inputs N] [--submits] [--plan F] [--scenario NAME] [--bound-ms B] [--settle-ms Q] [--first-screen-s T] [--no-capture]
/// [--capture-cap BYTES] [--pause-write-out MARKER]` (the last two for tests only; the cap is recorded in every output).
/// `--no-capture`: the perturbation arm (B7), its proxy's too: the live journals alone, `capture: off` in every output, no
/// observation.
#[rustfmt::skip]
const OPTIONS: [Opt; 18] = [
    Opt::required("dir", Takes::Text),
    Opt::required("project", Takes::Text),
    Opt::required("run", Takes::Text),
    Opt::required("hoh", Takes::Text),
    Opt::required("tui-unit", Takes::Text),
    Opt::required("slice", Takes::Text),
    Opt::optional("no-expansion", Takes::Flag),
    Opt::optional("sizes", Takes::Text),
    Opt::optional("inputs", Takes::Number(INPUTS_MAX)),
    Opt::optional("submits", Takes::Flag),
    Opt::optional("plan", Takes::Text), Opt::optional("scenario", Takes::Text),
    Opt::optional("bound-ms", Takes::Number(STAMP_MAX / NS_OF_MS)),
    Opt::optional("settle-ms", Takes::Number(STAMP_MAX / NS_OF_MS)),
    Opt::optional("first-screen-s", Takes::Number(STAMP_MAX / NS_OF_S)),
    Opt::optional("no-capture", Takes::Flag),
    // Amendment 3 C3 (R-1206): the test option only lowers the cap.
    Opt::optional("capture-cap", Takes::Number(tui_env::CAP as u64)),
    Opt::optional("pause-write-out", Takes::Text),
];
/// A generated plan's inputs a size at most.
const INPUTS_MAX: u64 = 1_000_000;

/// The `tui` command ([`OPTIONS`]).
pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv, &OPTIONS)?;
    let term = process()?;
    let dir = PathBuf::from(opts.get("dir")?);
    let project = PathBuf::from(opts.get("project")?);
    // B9: the plan is a file before the release, a generated one too; the section reads it back by its digest.
    let plan = || match opts.opt("plan") {
        Some(plan) => Ok(std::fs::read(plan)?),
        None => {
            let sizes = opts
                .opt("sizes")
                .unwrap_or("80x24,180x40")
                .split(',')
                .map(Size::parse)
                .collect::<Result<Vec<_>, _>>()?;
            let inputs = usize::try_from(opts.num("inputs", 20))?;
            let phases = default_plan(&sizes, inputs, opts.given("submits"));
            Ok(plan_value(&phases).to_string().into_bytes())
        }
    };
    let (mut d, start) = Driver::admitted(&opts, dir, &project, term, plan)?;
    let live = d.prepare(&opts, &project, start);
    let (code, child) = d.attend(live)?;
    d.tear_down(child);
    let refused = std::fs::read(d.dir.join(proxy_env::TOKEN_VERDICT)).unwrap_or_default();
    Ok(d.finish(code, &refused, opts.opt("pause-write-out").map(Path::new)))
}

/// The TUI's child still to be reaped, and its `child` line.
type Spawned = (Child, Option<u64>);

/// What every driver process is: no core dump of the buffers and a panic that names its place only (B3), a flag its signals
/// raise.
fn process() -> R<Arc<AtomicBool>> {
    rustix::process::setrlimit(
        rustix::process::Resource::Core,
        rustix::process::Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )?;
    std::panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        eprintln!("m4_measure tui: panic at {at}");
    }));
    let term = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&term))?;
    }
    Ok(term)
}

impl Driver {
    /// One attach before its terminal: its plan admitted and sealed, its first two lines.
    fn admitted(
        opts: &Opts,
        dir: PathBuf,
        project: &Path,
        term: Arc<AtomicBool>,
        plan: impl FnOnce() -> R<Vec<u8>>,
    ) -> R<(Driver, Start)> {
        // C12.3: no report of an earlier replay stands beside this run, and none is left by it: the driver and its proxy
        // (`--no-report`) write none, whole or not; the orchestrator's `m4_measure replay` after a whole run does.
        removed(&dir.join(proxy_env::REPLAY))?;
        // B3: the measured host's token, from the file its client reads it from; an unusable one is refused here.
        let token = read_token(&project.join(".hoh/host.json"))?;
        let cap = usize::try_from(opts.num("capture-cap", tui_env::CAP as u64))?;
        let plan = plan()?;
        let value = serde_json::from_slice(&plan)?;
        // The option's use is a fact of its own (R-1600): its value may equal the production cap. The parser's presence bit
        // (R-1703), never derived from a value.
        let cap_option = opts.given("capture-cap");
        let off = opts.given("no-capture");
        let store = Arc::new(Store::new(cap, cap_option, &token).without_capture(off));
        // C7.4: a refusal before anything is measured leaves its verdict, the only file.
        let refuse = |why: &str| -> R<(Driver, Start)> {
            store.protocol_hit(Reason::TokenInPlan, tui_env::PLAN, None);
            store.refuse(&dir, Some("driver"))?;
            Err(format!("token_in_plan: {why}").into())
        };
        // Before the parse: its refusals name the value they refuse.
        if plan_holds(&token, &plan, &value) {
            return refuse("the plan holds the host's token");
        }
        let program = Program::parse(&plan, &value)?;
        program.validate_options(opts, project)?;
        if program.types(&token) {
            return refuse("the plan types the host's token");
        }
        // Each at most STAMP_MAX by its option's row.
        let duration = |name: &str, default: u64, unit: u64| {
            i64::try_from(opts.num(name, default).saturating_mul(unit))
        };
        let start = Start {
            plan_len: plan.len() as u64,
            plan_sha256: digest(&plan),
            bound_ns: duration("bound-ms", 2000, NS_OF_MS)?,
            settle_ns: duration("settle-ms", 300, NS_OF_MS)?,
            first_screen_ns: duration("first-screen-s", 60, NS_OF_S)?,
            size: program.first()?,
        };
        if let Err(e) = store.write_proved(&dir.join(tui_env::PLAN), &plan) {
            store.refuse(&dir, Some("driver"))?;
            return Err(e.into());
        }
        let d = Driver {
            store,
            term,
            timer: identity(std::process::id())?,
            proxy: None,
            proxy_line: None,
            opened: false,
            dir,
            token,
            plan,
        };
        let c = clock()?;
        d.line(
        "begin",
        None,
        json!({"pid": d.timer["pid"], "start_time": d.timer["start_time"], "boot_id": c["boot_id"],
               "time_ns": c["time_ns"], "capture": d.store.arm(), "capture_cap": cap, "cap_option": cap_option}),
    );
        d.line(
            "plan",
            Some(0),
            json!({"bound_ns": start.bound_ns, "settle_ns": start.settle_ns}),
        );
        Ok((d, start))
    }

    /// The section over the prepared terminal, or the lines of an attach that never got its release: the run's exit code, and
    /// the TUI's child with its `child` line, still to be reaped.
    fn attend(&self, live: R<Live>) -> R<(i32, Option<Spawned>)> {
        match live {
            Ok(live) => {
                let ended = Section::new(&live)?.run();
                Ok((
                    ended.code,
                    live.take_child().map(|child| (child, ended.child_line)),
                ))
            }
            Err(e) => {
                let (why, code) = stopped(&*e);
                self.line("stop", None, json!({"why": why}));
                self.line("hangup", Some(0), json!({"master_closed": self.opened}));
                Ok((code, None))
            }
        }
    }

    /// The write-out after the TUI's and the proxy's ends (B8), then the exit line, the last (proxy_env.rs, C5.2): the
    /// process's exit status. `refused`: the proxy's token verdict; a file it refused for the token leaves no content of the
    /// driver's either (C9.5, R-1605).
    fn finish(self, code: i32, refused: &[u8], pause: Option<&Path>) -> i32 {
        self.store.adopt_refusal(refused);
        let journal = self.dir.join(tui_env::JOURNAL);
        let output = Output {
            producer: Some("driver"),
            files: &[(tui_env::PTY, tui_env::PTY_NAME)],
            calls: tui_env::CALLS,
            report: None,
            statuses: [code, if code == 0 { 1 } else { code }],
            complete: true,
            pause,
            dry: &|calls, files, live, scan| {
                crate::tui_replay::dry(calls, &files[0], &self.plan, live, scan)
            },
        };
        let (dir, token) = (&self.dir, &self.token);
        let (out, exit) = proxy_env::append_line(&self.store, &journal, "exit", |line| {
            let out = proxy_env::write_out_as(&output, &self.store, token, dir, &journal, line);
            let exit = out.exit.clone();
            (out, exit)
        });
        let status = proxy_env::unsealed(dir, proxy_env::DRIVER_INVALID, None, &out, &exit, token);
        if status != code || !out.errors.is_empty() || !matches!(exit, Ok(true)) {
            eprintln!(
                "m4_measure tui: incomplete evidence: exit status {}, the run's {code}, write-out errors {:?}, exit \
                 line appended {:?}, capture overflow {}, token verdict {:?} (occurrences {}, decoded {}, files {}), \
                 dry replay refused by {:?}",
                status,
                out.errors,
                exit.map_err(|e| e.kind()),
                out.overflow,
                tags(&out.reasons),
                out.masked.elsewhere + out.masked.residual,
                out.masked.decoded,
                out.masked.protocol,
                out.invalid,
            );
        }
        status
    }

    /// A lifecycle line: outside the replayed section, sealed by its record's bytes (C5.1).
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64 {
        self.store.line(None, kind, of, fields).0
    }

    /// Up to the release: the PTY, the TUI's command on its slave, the proxy, `ready.json`, the wait for the release.
    fn prepare(&mut self, opts: &Opts, project: &Path, start: Start) -> R<Live> {
        let (master, slave) = open_pty(start.size)?;
        self.opened = true;
        let unit = opts.get("tui-unit")?.to_owned();
        let command = tui_command(opts, project, &unit, slave)?;
        let ready = self.start_proxy(opts, project)?;
        self.released(start, master, command, unit, &ready)
    }

    /// `ready.json` with the proxy's own, the wait for the release.
    fn released(
        &self,
        start: Start,
        master: Master,
        command: Command,
        unit: String,
        ready: &Value,
    ) -> R<Live> {
        self.store.write_proved(
            &self.dir.join(tui_env::READY),
            &proxy_env::pretty(&json!({
                "driver": self.timer, "clock": clock()?, "capture": self.store.arm(),
                "pty": {"path": master.path, "rdev": master.rdev},
                "proxy": ready, "size": start.size.name()})),
        )?;
        wait_json(
            &self.dir.join(tui_env::RELEASE),
            Duration::from_secs(600),
            &self.term,
        )?;
        Ok(Live::new(
            Arc::clone(&self.store),
            &self.dir,
            start,
            Arc::clone(&self.term),
            master,
            Some(command),
            unit,
        ))
    }

    /// The proxy started and ready: its ready file's object.
    fn start_proxy(&mut self, opts: &Opts, project: &Path) -> R<Value> {
        let ready = self.dir.join(tui_env::PROXY_READY);
        let mut args: Vec<String> = [
            "--project",
            &project.to_string_lossy(),
            "--log",
            &self.dir.join(proxy_env::JOURNAL).to_string_lossy(),
            "--capture",
            &self.dir.to_string_lossy(),
            "--token-file",
            &project.join(".hoh/host.json").to_string_lossy(),
            "--ready",
            &ready.to_string_lossy(),
            "--parent",
            &std::process::id().to_string(),
            // C12.3: whether the run is whole is the driver's to say, and a killed driver says nothing.
            "--no-report",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        if opts.given("no-capture") {
            args.push("--no-capture".to_owned());
        }
        let child = relaunch("proxy", &args)?
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(self.dir.join(tui_env::PROXY_STDOUT))?)
            .stderr(std::fs::File::create(self.dir.join(tui_env::PROXY_STDERR))?)
            .spawn()?;
        self.proxy = Some(child);
        let end = parts::mono_ns() + 30 * SECOND;
        loop {
            if let Ok(text) = std::fs::read_to_string(&ready)
                && let Ok(value) = serde_json::from_str::<Value>(&text)
            {
                self.proxy_ready(&value);
                return Ok(value);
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

    /// After the hangup: wait for the TUI, stop the proxy: on every path, each a line (`tui_exit`, `proxy_exit`).
    fn tear_down(&mut self, child: Option<Spawned>) {
        self.reap(child);
        let ended = self.stop_proxy();
        self.proxy_ended(ended);
    }

    fn proxy_ready(&mut self, ready: &Value) {
        let process = &ready["process"];
        self.proxy_line = Some(self.line(
            "proxy",
            Some(0),
            json!({"pid": process["pid"], "start_time": process["start_time"]}),
        ));
    }

    fn proxy_ended(&self, ended: Option<Value>) {
        if let Some(ended) = ended {
            self.line("proxy_exit", self.proxy_line, ended);
        }
    }

    fn reap(&self, child: Option<Spawned>) {
        if let Some((mut tui, line)) = child {
            let ended = end_child(&mut tui, 10);
            self.line("tui_exit", line, ended);
        }
    }

    /// The proxy this driver started, stopped: how it ended.
    fn stop_proxy(&mut self) -> Option<Value> {
        self.proxy.take().map(|mut proxy| {
            let pid = rustix::process::Pid::from_raw(i32::try_from(proxy.id()).unwrap_or(0));
            if let Some(pid) = pid
                && proxy.try_wait().ok().flatten().is_none()
            {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
            // B8: the proxy's masked write-out runs before its exit (A1.4: its time is in its capture's end record).
            end_child(&mut proxy, 60)
        })
    }
}

/// The TUI's command in its own scope, the slave its stdin, stdout and stderr (it holds the driver's only slave
/// descriptors until the spawn, R-200: once the TUI ends, no slave is open and the master reads EIO at once).
pub fn tui_command(opts: &Opts, project: &Path, unit: &str, slave: OwnedFd) -> R<Command> {
    let mut c = Command::new("setsid");
    c.args([
        "--ctty",
        "--wait",
        "systemd-run",
        "--user",
        "--scope",
        "--quiet",
    ]);
    if opts.given("no-expansion") {
        c.arg("--expand-environment=no");
    }
    c.arg(format!("--unit={unit}"))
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
    Ok(c)
}

/// Wait for a child of the driver for `seconds`, then SIGKILL it (its pid is the driver's own child) and reap it: its
/// exit code or signal and whether it was killed.
pub fn end_child(child: &mut Child, seconds: i64) -> Value {
    use std::os::unix::process::ExitStatusExt as _;
    let end = parts::mono_ns() + seconds * SECOND;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return json!({"exit": status.code(), "signal": status.signal(), "killed": false});
            }
            Ok(None) if parts::mono_ns() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let status = child.wait().ok();
                return json!({"exit": status.and_then(|s| s.code()), "signal": status.and_then(|s| s.signal()),
                              "killed": true});
            }
        }
    }
}

mod detach;
pub mod eight;
mod t05;
mod t10;

impl<E: Env> Section<'_, E> {
    /// Ordinary parser path. T05 also observes frame-end offsets via Screen::feed_each.
    fn feed(&mut self, read: i64, bytes: &[u8]) -> Vec<(Frame, u64, i64)> {
        let frames = self.screen.feed(bytes);
        self.log_frames(read, bytes.len(), frames)
    }
}

/// The same tagged plan is parsed at admission and from the digest-bound bytes on replay.
/// The original editor plan remains an array. An object is the plan of the scenario its `scenario` tag names, each with a
/// closed parser of its own; any other name is refused.
enum Program {
    Editor(Vec<Phase>),
    Blocks(Box<t05::Plan>),
    Block(Box<t10::Plan>),
    Detach(Box<detach::Plan>),
}

impl Program {
    fn parse(raw: &[u8], value: &Value) -> R<Self> {
        if value.is_object() {
            return match value["scenario"].as_str() {
                Some(detach::NAME) => Ok(Self::Detach(Box::new(detach::Plan::parse(raw)?))),
                Some(t10::NAME) => Ok(Self::Block(Box::new(t10::Plan::parse(raw)?))),
                // The T05 parser checks its own tag, and words every refusal of its plan.
                Some("t05-blocks") => Ok(Self::Blocks(Box::new(t05::Plan::parse(raw)?))),
                _ => Err("no scenario of that name".into()),
            };
        }
        let phases = parse_plan(value)?;
        validate_plan(&phases)?;
        Ok(Self::Editor(phases))
    }

    fn first(&self) -> R<Size> {
        match self {
            Self::Editor(p) => Ok(p.first().ok_or("an empty plan")?.size),
            Self::Blocks(_) => Ok(t05::SIZE),
            Self::Block(_) => Ok(t10::SIZES[0]),
            Self::Detach(_) => Ok(detach::SIZE),
        }
    }

    fn validate_options(&self, opts: &Opts, project: &Path) -> R {
        match self {
            Self::Editor(_) if !opts.given("scenario") => Ok(()),
            Self::Editor(_) => Err("scenario requires a matching plan".into()),
            Self::Blocks(plan) => plan.validate_options(opts, project),
            Self::Block(plan) => plan.validate_options(opts, project),
            Self::Detach(plan) => plan.validate_options(opts, project),
        }
    }

    fn types(&self, token: &[u8]) -> bool {
        match self {
            Self::Editor(p) => plan_types(token, p),
            Self::Blocks(plan) => plan.types(token),
            Self::Block(plan) => plan.types(token),
            Self::Detach(_) => false,
        }
    }

    fn execute<E: Env>(self, section: &mut Section<'_, E>) -> R {
        match self {
            Self::Editor(p) => section.plan(&p),
            Self::Blocks(plan) => plan.execute(section),
            Self::Block(plan) => plan.execute(section),
            Self::Detach(plan) => plan.execute(section),
        }
    }
}

/// The Run the first row names (its field after `│ run `), and whether the row's edge ends it there: the client clips the row
/// without a mark, so such an id may be a part of a longer one.
fn run_shown(frame: &Frame) -> Option<(&str, bool)> {
    use unicode_width::UnicodeWidthStr;
    let row = frame.rows[0].as_str();
    let (_, field) = row.rsplit_once("│ run ")?;
    match field.split_once(' ') {
        Some((id, _)) => Some((id, false)),
        None => Some((field, row.width() == usize::from(frame.size.cols))),
    }
}

/// Whether the first row names the Run `run`, whole.
fn names_run(frame: &Frame, run: &str) -> bool {
    run_shown(frame) == Some((run, false))
}

/// Whether the first row names the Run `run` as far as the row goes: 80 columns can end in the id. A wider size of the same
/// session has to name it whole.
fn may_name_run(frame: &Frame, run: &str) -> bool {
    match run_shown(frame) {
        Some((id, true)) => id.len() >= 16 && run.starts_with(id),
        shown => shown == Some((run, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::testing::{Tui, editor, ratatui_frame};
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;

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

    /// The channel the test hands the section its chunks on, numbered as the reader numbers them.
    #[derive(Clone)]
    struct Tx(mpsc::Sender<(u64, Chunk)>, Arc<AtomicU64>);

    impl Tx {
        fn new() -> (Tx, mpsc::Receiver<(u64, Chunk)>) {
            let (tx, rx) = mpsc::channel();
            (Tx(tx, Arc::default()), rx)
        }
        fn send(&self, chunk: Chunk) -> Result<(), mpsc::SendError<(u64, Chunk)>> {
            self.0.send((self.1.fetch_add(1, Ordering::SeqCst), chunk))
        }
    }

    fn write_all(fd: &OwnedFd, mut bytes: &[u8]) -> R {
        while !bytes.is_empty() {
            let n = rustix::io::write(fd, bytes)?;
            bytes = &bytes[n..];
        }
        Ok(())
    }

    /// The fake TUI's echo on the slave: the editor row drawn after each key (`first`: the first frame, drawn at once).
    fn echo_on(slave: OwnedFd, at: Size, first: Option<Vec<u8>>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            if first.is_some_and(|f| write_all(&slave, &f).is_err()) {
                return;
            }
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

    /// The section's start on a real PTY (the slave raw, as the TUI sets it), its store holding the driver's `begin`
    /// line: the live Env (leaked: a test's process ends with it) and the slave.
    pub(super) fn live(
        dir: &Path,
        start: Start,
        command: Option<Command>,
    ) -> (&'static Live, OwnedFd) {
        let (master, slave) = open_pty(start.size).unwrap();
        raw(&slave);
        let store = Arc::new(Store::new(tui_env::CAP, false, &[]));
        let (mut begin, c) = (identity(std::process::id()).unwrap(), clock().unwrap());
        begin["boot_id"] = c["boot_id"].clone();
        begin["time_ns"] = c["time_ns"].clone();
        begin["capture"] = json!(store.arm());
        begin["capture_cap"] = json!(tui_env::CAP);
        begin["cap_option"] = json!(false);
        store.line(None, "begin", None, begin);
        let of = json!({"bound_ns": start.bound_ns, "settle_ns": start.settle_ns});
        store.line(None, "plan", Some(0), of);
        let term = Arc::new(AtomicBool::new(false));
        let command = command.map(|mut c| {
            c.stdin(Stdio::from(slave.try_clone().unwrap()));
            c
        });
        let live = Live::new(store, dir, start, term, master, command, "test".into());
        (Box::leak(Box::new(live)), slave)
    }

    pub(super) fn start_of(plan: &[u8], first: Size, bound_ms: i64) -> Start {
        Start {
            plan_len: plan.len() as u64,
            plan_sha256: digest(plan),
            bound_ns: bound_ms * MS,
            settle_ns: 100 * MS,
            first_screen_ns: 10 * SECOND,
            size: first,
        }
    }

    /// The section on a real PTY whose screen shows the first frame, its steps called one by one. With `own_reader` the
    /// driver's reader thread reads the master; else the test hands the section its chunks and their read times (`tx`)
    /// and reads the keys from the slave itself.
    struct H {
        d: Section<'static, Live>,
        live: &'static Live,
        slave: Option<OwnedFd>,
        tx: Option<Tx>,
        _dir: tempfile::TempDir,
    }

    impl H {
        fn new(first: &str, bound_ms: i64, own_reader: bool) -> H {
            let dir = tempfile::Builder::new()
                .prefix("t10s2bf-")
                .tempdir()
                .unwrap();
            let first = size(first);
            let (live, slave) = live(dir.path(), start_of(b"[]", first, bound_ms), None);
            let mut d = Section::new(live).unwrap();
            let tx = if own_reader {
                live.start_reader().unwrap();
                None
            } else {
                let (tx, rx) = Tx::new();
                live.receive_from(Some(rx));
                Some(tx)
            };
            d.screen.feed(&ratatui_frame(first, ""));
            d.phase(first);
            d.expect = Some(Expect {
                line: d.phase_line.unwrap(),
                id: "first-screen".into(),
                predicate: Predicate::Frame {
                    size: first,
                    line: String::new(),
                    after_clear: None,
                },
            });
            H {
                d,
                live,
                slave: Some(slave),
                tx,
                _dir: dir,
            }
        }

        /// The driver's journal as written so far, read back as the test's view.
        fn view(&self) -> View {
            View::of(&self.live.store().journal())
        }

        /// The fake TUI: each key it reads from the slave goes to `on_key` with the driver's channel.
        fn on_keys(
            &mut self,
            mut on_key: impl FnMut(u8, &Tx) + Send + 'static,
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
            echo_on(self.slave.take().unwrap(), at, None)
        }

        /// Stop the driver's reader and close the master: the fake's slave reads end.
        fn close(mut self, fake: std::thread::JoinHandle<()>) {
            self.live.stop_reader();
            self.live.join_reader();
            assert!(self.live.close(), "the master's last descriptor is open");
            self.tx = None;
            fake.join().unwrap();
        }
    }

    /// The end of a size: a quiet screen, then the chain's final check (it confirms the pending samples).
    fn end_size(d: &mut Section<'static, Live>) -> R {
        d.end_phase("end")
    }

    /// The first row at 80 columns with the round's project and a real Run id (2026-12-24): it ends with the id in the mode AUTO,
    /// inside it in BUILD and while a mode waits. The rows are clipped as the client clips them.
    #[test]
    fn t10s2c_the_attach_row_may_end_in_the_run_id() {
        use unicode_width::UnicodeWidthStr;
        let run = "2d83cf82-73e1-487d-87b6-4cc54da938d5";
        let frame = |cols: u16, project: &str, mode: &str, id: &str| {
            let row = format!(
                "布局 单区 │ HoH │ {project} │ 模式 {mode} │ run {id} RUNNING │ baseline - │ host 已连接"
            );
            let mut rows = vec![String::new(); 24];
            for c in row.chars() {
                if rows[0].width() + c.to_string().width() > usize::from(cols) {
                    break;
                }
                rows[0].push(c);
            }
            rows[0] = rows[0].trim_end().to_owned();
            Frame {
                index: 1,
                size: Size { cols, rows: 24 },
                rows,
                cursor: (22, 2),
                clears: 0,
                end: crate::screen::End::ShowCup,
            }
        };
        let both = |f: &Frame| (may_name_run(f, run), names_run(f, run));
        for mode in ["AUTO", "PLAN", "BUILD", "AUTO · 待 BUILD"] {
            assert_eq!(
                both(&frame(80, "project", mode, run)),
                (true, false),
                "{mode}"
            );
            assert_eq!(
                both(&frame(180, "project", mode, run)),
                (true, true),
                "{mode}"
            );
        }
        assert_eq!(both(&frame(80, "p", "BUILD", run)), (true, true));
        // A longer id that begins with it: 80 columns cannot tell, a wider size does.
        let longer = format!("{run}0");
        assert_eq!(both(&frame(80, "project", "AUTO", &longer)), (true, false));
        assert_eq!(
            both(&frame(180, "project", "AUTO", &longer)),
            (false, false)
        );
        let other = "2d83cf82-73e1-487d-87b6-4cc54da938d6";
        for f in [
            frame(80, "project", "AUTO", other),
            frame(180, "project", "AUTO", other),
            frame(180, &format!("a │ run {run} b"), "AUTO", other),
            frame(80, "a project of an even longer name", "AUTO", run), // too little of the id is left
            frame(80, "project", "AUTO", ""),
        ] {
            assert_eq!(both(&f), (false, false), "{}", f.rows[0]);
        }
        let mut cut = frame(80, "p", "BUILD", run);
        cut.rows[0] = format!("布局 单区 │ HoH │ p │ 模式 BUILD │ run {}", &run[..30]);
        assert_eq!(
            both(&cut),
            (false, false),
            "an id cut short before the edge"
        );
    }

    /// The driver's log as the tests read it (DC-T10S2B-OBS r4: the log holds observations only; these views are the
    /// tests' own reading of it, the measurement's is tui_path.derive): per input its id `<size>/<k>`, its outcome
    /// and frame; a seen input confirmed by a later passing check of a one-line draft is a sample, retracted by a
    /// failing one.
    pub(super) struct View {
        pub(super) lines: Vec<Value>,
    }

    impl View {
        pub(super) fn of(journal: &[u8]) -> View {
            View {
                lines: std::str::from_utf8(journal)
                    .unwrap()
                    .lines()
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect(),
            }
        }

        fn line(&self, seq: &Value) -> &Value {
            &self.lines[usize::try_from(int(seq)).unwrap()]
        }

        pub(super) fn kind(&self, kind: &str) -> Vec<&Value> {
            self.lines.iter().filter(|l| l["kind"] == kind).collect()
        }

        /// Every input: (its line, its id, its outcome status or "timeout" or null, its frame line or null).
        pub(super) fn inputs(&self) -> Vec<(Value, String, Value, Value)> {
            let mut out = Vec::new();
            let mut k: BTreeMap<i64, usize> = BTreeMap::new();
            for i in self.kind("input") {
                let phase = self.line(&i["of"]);
                let n = k.entry(int(&i["of"])).or_default();
                *n += 1;
                let id = format!("{}/{}", phase["size"].as_str().unwrap(), n);
                let mut status = Value::Null;
                let mut frame = Value::Null;
                for o in self.kind("outcome") {
                    let f = self.line(&o["of"]);
                    if f["of"] == i["seq"] {
                        status = o["status"].clone();
                        frame = f.clone();
                    }
                }
                if self.kind("timeout").iter().any(|t| t["of"] == i["seq"]) {
                    status = json!("timeout");
                }
                out.push((i.clone(), id, status, frame));
            }
            out
        }

        fn sent(&self, size: &str) -> Vec<String> {
            self.inputs()
                .into_iter()
                .map(|i| i.1)
                .filter(|id| id.starts_with(&format!("{size}/")))
                .collect()
        }

        /// A frame line with its chunk's read time (`read_ns` of the `out` line before it).
        fn frame(&self, frame: &Value) -> Value {
            let mut at = usize::try_from(int(&frame["seq"])).unwrap();
            while self.lines[at]["kind"] != "out" {
                at -= 1;
            }
            let mut f = frame.clone();
            f["read_ns"] = self.lines[at]["read_ns"].clone();
            f["index"] = json!(
                self.kind("frame")
                    .iter()
                    .position(|x| x["seq"] == frame["seq"])
                    .unwrap()
                    + 1
            );
            f
        }

        fn frames(&self) -> Vec<Value> {
            self.kind("frame")
                .into_iter()
                .map(|f| self.frame(f))
                .collect()
        }

        /// (confirmed samples, retractions): walking the checks in log order.
        fn walk(&self) -> (Vec<Value>, Vec<Value>) {
            let inputs = self.inputs();
            let (mut pending, mut samples, mut retracted) = (Vec::new(), Vec::new(), Vec::new());
            let mut last_frame = Value::Null;
            for line in &self.lines {
                match line["kind"].as_str().unwrap() {
                    "frame" => last_frame = line.clone(),
                    "outcome" | "timeout" => {
                        let input = if line["kind"] == "outcome" {
                            self.line(&line["of"])["of"].clone()
                        } else {
                            line["of"].clone()
                        };
                        if line["status"] == "seen"
                            && let Some(i) = inputs.iter().find(|i| i.0["seq"] == input)
                        {
                            pending.push(i.clone());
                        }
                    }
                    "check" => {
                        let target = self.line(&line["of"]);
                        if line["ok"] == false {
                            for (i, id, _, frame) in pending.drain(..) {
                                retracted.push(
                                    json!({"id": id, "expected": target["expected"], "input": i,
                                                      "first_seen": self.frame(&frame),
                                                      "retracted_state": self.frame(&last_frame)}),
                                );
                            }
                        } else if target["kind"] != "input" || target["single_line"] == true {
                            for (i, id, _, frame) in pending.drain(..) {
                                let f = self.frame(&frame);
                                samples.push(json!({"id": id, "input": i["key"], "start_mono_ns": i["mono_ns"],
                                                    "visible_mono_ns": f["mono_ns"], "read_mono_ns": f["read_ns"],
                                                    "latency_ns": int(&f["mono_ns"]) - int(&i["mono_ns"]),
                                                    "frame_index": f["index"], "frame": f["seq"]}));
                            }
                        }
                    }
                    _ => {}
                }
            }
            (samples, retracted)
        }

        fn samples(&self, size: &str) -> Vec<Value> {
            self.walk()
                .0
                .into_iter()
                .filter(|s| s["id"].as_str().unwrap().starts_with(&format!("{size}/")))
                .collect()
        }

        fn retracted(&self) -> Vec<Value> {
            self.walk().1
        }

        /// The inputs with an outcome other than seen: (id, status).
        fn unseen(&self) -> Vec<(String, Value)> {
            self.inputs()
                .into_iter()
                .filter(|i| !i.2.is_null() && i.2 != "seen")
                .map(|i| (i.1, i.2))
                .collect()
        }

        /// The inputs written whose outcome never came (a signal during the wait).
        fn interrupted(&self) -> Vec<String> {
            self.inputs()
                .into_iter()
                .filter(|i| i.2.is_null())
                .map(|i| i.1)
                .collect()
        }
    }

    /// O1 (R-100): the visible time is the stamp after the parse, not the read time: a parse delayed by D makes the
    /// sample D later (the read time stays as a diagnostic), and the screen record has the frame at that stamp.
    /// Kills N10 (a parse delay with the read time kept as the visible time).
    #[test]
    fn t10s2b_visible_is_stamped_after_the_parse_not_at_the_read() {
        let small = size("80x24");
        let mut h = H::new("80x24", 2000, true);
        let fake = h.echo(small);
        h.live
            .line_delay
            .borrow_mut()
            .insert("out", Duration::from_millis(120));
        h.d.key(&char_step('q'), "80x24/1").unwrap();
        let returned = parts::mono_ns();
        end_size(&mut h.d).unwrap();
        let view = h.view();
        let samples = view.samples("80x24");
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
        // R-114: the log's writer, the timer, read the start: its `begin` line is the driver.
        assert_eq!(view.lines[0]["pid"], std::process::id());
        let input = &view.inputs()[0].0;
        assert!(
            view.frames()
                .iter()
                .any(|f| f["mono_ns"] == s["visible_mono_ns"]
                    && f["read_ns"] == s["read_mono_ns"]
                    && f["of"] == input["seq"]),
            "no frame line at the visible instant: {:?}",
            view.frames()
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
        h.live
            .line_delay
            .borrow_mut()
            .insert("out", Duration::from_millis(250));
        h.d.key(&char_step('q'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let view = h.view();
        assert_eq!(view.sent("80x24"), ["80x24/1"]);
        assert!(view.samples("80x24").is_empty());
        let unseen = view.unseen();
        assert_eq!(unseen.len(), 1, "{unseen:?}");
        assert_eq!(unseen[0].1, "late", "{unseen:?}");
        h.close(fake);
    }

    /// O1: the start is taken before the write: a write that takes 150 ms is inside the sample. Kills N06 (the start
    /// taken after the write returned).
    #[test]
    fn t10s2b_the_write_is_inside_the_sample() {
        let small = size("80x24");
        let mut h = H::new("80x24", 2000, true);
        let fake = h.echo(small);
        h.live.write_delay.set(Duration::from_millis(150));
        h.d.key(&char_step('w'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let s = &h.view().samples("80x24")[0];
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
        let master = h.live.master();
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
        let view = h.view();
        let s = &view.samples("180x40")[0];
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
            view.frames()
                .iter()
                .any(|f| f["mono_ns"] == s["visible_mono_ns"]
                    && f["size"] == "180x40"
                    && f["cursor"] == json!([38, 2])),
            "{:?}",
            view.frames()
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
        let r = h.d.key(&char_step('c'), "80x24/1");
        assert_invalid(r, "seen from bytes read before the write");
        let view = h.view();
        assert_eq!(view.sent("80x24"), ["80x24/1"]);
        assert!(view.samples("80x24").is_empty());
        assert_eq!(view.unseen()[0].1, "premature", "{:?}", view.unseen());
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
        let r = h.d.key(&stale, "80x24/1");
        assert_invalid(
            r,
            "a page step whose top row is already on screen was taken",
        );
        assert!(h.view().sent("80x24").is_empty(), "{:?}", h.view().lines);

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
        h.d.key(&page, "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let reads: Vec<i64> = done_rx.try_iter().collect();
        let s = &h.view().samples("80x24")[0];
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
            h.d.key(&char_step('c'), "80x24/1").unwrap();
            late_rx.recv().unwrap();
            let r = if at_end {
                end_size(&mut h.d)
            } else {
                h.d.key(&char_step('d'), "80x24/2")
            };
            let view = h.view();
            assert_invalid(
                r,
                &format!(
                    "a doubled key kept (at the end: {at_end}): {:?}",
                    view.lines
                ),
            );
            let retracted = view.retracted();
            assert_eq!(retracted.len(), 1, "{retracted:?}");
            let r = &retracted[0];
            assert_eq!(r["id"], "80x24/1");
            assert_eq!(r["expected"], "> c");
            assert_eq!(r["retracted_state"]["editor"], "> cc");
            assert!(view.samples("80x24").is_empty());
            assert_eq!(
                view.sent("80x24"),
                ["80x24/1"],
                "the next input is not sent"
            );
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
        let (tx, rx) = Tx::new();
        h.live.receive_from(Some(rx));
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
        h.d.attach_line = h.d.phase_line;
        h.d.attach_start = Some(parts::mono_ns());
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
        match h.d.first_screen(small) {
            Err(e) => assert_eq!(e.to_string(), "the first screen did not settle within 5 s"),
            Ok(()) => panic!("a stable time was published: {:?}", h.view().lines),
        }
        let view = h.view();
        assert_eq!(
            view.kind("outcome").len(),
            1,
            "the first screen: {:?}",
            view.lines
        );
        let settles = view.kind("settle");
        assert_eq!(settles.len(), 1, "{settles:?}");
        assert_eq!(
            settles[0]["outcome"], "cap",
            "no quiet settle, no stable time: {settles:?}"
        );
        h.live.receive_from(None);
        stream.join().unwrap();
        h.close(std::thread::spawn(|| {}));
    }

    /// R-108: an input is sent as soon as its write succeeded: a signal after the TUI received it leaves it sent and
    /// interrupted.
    #[test]
    fn t10s2b_an_input_is_sent_when_its_write_succeeded() {
        let mut h = H::new("80x24", 2000, false);
        let term = h.live.term_flag();
        let fake = h.on_keys(move |key, _| {
            if key == b'u' {
                term.store(true, Ordering::SeqCst);
            }
        });
        let err = h.d.key(&char_step('u'), "80x24/1").unwrap_err();
        assert!(
            matches!(err.downcast_ref::<Stop>(), Some(Stop::Signal)),
            "{err}"
        );
        let view = h.view();
        assert_eq!(
            view.sent("80x24"),
            ["80x24/1"],
            "the written input is not sent"
        );
        assert_eq!(view.interrupted(), ["80x24/1"], "{:?}", view.lines);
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
        h.d.key(&char_step('a'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let reads: Vec<i64> = reads_rx.try_iter().collect();
        let s = &h.view().samples("80x24")[0];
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
            h.d.key(&char_step(c), &format!("80x24/{}", k + 1)).unwrap();
        }
        late_rx.recv().unwrap();
        assert_invalid(
            h.d.key(&char_step('c'), "80x24/4"),
            "the space's sample was kept",
        );
        let retracted = h.view().retracted();
        assert_eq!(retracted.len(), 1, "{retracted:?}");
        let r = &retracted[0];
        assert_eq!(r["id"], "80x24/3");
        // The expected line untrimmed (the cursor after it follows from the size and the line).
        assert_eq!(r["expected"], "> ab ", "{r}");
        let first = &r["first_seen"];
        assert_eq!(first["cursor"], json!([22, 5]), "{r}");
        assert_eq!(first["editor"], "> ab", "{r}");
        let retracted = &r["retracted_state"];
        assert_eq!(retracted["cursor"], json!([22, 4]), "{r}");
        assert_eq!(retracted["editor"], "> ab", "{r}");
        assert!(int(&retracted["index"]) > int(&first["index"]), "{r}");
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
            let master = h.live.master();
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
                    let view = h.view();
                    assert!(view.samples("180x24").is_empty(), "{why}: {:?}", view.lines);
                    assert_eq!(view.unseen()[0].1, "timeout", "{why}: {:?}", view.lines);
                }
                Some(n) => {
                    r.unwrap();
                    end_size(&mut h.d).unwrap();
                    let s = &h.view().samples("180x24")[0];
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
        let r = h.d.key(&char_step('q'), "80x24/1");
        assert_invalid(r, "the TUI's end after an input");
        let view = h.view();
        let input = &view.inputs()[0].0;
        assert!(
            view.kind("settle")
                .iter()
                .any(|l| l["of"] == input["seq"] && l["outcome"] == "eof"),
            "{:?}",
            view.lines
        );
        h.close(fake);
    }

    /// DC-T10S2B-OBS r4 P1 (replaces fix 2's R-310 test: the screen record is gone, every line's `mono_ns` is its
    /// write instant): a chunk's `out` line keeps the chunk's read time as `read_ns` beside its own stamp, taken after
    /// the parse, and the frame ends it held follow it.
    #[test]
    fn t10s2b_fix4_a_chunk_line_keeps_its_read_time_beside_its_parse_stamp() {
        let small = size("80x24");
        let mut h = H::new("80x24", 1000, false);
        let before = parts::mono_ns();
        let frames = h.d.feed(12_345, &editor(small, "z"));
        let view = h.view();
        let out = view.kind("out");
        let last = out.last().unwrap();
        assert_eq!(last["read_ns"], 12_345, "{last}");
        assert!(int(&last["mono_ns"]) >= before, "{last}");
        assert_eq!(
            frames.len(),
            view.lines
                .iter()
                .skip(usize::try_from(int(&last["seq"])).unwrap() + 1)
                .filter(|l| l["kind"] == "frame")
                .count()
        );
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
        h.d.feed(1_000, &tui.draw("", "", 1, None));
        let delta = tui.draw("", "q", 1, None);
        let cut = delta.iter().rposition(|&b| b == 0x1b).unwrap();
        assert_eq!(
            &delta[cut..],
            b"\x1b[23;4H",
            "{:?}",
            String::from_utf8_lossy(&delta)
        );
        h.d.awaiting = Some(99);
        let first = h.d.feed(2_000, &delta[..cut]);
        assert!(first.is_empty(), "{first:?}");
        let frames = h.d.feed(3_000, &delta[cut..]);
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert!(Predicate::Editor("q".into()).holds_at(&frames[0].0));
        let rows = h.view().frames();
        assert!(
            rows.iter().any(|r| r["read_ns"] == 3_000
                && r["mono_ns"] == frames[0].2
                && r["seq"] == frames[0].1
                && r["of"] == 99
                && r["cursor"] == json!([22, 3])),
            "no frame line at the visible instant: {rows:?}"
        );
        h.close(std::thread::spawn(|| {}));
    }

    /// [`run_over`] the editor's echo.
    fn whole_run(plan: &Value, delays: &[(&'static str, u64)]) -> (View, Value) {
        let small = size("80x24");
        let (view, report, _) = run_over(plan, delays, move |slave, _| {
            echo_on(slave, small, Some(ratatui_frame(small, "")))
        });
        (view, report)
    }

    /// A whole section over a scripted TUI on the slave (`fake`, given the run's directory; its child only holds the
    /// terminal: `setsid --ctty sleep`), then the driver's write-out and its file replay: (the journal, the driver's part
    /// of the replay, the run's directory).
    pub(super) fn run_over(
        plan: &Value,
        delays: &[(&'static str, u64)],
        fake: impl FnOnce(OwnedFd, &Path) -> std::thread::JoinHandle<()> + Send + 'static,
    ) -> (View, Value, tempfile::TempDir) {
        let small = size("80x24");
        let dir = tempfile::Builder::new()
            .prefix("t10s2bw-")
            .tempdir()
            .unwrap();
        let plan = plan.to_string().into_bytes();
        std::fs::write(dir.path().join(tui_env::PLAN), &plan).unwrap();
        std::fs::write(
            dir.path().join("tui-registered.json"),
            json!({"unit": "test.scope", "pid": 1, "start_time": 1}).to_string(),
        )
        .unwrap();
        let mut command = Command::new("setsid");
        command
            .args(["--ctty", "--wait", "sleep", "60"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (live, slave) = live(dir.path(), start_of(&plan, small, 2000), Some(command));
        for (kind, ms) in delays {
            let delay = Duration::from_millis(*ms);
            live.line_delay.borrow_mut().insert(kind, delay);
        }
        // A real TUI is started after the attach: what is read before it is none of its (FLAKE-128).
        let (store, at) = (live.store(), dir.path().to_owned());
        let fake = std::thread::spawn(move || {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while View::of(&store.journal()).kind("attach").is_empty() {
                if std::time::Instant::now() > end {
                    return; // the run says what it did not come to
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            fake(slave, &at).join().unwrap();
        });
        let ended = Section::new(live).unwrap().run();
        let mut child = live.take_child().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        fake.join().unwrap();
        let journal = dir.path().join(tui_env::JOURNAL);
        let output = Output {
            producer: Some("driver"),
            files: &[(tui_env::PTY, tui_env::PTY_NAME)],
            calls: tui_env::CALLS,
            report: None,
            statuses: [ended.code, 1],
            complete: true,
            pause: None,
            dry: &|calls, files, live, scan| {
                crate::tui_replay::dry(calls, &files[0], &plan, live, scan)
            },
        };
        let store = live.store();
        let token = b"synthetic-token-0123456789";
        let (out, exit) = proxy_env::append_line(store, &journal, "exit", |line| {
            let out = proxy_env::write_out_as(&output, store, token, dir.path(), &journal, line);
            let exit = out.exit.clone();
            (out, exit)
        });
        let (replayed, sources) = crate::tui_replay::replay(dir.path(), Some(7)).unwrap();
        let report = replayed.half();
        assert_eq!(sources.len(), 4, "{sources:?}");
        assert_eq!(ended.code, 0, "{}", report["journal"]);
        assert!(out.errors.is_empty() && matches!(exit, Ok(true)), "{out:?}");
        (View::of(&std::fs::read(journal).unwrap()), report, dir)
    }

    /// FLAKE-128: the scripted TUI draws only after the attach, as a real one does, however long the driver takes to it.
    #[test]
    fn t10s2b_the_scripted_tui_draws_after_the_attach() {
        let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a"}]}]);
        let (_, report) = whole_run(&plan, &[("attach", 50)]);
        assert_eq!(report["verdict"]["valid"], true, "{}", report["verdict"]);
    }

    /// B1: an input's visible time is the stamp of its first satisfying `frame` line, not the `out` line's and not the
    /// read time. With 60 ms between the two clock reads the replay's journal still equals the live one line for line,
    /// and every hit's frame stamp is 60 ms after its chunk's `out` stamp.
    #[test]
    fn t10s2b_r6b_a_delay_between_the_out_and_frame_stamps_replays_and_is_in_the_sample() {
        let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a"}, {"key": "backspace"}]}]);
        let (view, report) = whole_run(&plan, &[("frame", 60)]);
        assert_eq!(report["verdict"]["valid"], true, "{}", report["verdict"]);
        assert_eq!(report["journal"], json!(view.lines));
        let samples = view.samples("80x24");
        assert_eq!(samples.len(), 2, "{samples:?}");
        for s in &samples {
            let frame = view.line(&s["frame"]);
            let out = &view.lines[usize::try_from(int(&frame["seq"])).unwrap() - 1];
            assert_eq!(out["kind"], "out", "{s}");
            assert_eq!(s["visible_mono_ns"], frame["mono_ns"], "{s}");
            assert!(
                int(&frame["mono_ns"]) - int(&out["mono_ns"]) >= 60 * MS,
                "the frame line is stamped with the parse: {frame} {out}"
            );
            assert!(int(&s["latency_ns"]) >= 60 * MS, "{s}");
        }
    }

    /// R-1500 (Amendment 5 C7.3, B1): the stable time is `Settled::Quiet`'s value, the last `out` stamp before the quiet
    /// window, in the `settle` line, live and replayed. With 60 ms between the first screen's `out` and `frame` stamps
    /// the two clocks are apart: each settle line's value is the `out` stamp, 60 ms before the `frame` line's.
    #[test]
    fn t10s2b_r6b_fix1_the_settle_line_carries_the_last_out_stamp() {
        let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a"}, {"key": "backspace"}]}]);
        let (view, report) = whole_run(&plan, &[("frame", 60)]);
        assert_eq!(report["verdict"]["valid"], true, "{}", report["verdict"]);
        let settles = view.kind("settle");
        assert_eq!(settles.len(), 2, "{settles:?}");
        for settle in settles {
            let before = &view.lines[..usize::try_from(int(&settle["seq"])).unwrap()];
            let last = |kind: &str| {
                let line = before.iter().rev().find(|l| l["kind"] == kind).unwrap();
                int(&line["mono_ns"])
            };
            let (out, frame) = (last("out"), last("frame"));
            assert!(frame - out >= 60 * MS, "the two clocks are not apart");
            let at = usize::try_from(int(&settle["seq"])).unwrap();
            let replayed = &report["journal"][at]["stable_mono_ns"];
            assert_eq!(
                (&settle["stable_mono_ns"], replayed),
                (&json!(out), &json!(out)),
                "the settle line's stable time is not the last out stamp {out} (the frame line's is {frame})"
            );
        }
    }

    /// B1: the deadline is the visible time's, the first satisfying `frame` line's stamp: with the chunk read and its
    /// `out` line stamped within the 100 ms bound and the `frame` line 250 ms later, the input is late, not seen.
    #[test]
    fn t10s2b_r6b_the_deadline_is_checked_against_the_frame_stamp() {
        let small = size("80x24");
        let mut h = H::new("80x24", 100, true);
        let fake = h.echo(small);
        h.live
            .line_delay
            .borrow_mut()
            .insert("frame", Duration::from_millis(250));
        h.d.key(&char_step('q'), "80x24/1").unwrap();
        end_size(&mut h.d).unwrap();
        let view = h.view();
        let input = view.kind("input")[0].clone();
        let outcome = view.kind("outcome")[0].clone();
        let frame = view.line(&outcome["of"]).clone();
        let out = &view.lines[usize::try_from(int(&frame["seq"])).unwrap() - 1];
        assert_eq!(
            (&out["kind"], &frame["kind"]),
            (&json!("out"), &json!("frame"))
        );
        let bound = int(&input["mono_ns"]) + 100 * MS;
        assert!(
            int(&out["mono_ns"]) <= bound && int(&frame["mono_ns"]) > bound,
            "the stamps do not straddle the deadline: {input} {out} {frame}"
        );
        assert_eq!(outcome["status"], "late", "{outcome}");
        assert!(view.samples("80x24").is_empty());
        h.close(fake);
    }

    /// B9: the generated plan written as a plan file reads back as the same plan; a plan whose bytes, strings or typed
    /// lines hold the token is refused, one that does not is not.
    #[test]
    fn t10s2b_r6b_a_plan_file_reads_back_and_holds_no_token() {
        let plan = default_plan(&[size("80x24"), size("180x40")], 20, true);
        assert_eq!(parse_plan(&plan_value(&plan)).unwrap(), plan);
        let all = json!([{"size": "80x24", "resize_hold_ms": 5, "steps": [
            {"key": "char", "text": "a", "hold_ms": 7, "double": true, "require": true},
            {"key": "page_up", "row": 1, "top": "t"}, {"key": "page_down", "row": 2, "top": "u"},
            {"key": "ctrl_j"}, {"key": "backspace"}, {"key": "enter"}]}]);
        assert_eq!(plan_value(&parse_plan(&all).unwrap()), all);
        let token = b"synthetic-token-0123456789";
        let check = |v: &Value| {
            plan_holds(token, v.to_string().as_bytes(), v)
                || plan_types(token, &parse_plan(v).unwrap())
        };
        assert!(!check(&all));
        let typed: Vec<Value> = std::str::from_utf8(token)
            .unwrap()
            .chars()
            .map(|c| json!({"key": "char", "text": c.to_string()}))
            .collect();
        assert!(check(&json!([{"size": "80x24", "steps": typed}])));
        let top = format!("row {}", std::str::from_utf8(token).unwrap());
        assert!(check(
            &json!([{"size": "80x24", "steps": [{"key": "page_up", "row": 1, "top": top}]}])
        ));
    }
}

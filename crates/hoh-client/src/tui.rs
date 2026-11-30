//! `hoh` with a terminal on stdin and stdout: the Workspace shell (REQ-001; ADR-014; docs/adr/ADR-031.md decision 13).
//! Signals are registered first; bare `hoh` then refuses an invalid configuration (78) and ensures the project's host
//! on a worker thread while it looks at the signal flags (a host that cannot be had is 69), lists every run, and only
//! then changes the terminal, so a SIGTERM, SIGHUP or SIGINT at any point after that restores it. The draw thread waits
//! for input in poll(2), in short slices, looks at the signal flags between them, reads only what poll said is there
//! and decodes it itself (`input`). Command HTTP (`POST /v1/commands`) runs on one worker thread ([`worker`]); the
//! draw thread never waits on it and never joins it (ADR-041 S4, decision 30). It ends when the terminal hangs up.
//! Opening, listing, attaching and leaving write nothing (E11); leaving only closes this client.

mod app;
mod editor;
mod fold;
mod history;
mod input;
mod settings;
mod terminal;
#[cfg(test)]
mod tests;
mod worker;

use crate::client::{Failure, HostInfo};
use crate::exit::{ClientEvent, Ending, exit_code};
use crate::signals::State;
use app::{App, Exit, InputsPageRequest, Outcome, Request};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rustix::event::{PollFd, PollFlags, Timespec};
use serde_json::{Value, json};
use std::io::Stdin;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// How long one wait for input lasts before the signal flags are looked at again (a signal also ends it early).
const TICK: Duration = Duration::from_millis(100);

/// How long the loop waits for more after a lone ESC: then it is the Esc key.
const ESC_WAIT: Duration = Duration::from_millis(30);

/// How long the loop waits for the rest of a begun sequence (`ESC [`, a paste marker, a character in pieces), which
/// a slow link may split: then what came is settled (M1T08R-20). A signal still ends the wait at once.
const SEQUENCE_WAIT: Duration = Duration::from_millis(500);

/// What ended the loop.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Left(Exit),
    Signal(usize),
}

fn code(event: ClientEvent) -> u8 {
    exit_code(Ending::Client(event)).unwrap_or(1)
}

fn signal_code(signal: usize) -> u8 {
    crate::signals::code(signal)
}

/// What a wait of the shell answered, or that a signal ended it (docs/adr/ADR-031.md, 设计修正（客户端信号）, rule 3):
/// the loop then ends at its next look.
fn waited<T>(answer: Result<Result<T, String>, u8>) -> Result<T, String> {
    answer.unwrap_or_else(|code| Err(format!("收到信号（{code}）")))
}

/// The project's host as the shell talks to it: the one found last, which a host started again (another token)
/// replaces for the shell and its link (M2T06R-04).
pub struct Conn {
    host: Arc<std::sync::Mutex<HostInfo>>,
    project: PathBuf,
}

impl Conn {
    fn new(project: &Path, host: HostInfo) -> Conn {
        Conn {
            host: Arc::new(std::sync::Mutex::new(host)),
            project: project.to_path_buf(),
        }
    }

    fn host(&self) -> HostInfo {
        current(&self.host)
    }

    /// GET `path`, once more from the host found again when it does not answer or no longer knows the token; the
    /// client's signal state looked at while it waits.
    fn get(&self, path: &str) -> Result<crate::client::Reply, String> {
        let (project, host, path) = (self.project.clone(), self.host.clone(), path.to_owned());
        waited(crate::signals::wait(move || {
            get_from(&project, &host, &path)
        }))
    }

    /// Every run of the host (every page); the client's signal state looked at while it waits.
    fn runs(&self) -> Result<Vec<Value>, Failure> {
        let host = self.host();
        crate::signals::wait(move || crate::client::runs(&host))
            .unwrap_or_else(|code| Err(Failure::unreachable(format!("收到信号（{code}）"))))
    }

    /// One page of persisted input states (`GET /v1/runs/{run_id}/inputs`, CR-028 C3).
    fn inputs_page(
        &self,
        run_id: &str,
        watermark: Option<i64>,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<hoh_core::persistence::InputsPage, Failure> {
        let (project, host, run_id, cursor) = (
            self.project.clone(),
            self.host.clone(),
            run_id.to_owned(),
            cursor.map(str::to_owned),
        );
        match crate::signals::wait(move || {
            let first = crate::client::inputs_page(
                &current(&host),
                &run_id,
                watermark,
                limit,
                cursor.as_deref(),
            );
            match first {
                Ok(page) => Ok(page),
                Err(ref f) if f.status == Some(403) => {
                    let found = again(&project, &host)?;
                    crate::client::inputs_page(&found, &run_id, watermark, limit, cursor.as_deref())
                }
                Err(other) => Err(other),
            }
        }) {
            Ok(result) => result,
            Err(_) => Err(Failure::unreachable("信号中断了输入历史读取")),
        }
    }

    /// The link to run `run_id`. A fresh reader replays from seq 0 (REQ-005: attach sees
    /// events committed before it subscribed; the anchor resolves those folded blocks).
    /// `snapshot_h` is the inputs snapshot and the stale watermark, not this cursor.
    /// A reconnect asks for `after = last - 1` so the boundary event is delivered again
    /// and the shell drops `seq <= last` (ADR-041 S4, decision 31).
    fn link(&self, run_id: &str, snapshot_h: i64) -> Link {
        let (send, events) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (host, run_id, stop) = (self.host.clone(), run_id.to_owned(), stop.clone());
            let project = self.project.clone();
            std::thread::spawn(move || {
                let mut last = 0i64;
                let mut up = false;
                // H is recorded on the shell for the inputs page and the stale watermark.
                // This cursor starts at 0 so committed events are folded; a later pass uses
                // the last applied seq, not H (REQ-005, ADR-041 decision 31).
                let _ = snapshot_h;
                // One debug drop per reader. `remove_var` is unsafe on edition 2024; this flag is the one-shot.
                let mut drop_armed = true;
                let mut trace = received_trace();
                while !stop.load(Ordering::SeqCst) {
                    let after = if last > 0 { last.saturating_sub(1) } else { 0 };
                    let mut stream =
                        match crate::client::Events::open(&current(&host), &run_id, after) {
                            Ok(stream) => stream,
                            Err(error)
                                if error.status == 409
                                    || error.status == 410
                                    || error.code == "CONFLICT"
                                    || error.code == "CURSOR_EXPIRED" =>
                            {
                                let _ = send.send(Got::Conflict(format_stream_open(&error)));
                                return;
                            }
                            Err(_) => {
                                // A failure before the stream has been up is the existing retry, not stale.
                                if up {
                                    up = false;
                                    let _ = send.send(Got::Down);
                                }
                                std::thread::sleep(Duration::from_millis(500));
                                let _ = again(&project, &host);
                                continue;
                            }
                        };
                    up = true;
                    if send.send(Got::Up).is_err() {
                        return;
                    }
                    let mut dropped = false;
                    while !stop.load(Ordering::SeqCst) {
                        match stream.next() {
                            Ok(Some(event)) => {
                                if let Some(trace) = trace.as_mut() {
                                    use std::io::Write as _;
                                    let _ = writeln!(trace, "{}", event["seq"]);
                                }
                                let seq = event["seq"].as_i64().unwrap_or(last);
                                last = seq.max(last);
                                if send.send(Got::Event(event)).is_err() {
                                    return;
                                }
                                if drop_armed && debug_drop_after_seq(seq) {
                                    drop_armed = false;
                                    dropped = true;
                                    up = false;
                                    let _ = send.send(Got::Down);
                                    break;
                                }
                            }
                            Ok(None) => {}
                            // An event that cannot be read is never skipped (docs/adr/ADR-031.md decision 10).
                            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                                let _ = send.send(Got::Unreadable(e.to_string()));
                                return;
                            }
                            Err(_) => {
                                up = false;
                                let _ = send.send(Got::Down);
                                break;
                            }
                        }
                    }
                    if dropped {
                        debug_hold_link();
                    }
                }
            });
        }
        Link {
            host: self.host.clone(),
            project: self.project.clone(),
            run_id: run_id.to_owned(),
            events,
            stop,
        }
    }
}

fn format_stream_open(error: &crate::client::StreamOpenError) -> String {
    let mut line = format!("SSE {} {} {}", error.status, error.code, error.message);
    if let Some(watermark) = error.snapshot_watermark {
        line.push_str(&format!(" snapshot_watermark={watermark}"));
    }
    line
}

/// Debug builds only: `HOH_DEBUG_TUI_DROP_AFTER_SEQ` names the seq after which the reader closes once.
fn debug_drop_after_seq(seq: i64) -> bool {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("HOH_DEBUG_TUI_DROP_AFTER_SEQ")
        && raw.trim().parse::<i64>().ok() == Some(seq)
    {
        return true;
    }
    let _ = seq;
    false
}

/// Debug builds only: after a debug drop, `HOH_DEBUG_TUI_LINK_GATE` holds the reader until the file is gone.
/// A missing file is waited for up to 30 s, then while it exists. A natural disconnect does not call this.
fn debug_hold_link() {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_LINK_GATE") {
        let path = PathBuf::from(path);
        if !path.exists() {
            let started = std::time::Instant::now();
            while !path.exists() && started.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        while path.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// What a link's reader thread hands the shell.
enum Got {
    /// An event of the run.
    Event(Value),
    /// An event whose data could not be read, as the error names it (its SSE id): the reader follows no further.
    Unreadable(String),
    /// The stream is open. The shell may clear stale once it has caught the host watermark.
    Up,
    /// The stream that had been up is down. The draft stays; the status shows stale.
    Down,
    /// SSE 409 or a parsed 410. Shown once. The reader does not reopen and does not POST.
    Conflict(String),
}

/// A run the shell is attached to (docs/adr/ADR-021.md decision 10): its host, its id, and its events as a reader
/// thread receives them over the host's socket. The host is the one found last: a host started again (another token)
/// is found again by the reader and by the commands, which go on after the last event and with the same key
/// (M2T06R-04).
pub struct Link {
    host: Arc<std::sync::Mutex<HostInfo>>,
    project: PathBuf,
    run_id: String,
    events: std::sync::mpsc::Receiver<Got>,
    /// Ends the reader thread (it looks between reads, at least every 200 ms).
    stop: Arc<AtomicBool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Link {
    fn host(&self) -> HostInfo {
        current(&self.host)
    }

    /// GET `path` from the run's host; once more from the host found again when it does not answer or no longer
    /// knows the token; the client's signal state looked at while it waits.
    fn get(&self, path: &str) -> Result<crate::client::Reply, String> {
        let (project, host, path) = (self.project.clone(), self.host.clone(), path.to_owned());
        waited(crate::signals::wait(move || {
            get_from(&project, &host, &path)
        }))
    }
}

/// What the shell's input needs of its run's host (docs/adr/ADR-031.md decision 13): the run as getRun shows it and
/// the commands; a script in the tests.
pub(crate) trait Port {
    /// The run (getRun), `None` when the host has no such run.
    fn run(&self) -> Result<Option<Value>, Failure>;
    /// Submit a command (`client::submit`): the accepted body, or why not.
    fn submit(&self, command: Value) -> Result<Value, Failure>;
}

impl Port for Link {
    fn run(&self) -> Result<Option<Value>, Failure> {
        match self.get(&format!("/v1/runs/{}", crate::client::encode(&self.run_id))) {
            Ok(reply) if reply.status == 200 => Ok(Some(reply.json())),
            Ok(reply) if reply.status == 404 => Ok(None),
            Ok(reply) => Err(Failure::unreachable(format!(
                "the host answered {}",
                reply.status
            ))),
            Err(e) => Err(Failure::unreachable(e)),
        }
    }

    fn submit(&self, command: Value) -> Result<Value, Failure> {
        crate::client::submit(&self.project, &self.host(), command)
    }
}

/// The worker's port. It talks to the host directly and does not consult the draw thread's signal flags:
/// `signals::wait` would stall this thread on the same HTTP the draw loop must stay free of.
struct CmdPort {
    project: PathBuf,
    host: Arc<std::sync::Mutex<HostInfo>>,
    run_id: String,
}

impl Port for CmdPort {
    fn run(&self) -> Result<Option<Value>, Failure> {
        match get_from(
            &self.project,
            &self.host,
            &format!("/v1/runs/{}", crate::client::encode(&self.run_id)),
        ) {
            Ok(reply) if reply.status == 200 => Ok(Some(reply.json())),
            Ok(reply) if reply.status == 404 => Ok(None),
            Ok(reply) => Err(Failure::unreachable(format!(
                "the host answered {}",
                reply.status
            ))),
            Err(e) => Err(Failure::unreachable(e)),
        }
    }

    fn submit(&self, command: Value) -> Result<Value, Failure> {
        crate::client::submit(&self.project, &current(&self.host), command)
    }
}

/// What became of an input: what to say now, and the SendInput's command whose acceptance event is to be said
/// when it comes.
#[derive(Debug, Default)]
pub(crate) struct Sent {
    pub said: Vec<String>,
    pub awaiting: Option<String>,
}

/// Enter while attached (docs/adr/ADR-031.md decisions 13 and 16, the same as `hoh -p --resume`): SendInput{text,
/// target_role: null, REPLY} at the run's revision (read again while it is stale), then, when the run was
/// INCOMPLETE, ResumeRun at the revision the input left. A resume refused because the run's stop still holds names
/// that stop; any refusal is said with its code.
///
/// Tests call this when they do not care which id is minted. The product loop uses [`input_to`]
/// so the id bound on the draw thread is the one the first POST sends.
#[cfg(test)]
pub(crate) fn input(port: &impl Port, run_id: &str, text: &str) -> Sent {
    input_to(port, run_id, text, None, None)
}

fn input_to(
    port: &impl Port,
    run_id: &str,
    text: &str,
    role: Option<&str>,
    command_id: Option<&str>,
) -> Sent {
    let said = |line: String| Sent {
        said: vec![line],
        awaiting: None,
    };
    let run = match port.run() {
        Ok(Some(run)) => run,
        Ok(None) => return said(format!("输入未发送：没有 Run {run_id}")),
        Err(f) => return said(format!("输入未发送：{}：{}", f.code, f.message)),
    };
    let read = || port.run();
    if let Some(role) = role
        && !run["projection"]["team"].as_array().is_some_and(|members| {
            members
                .iter()
                .any(|m| m["role"] == role && m["agent"].is_string() && m["removed"] != true)
        })
    {
        return said(format!("输入未发送：目标职位 {role} 当前未绑定"));
    }
    let initial_revision = debug_sendinput_revision(run["revision"].as_i64().unwrap_or_default());
    // Only the first attempt keeps the id the draw thread already bound. A stale
    // revision builds a new command and `submit` mints a new UUID (AC-010-02).
    // `fresh` takes `Fn`, so the one-shot id sits in a cell.
    let preset = std::cell::Cell::new(command_id.map(str::to_owned));
    let accepted = match crate::client::fresh(
        |mut command| {
            if let Some(id) = preset.take() {
                command["command_id"] = json!(id.clone());
                command["idempotency_key"] = json!(id);
            }
            trace_command(command["kind"].as_str().unwrap_or(""));
            port.submit(command)
        },
        read,
        run_id,
        initial_revision,
        |revision| {
            json!({
                "expected_revision": revision,
                "kind": "SendInput",
                "run_id": run_id,
                "payload": {"text": text, "target_role": role, "input_kind": if role.is_some() { "STEER" } else { "REPLY" }},
            })
        },
    ) {
        Ok(accepted) => accepted,
        Err(f) => return said(input_refusal(&f)),
    };
    let mut sent = Sent {
        said: Vec::new(),
        awaiting: accepted["command_id"].as_str().map(str::to_owned),
    };
    if run["state"] == "INCOMPLETE" {
        match crate::client::fresh(
            |command| {
                trace_command(command["kind"].as_str().unwrap_or(""));
                port.submit(command)
            },
            read,
            run_id,
            accepted["revision"].as_i64().unwrap_or_default(),
            |revision| {
                json!({
                    "expected_revision": revision,
                    "kind": "ResumeRun",
                    "run_id": run_id,
                    "payload": {"reason": "TUI"},
                })
            },
        ) {
            Ok(_) => sent.said.push("ResumeRun 已受理".to_owned()),
            Err(f) if crate::prompt::still_stopped(&f) => sent.said.push(format!(
                "Run 未恢复：使它停下的预算或期限仍耗尽（{}）；本版本没有提高预算或期限的入口，续做剩余需求请新建 Run",
                crate::prompt::stop_of(&f)
            )),
            Err(f) => sent
                .said
                .push(format!("ResumeRun 未受理：{}：{}", f.code, f.message)),
        }
    }
    sent
}

fn current(host: &std::sync::Mutex<HostInfo>) -> HostInfo {
    host.lock()
        .map_or_else(|p| p.into_inner().clone(), |h| h.clone())
}

/// GET `path` from `host`; once more from the host found again when it does not answer or no longer knows the token.
fn get_from(
    project: &Path,
    host: &std::sync::Mutex<HostInfo>,
    path: &str,
) -> Result<crate::client::Reply, String> {
    match crate::client::call(&current(host), "GET", path, None) {
        Ok(reply) if reply.status != 403 => return Ok(reply),
        _ => {}
    }
    let found = again(project, host).map_err(|f| format!("{}: {}", f.code, f.message))?;
    crate::client::call(&found, "GET", path, None).map_err(|e| e.to_string())
}

/// The project's host found (or started) again, kept for the link.
fn again(project: &Path, host: &std::sync::Mutex<HostInfo>) -> Result<HostInfo, Failure> {
    let found = crate::client::ensure(project)?;
    match host.lock() {
        Ok(mut h) => *h = found.clone(),
        Err(p) => *p.into_inner() = found.clone(),
    }
    Ok(found)
}

/// `hoh attach` with a terminal: the shell bound to `run` (getRun's answer) of `host`, with the signal `state` the
/// attach registered before it waited for the host; the exit code. A signal that came before ends it before the
/// terminal changes. Leaving, by the choice or a signal, only closes this client (REQ-043 behaviour 6).
pub fn attach(project: &Path, host: HostInfo, run: &Value, state: &State) -> u8 {
    if let Some(code) = state.received() {
        return code;
    }
    let run_id = run["run_id"].as_str().unwrap_or_default().to_owned();
    let label = run["projection"]["label"]
        .as_str()
        .or(run["state"].as_str())
        .unwrap_or_default()
        .to_owned();
    let conn = Conn::new(project, host);
    // The runs for the top bar's baseline (docs/adr/ADR-031.md decision 13); a signal while they are read ends it
    // with its code.
    let runs = match conn.runs() {
        Ok(runs) => runs,
        Err(failure) => {
            return state
                .received()
                .unwrap_or_else(|| crate::session::fail(&failure));
        }
    };
    let mut app = App::open(project);
    app.list(&runs);
    let snapshot_h = run["watermark"].as_i64().unwrap_or(0);
    let link = conn.link(&run_id, snapshot_h);
    app.attach(&run_id, &label);
    app.bind_snapshot(snapshot_h);
    app.projection(run);
    load_inputs_history(&mut app, &conn, run);
    app.tracking(&run["projection"]["degraded_tracking"]);
    run_with(app, state, &conn, Some(link))
}

/// `hoh attach` with no run named, several not ended and a terminal (docs/adr/ADR-031.md decision 12): the shell with
/// the selector of the runs not ended among `runs` (list_runs' items, every page) open; the run chosen is attached,
/// Esc or the Ctrl+C choice "脱离" leaves with 0. `state` as [`attach`]'s.
pub fn pick(project: &Path, host: HostInfo, runs: &[Value], state: &State) -> u8 {
    if let Some(code) = state.received() {
        return code;
    }
    let conn = Conn::new(project, host);
    let mut app = App::open(project);
    app.list(runs);
    app.pick();
    run_with(app, state, &conn, None)
}

/// Bare `hoh`: the shell for the project at `project`, unattached; the exit code (docs/adr/ADR-031.md decision 13).
/// Its signal state is registered before anything else and its exit consults it (the design correction, rules 1 and
/// 2); being the shell from the start, it ends on a signal without a word, as the shell does.
pub fn run(project: &Path) -> u8 {
    let state = match crate::signals::register() {
        Ok(state) => state,
        Err(code) => return code,
    };
    state.mark_said();
    let code = open(state, project);
    state.exit(code, "")
}

fn open(state: &State, project: &Path) -> u8 {
    // Before the terminal changes and before any host (REQ-001 failure mode 4).
    if let Err(e) = hoh_core::config::load(project) {
        say!("hoh：配置无效，没有连接或启动 host：{e}");
        return code(ClientEvent::Config);
    }
    let (host, runs) = match connect(project, state) {
        Ok(found) => found,
        Err(code) => return code,
    };
    // A signal that came while the runs were read ends it before the terminal changes.
    if let Some(code) = state.received() {
        return code;
    }
    let conn = Conn::new(project, host);
    let mut app = App::open(project);
    app.list(&runs);
    run_with(app, state, &conn, None)
}

/// The project's host (ensured: found, or started and waited for) and every run of it, while the client looks at its
/// signal `state` (the design correction, rule 3): a signal ends the wait with its code and the terminal untouched; a
/// host that cannot be had or read is said on stderr, with its code (69; 78 for a refused location).
fn connect(project: &Path, state: &State) -> Result<(HostInfo, Vec<Value>), u8> {
    let dir = project.to_path_buf();
    let found = state.wait(move || {
        crate::client::ensure(&dir)
            .and_then(|host| crate::client::runs(&host).map(|runs| (host, runs)))
    })?;
    found.map_err(|failure| crate::session::fail(&failure))
}

fn run_with(mut app: App, state: &State, conn: &Conn, mut link: Option<Link>) -> u8 {
    // The shell only restores the terminal: nothing else says a signal (the design correction, rule 2).
    state.mark_said();
    let (signal, resized) = (state.signal(), state.resized());
    terminal::restore_on_panic();
    let (guard, entered) = terminal::enter();
    let end = entered.and_then(|()| event_loop(&mut app, signal, resized, conn, &mut link));
    drop(link);
    terminal::debug_restore_gate();
    let restored = guard.finish();
    // Loaded after the restore: a signal that came while restoring decides too (M1T08R-06).
    let (code, message) = outcome(end, restored, signal.load(Ordering::SeqCst));
    if let Some(message) = message {
        terminal::settle();
        say!("hoh：{message}");
    }
    code
}

/// The exit code of a way out and what to say on stderr (ADR-014 decision 3): a received signal decides the code on
/// every path (a hangup also makes the terminal fail; one may come while a detach is restored); otherwise a failing
/// terminal or a restore that did not complete is 74, never 0.
fn outcome(
    end: std::io::Result<End>,
    restored: std::io::Result<()>,
    signal: usize,
) -> (u8, Option<String>) {
    let not_restored = restored
        .err()
        .map(|e| format!("终端未能恢复：{e}；可运行 stty sane 或 reset"));
    let signal = match end {
        Ok(End::Signal(sig)) => sig,
        _ => signal,
    };
    if signal != 0 {
        return (signal_code(signal), not_restored);
    }
    match end {
        Ok(End::Signal(_)) => (signal_code(signal), not_restored),
        Ok(End::Left(Exit::Detach | Exit::Pause | Exit::Cancel)) => match not_restored {
            None => (0, None),
            Some(m) => (code(ClientEvent::TerminalIo), Some(m)),
        },
        Err(e) => (
            code(ClientEvent::TerminalIo),
            Some(match not_restored {
                None => format!("终端读写失败，TUI 已退出：{e}"),
                Some(m) => format!("终端读写失败，TUI 已退出：{e}；{m}"),
            }),
        ),
    }
}

/// The attached run's events received so far, shown and counted; a run event also refreshes its label. An event that
/// could not be read is said with its SSE id, and that no event after it is followed (docs/adr/ADR-031.md decision 10).
#[cfg(test)]
fn take_events(app: &mut App, link: &Link) -> bool {
    take_events_until(app, link, || false)
}

/// Like [`take_events`], but returns before the next event when `yield_now` is true so a waiting
/// key is handled before another synchronous getRun.
fn take_events_until(app: &mut App, link: &Link, yield_now: impl Fn() -> bool) -> bool {
    // A key already in the kernel buffer must not wait behind this batch's getRun.
    if yield_now() {
        return false;
    }
    let mut any = false;
    while let Ok(got) = link.events.try_recv() {
        any = true;
        match got {
            Got::Up => {
                app.mark_stream_up();
                // A failed read must not clear stale against the watermark from before the gap.
                // A waiting key skips that getRun; the next idle turn refreshes.
                if !yield_now() && (!app.is_stale() || refresh_host_watermark(app, link)) {
                    app.maybe_clear_stale();
                }
            }
            Got::Down => app.mark_stale(),
            Got::Conflict(text) => app.say(text),
            Got::Unreadable(why) => {
                app.say(format!("{why}；之后的事件不再跟随（脱离后重新附着可再试）"));
            }
            Got::Event(event) => {
                let stale = app.is_stale();
                let applied = app.event(&event);
                // Ctrl+C or PageUp arrived while this event was queued. Apply it locally and
                // let the draw loop read the key before getRun (ADR-041 decision 30).
                if yield_now() {
                    break;
                }
                // Stale clears only against a watermark read after the gap. A failed read keeps it.
                let mut fresh = !stale;
                if applied {
                    if let Ok(reply) =
                        link.get(&format!("/v1/runs/{}", crate::client::encode(&link.run_id)))
                        && reply.status == 200
                    {
                        let run = reply.json();
                        if let Some(label) = run["projection"]["label"].as_str() {
                            app.relabel(label);
                        }
                        app.projection(&run);
                        let conn = Conn {
                            project: link.project.clone(),
                            host: link.host.clone(),
                        };
                        load_inputs_history(app, &conn, &run);
                        app.tracking(&run["projection"]["degraded_tracking"]);
                        fresh = true;
                    }
                } else if stale {
                    // A replay or a non-run event still learns the new watermark.
                    // This path does not refetch inputs or replace the snapshot.
                    fresh = refresh_host_watermark(app, link);
                }
                if fresh {
                    app.maybe_clear_stale();
                }
            }
        }
        // A key already waiting (Ctrl+C during an event storm) is handled before the next getRun.
        if yield_now() {
            break;
        }
    }
    any
}

/// GET the attached run and store its watermark. Not a command POST.
fn refresh_host_watermark(app: &mut App, link: &Link) -> bool {
    if let Ok(reply) = link.get(&format!("/v1/runs/{}", crate::client::encode(&link.run_id)))
        && reply.status == 200
        && let Some(watermark) = reply.json()["watermark"].as_i64()
    {
        app.set_host_watermark(watermark);
        return true;
    }
    false
}

/// Pause or Cancel is a submission (M4A-254). The host's line is that exchange's outcome.
/// `line` is already the worker's result: this runs on the draw thread and does not submit.
fn control(app: &mut App, kind: &str, line: String) {
    let label = match kind {
        "PauseRun" => "暂停",
        "CancelRun" => "取消任务",
        other => other,
    };
    let id = app.open_control(label);
    app.outcome(&id, said_outcome(line));
}

/// `未接受` for a pre-acceptance 503, `未受理` otherwise (ADR-041 S4, decisions 34 and 35).
fn refusal_mark(failure: &Failure) -> &'static str {
    if failure.status == Some(503) {
        "未接受"
    } else {
        "未受理"
    }
}

/// SendInput refusal. `STORAGE_LOW_SPACE` names the three byte counts and is not a generic 503.
fn input_refusal(failure: &Failure) -> String {
    if failure.status == Some(503) && failure.code == "STORAGE_LOW_SPACE" {
        let available = failure.details["available_bytes"].as_u64().unwrap_or(0);
        let required = failure.details["required_bytes"].as_u64().unwrap_or(0);
        let min_free = failure.details["min_free_bytes"].as_u64().unwrap_or(0);
        format!(
            "输入未接受：STORAGE_LOW_SPACE：{} available={available} required={required} min_free={min_free}",
            failure.message
        )
    } else if failure.status == Some(503) {
        format!("输入未接受：{}：{}", failure.code, failure.message)
    } else {
        format!("输入未受理：{}：{}", failure.code, failure.message)
    }
}

/// Send PauseRun or CancelRun for the attached run at its current revision (once more on a stale one).
fn control_line(port: &impl Port, run_id: &str, kind: &str) -> String {
    let mut said = String::new();
    for _ in 0..2 {
        let revision = match port.run() {
            Ok(Some(run)) => run["revision"].as_i64().unwrap_or(0),
            Ok(None) => return format!("{kind} 未发送：没有 Run {run_id}"),
            Err(failure) => {
                return format!("{kind} 未发送：{}：{}", failure.code, failure.message);
            }
        };
        let command = serde_json::json!({
            "expected_revision": revision,
            "kind": kind,
            "run_id": run_id,
            "payload": {"reason": "TUI"},
        });
        trace_command(kind);
        match port.submit(command) {
            Ok(_) => return format!("{kind} 已受理"),
            Err(failure) if failure.code == "STALE_REVISION" => {
                said = format!(
                    "{kind} {}：{}：{}",
                    refusal_mark(&failure),
                    failure.code,
                    failure.message
                );
            }
            Err(failure) => {
                return format!(
                    "{kind} {}：{}：{}",
                    refusal_mark(&failure),
                    failure.code,
                    failure.message
                );
            }
        }
    }
    said
}

/// A line `input` already composed. A refusal is an error on the submission; an acceptance is an answer.
fn said_outcome(line: String) -> Outcome {
    const MARKS: &[&str] = &[
        "未发送",
        "未接受",
        "未受理",
        "未恢复",
        "未切换",
        "未能",
        "未提交",
        "未应用",
    ];
    if MARKS.iter().any(|mark| line.contains(mark)) {
        let title = line.split('：').next().unwrap_or(line.as_str()).to_owned();
        Outcome::error(title, line)
    } else {
        Outcome::answer(line)
    }
}

/// Do what Enter or the selector asked that does not POST a command (attach, resolve a target).
/// Command HTTP is [`execute`], on the worker. Every result still goes through [`App::outcome`]
/// (ADR-041 DC-M4T02d). A follow-up `InputTo` stays queued for the draw loop to enqueue; this
/// does not submit it.
fn perform(
    app: &mut App,
    conn: &Conn,
    link: &mut Option<Link>,
    exchange_id: &str,
    request: Request,
) {
    match request {
        Request::Attach(run_id) => match attach_to(app, conn, link, &run_id) {
            Ok(()) => app.outcome(exchange_id, Outcome::answer(format!("已附着 Run {run_id}"))),
            Err(why) => app.outcome(
                exchange_id,
                Outcome::error("未能附着", format!("未能附着 Run {run_id}：{why}")),
            ),
        },
        Request::ResolveTarget {
            name,
            text,
            draft,
            role_only,
        } => match link.as_ref().map(|l| l.run()) {
            Some(Ok(Some(run))) => {
                app.projection(&run);
                load_inputs_history(app, conn, &run);
                app.target(exchange_id, &name, &text, &draft, role_only);
            }
            Some(Err(f)) => {
                app.discard_unsent_draft();
                app.outcome(
                    exchange_id,
                    Outcome::error(
                        "输入未发送",
                        format!("输入未发送：{}：{}", f.code, f.message),
                    ),
                );
            }
            _ => {
                app.discard_unsent_draft();
                app.outcome(
                    exchange_id,
                    Outcome::error("输入未发送", "输入未发送：没有附着的 Run"),
                );
            }
        },
        other => apply_unattached(app, conn, exchange_id, other),
    }
}

/// A command that needs an attached run reached the draw thread with no link. Say so. Do not POST.
fn apply_unattached(app: &mut App, conn: &Conn, exchange_id: &str, request: Request) {
    match request {
        Request::SetMode(_) | Request::CycleMode => {
            set_mode(app, conn, exchange_id, "", None, None);
        }
        Request::Answer {
            question_id,
            choice,
        } => {
            answer_question(app, conn, exchange_id, &question_id, &choice, None, None);
        }
        Request::RejectDraft { question_id, .. } => {
            answer_question(app, conn, exchange_id, &question_id, "reject", None, None);
        }
        Request::Input(_) | Request::InputTo { .. } => deliver_input(app, exchange_id, None),
        Request::Start { .. } => app.outcome(
            exchange_id,
            Outcome::error("未提交", "未提交：没有可提交的目标"),
        ),
        Request::Attach(_) | Request::ResolveTarget { .. } => {}
    }
}

/// Record one input's worker result. `None` means there was no attached run, so nothing was sent.
fn deliver_input(app: &mut App, exchange_id: &str, sent: Option<Sent>) {
    let Some(sent) = sent else {
        app.release_submit_hold();
        app.outcome(
            exchange_id,
            Outcome::error("输入未发送", "输入未发送：没有附着的 Run"),
        );
        return;
    };
    // 202 wins over a later ResumeRun refusal: the input itself was accepted.
    if sent.awaiting.is_some() {
        app.accept_held_draft();
    } else if sent.said.iter().any(|line| line.contains("未接受")) {
        // Drop the optimistic `你：` before the refusal is recorded, so it is a notice.
        app.restore_unaccepted_draft();
    } else {
        app.release_submit_hold();
    }
    if let Some(command) = sent.awaiting {
        app.bind_command(exchange_id, &command);
    }
    for line in sent.said {
        app.outcome(exchange_id, said_outcome(line));
    }
}

/// Record a SetMode the worker already submitted. A stale `expected_revision` is one refusal and does not
/// submit again (AC-010-02). `None` means there was no attached run.
fn set_mode(
    app: &mut App,
    conn: &Conn,
    exchange_id: &str,
    mode: &str,
    result: Option<Result<Value, Failure>>,
    run: Option<Value>,
) {
    let Some(result) = result else {
        app.outcome(
            exchange_id,
            Outcome::error("模式未切换", "模式未切换：没有附着的 Run"),
        );
        return;
    };
    match result {
        Ok(_) => {
            app.mode_requested(mode);
            if let Some(run) = run.as_ref() {
                app.projection(run);
                load_inputs_history(app, conn, run);
            }
            app.outcome(
                exchange_id,
                Outcome::answer(format!("SetMode {mode} 已受理")),
            );
        }
        Err(f) => app.outcome(
            exchange_id,
            Outcome::error(
                "模式未切换",
                format!("模式未切换：{}：{}", f.code, f.message),
            ),
        ),
    }
}

/// Attach the shell to run `run_id` (getRun for its label) and read the runs again for the top bar's baseline;
/// why not, said.
fn attach_to(
    app: &mut App,
    conn: &Conn,
    link: &mut Option<Link>,
    run_id: &str,
) -> Result<(), String> {
    let reply = conn.get(&format!("/v1/runs/{}", crate::client::encode(run_id)))?;
    if reply.status != 200 {
        return Err(format!("host 答 {}", reply.status));
    }
    let run = reply.json();
    let label = run["projection"]["label"]
        .as_str()
        .or(run["state"].as_str())
        .unwrap_or_default()
        .to_owned();
    let snapshot_h = run["watermark"].as_i64().unwrap_or(0);
    *link = Some(conn.link(run_id, snapshot_h));
    app.attach(run_id, &label);
    app.bind_snapshot(snapshot_h);
    app.projection(&run);
    load_inputs_history(app, conn, &run);
    app.tracking(&run["projection"]["degraded_tracking"]);
    if let Ok(runs) = conn.runs() {
        app.list(&runs);
    }
    Ok(())
}

/// Load only the first committed input-history page at getRun's watermark H using
/// `projection.ui.input_states` (`GET /v1/runs/{run_id}/inputs`, CR-028 C3 / CTO Q6).
/// Further pages load lazily on scroll via [`load_next_inputs_page`].
/// While `index_status.state == "rebuilding"`, or on 503/410 or watermark mismatch, skip
/// seeding without fabricating an empty page.
fn load_inputs_history(app: &mut App, conn: &Conn, run: &Value) {
    let ui = &run["projection"]["ui"];
    if ui["index_status"]["state"].as_str() == Some("rebuilding") {
        return;
    }
    let Some(page_ref) = ui["input_states"].as_array().and_then(|arr| arr.first()) else {
        return;
    };
    let Some(run_id) = page_ref["run_id"]
        .as_str()
        .or_else(|| run["run_id"].as_str())
    else {
        return;
    };
    let Some(watermark) = page_ref["watermark"]
        .as_i64()
        .or_else(|| run["watermark"].as_i64())
    else {
        return;
    };
    if app.attached_run_id() == Some(run_id) && app.inputs_watermark() == Some(watermark) {
        return;
    }
    let limit = inputs_page_limit(
        usize::try_from(page_ref["limit"].as_u64().unwrap_or(100)).unwrap_or(100),
    );
    let cursor = page_ref["cursor"].as_str();
    let Ok(page) = conn.inputs_page(run_id, Some(watermark), limit, cursor) else {
        return;
    };
    let _ = app.apply_inputs_first_page(run_id, watermark, limit, &page);
}

/// Fetch one scroll-triggered continuation page at `req.watermark` (CTO Q6).
/// Ignores pages whose returned watermark differs from `req.watermark`.
///
/// A 410 `CURSOR_EXPIRED` keeps the history, says the top-level `snapshot_watermark`,
/// and refetches getRun plus the first inputs page. Decision 27 treats the paging
/// identity as invalid, so that refetch runs even when H did not move (ADR-041 S4).
fn load_next_inputs_page(app: &mut App, conn: &Conn, req: InputsPageRequest) {
    match conn.inputs_page(
        &req.run_id,
        Some(req.watermark),
        req.limit,
        Some(&req.cursor),
    ) {
        Ok(page) => {
            let _ = app.apply_inputs_next_page(&req, &page);
        }
        Err(failure) => {
            let expired = failure.status == Some(410) || failure.code == "CURSOR_EXPIRED";
            app.inputs_page_failed(&req, expired);
            if expired {
                app.note_expired_snapshot(failure.snapshot_watermark.unwrap_or(req.watermark));
                if let Ok(reply) =
                    conn.get(&format!("/v1/runs/{}", crate::client::encode(&req.run_id)))
                    && reply.status == 200
                {
                    let run = reply.json();
                    app.projection(&run);
                    load_inputs_history(app, conn, &run);
                }
            }
        }
    }
}

fn endpoint_of(link: &Link) -> worker::Endpoint {
    worker::Endpoint {
        project: link.project.clone(),
        host: Arc::clone(&link.host),
        run_id: link.run_id.clone(),
    }
}

fn endpoint_of_conn(conn: &Conn) -> worker::Endpoint {
    worker::Endpoint {
        project: conn.project.clone(),
        host: Arc::clone(&conn.host),
        run_id: String::new(),
    }
}

/// Command HTTP. Reads (attach, resolve, an inputs page) stay on the draw thread.
fn blocks_on_submit(request: &Request) -> bool {
    matches!(
        request,
        Request::Start { .. }
            | Request::SetMode(_)
            | Request::CycleMode
            | Request::Input(_)
            | Request::InputTo { .. }
            | Request::Answer { .. }
            | Request::RejectDraft { .. }
    )
}

/// The worker's body. One job, then one effect. No terminal, no `say!`, no `signals::wait`.
fn execute(job: worker::Job) -> worker::Effect {
    let port = CmdPort {
        project: job.endpoint.project.clone(),
        host: Arc::clone(&job.endpoint.host),
        run_id: job.endpoint.run_id.clone(),
    };
    let done = match &job.work {
        worker::Work::Control(kind) => worker::Done::Control {
            kind: kind.clone(),
            line: control_line(&port, &job.endpoint.run_id, kind),
        },
        worker::Work::Bound(Request::Start { goal, mode }) => {
            let mut command = json!({
                "expected_revision": 0,
                "kind": "StartRun",
                "run_id": null,
                "payload": {"goal": goal, "mode": mode, "interactive": true},
            });
            if let Some(id) = job.command_id.as_deref() {
                command["command_id"] = json!(id);
                command["idempotency_key"] = json!(id);
            }
            trace_command("StartRun");
            worker::Done::Start(
                crate::client::submit(&job.endpoint.project, &current(&job.endpoint.host), command)
                    .map(|accepted| accepted["run_id"].as_str().unwrap_or_default().to_owned()),
            )
        }
        worker::Work::Bound(Request::SetMode(mode)) => {
            let mode = mode.clone();
            let result = submit_set_mode(&port, &job.endpoint.run_id, &mode);
            let run = if result.is_ok() {
                port.run().ok().flatten()
            } else {
                None
            };
            worker::Done::SetMode { mode, result, run }
        }
        worker::Work::Bound(Request::Input(text)) => worker::Done::Input(input_to(
            &port,
            &job.endpoint.run_id,
            text,
            None,
            job.command_id.as_deref(),
        )),
        worker::Work::Bound(Request::InputTo { role, text }) => worker::Done::Input(input_to(
            &port,
            &job.endpoint.run_id,
            text,
            Some(role),
            job.command_id.as_deref(),
        )),
        worker::Work::Bound(Request::Answer {
            question_id,
            choice,
        }) => {
            let (result, run) =
                submit_answer(&port, &job.endpoint.run_id, question_id, choice, choice);
            worker::Done::Answer {
                question_id: question_id.clone(),
                choice: choice.clone(),
                result,
                run,
            }
        }
        worker::Work::Bound(Request::RejectDraft { question_id, note }) => {
            let (result, run) =
                submit_answer(&port, &job.endpoint.run_id, question_id, "reject", note);
            worker::Done::Answer {
                question_id: question_id.clone(),
                choice: "reject".to_owned(),
                result,
                run,
            }
        }
        worker::Work::Bound(
            Request::CycleMode | Request::Attach(_) | Request::ResolveTarget { .. },
        ) => worker::Done::Control {
            kind: String::new(),
            line: String::new(),
        },
    };
    worker::Effect {
        generation: job.generation,
        exchange_id: job.exchange_id,
        work: job.work,
        done,
    }
}

fn submit_set_mode(port: &impl Port, run_id: &str, mode: &str) -> Result<Value, Failure> {
    let run = port
        .run()?
        .ok_or_else(|| Failure::unreachable("Run 不存在"))?;
    let revision = debug_setmode_revision(run["revision"].as_i64().unwrap_or_default());
    trace_command("SetMode");
    port.submit(json!({
        "expected_revision": revision,
        "kind": "SetMode",
        "run_id": run_id,
        "payload": {"mode": mode},
    }))
}

fn submit_answer(
    port: &impl Port,
    run_id: &str,
    question_id: &str,
    choice: &str,
    answer: &str,
) -> (Result<Value, Failure>, Option<Value>) {
    let result = port.run().and_then(|run| {
        let revision = run
            .as_ref()
            .and_then(|run| run["revision"].as_i64())
            .unwrap_or_default();
        crate::client::fresh(
            |command| port.submit(command),
            || port.run(),
            run_id,
            revision,
            |revision| {
                json!({
                    "expected_revision": revision,
                    "kind": "AnswerQuestion",
                    "run_id": run_id,
                    "payload": {
                        "question_id": question_id,
                        "choice_id": choice,
                        "answer": answer,
                    },
                })
            },
        )
    });
    let run = port.run().ok().flatten();
    (result, run)
}

fn apply_start(
    app: &mut App,
    conn: &Conn,
    link: &mut Option<Link>,
    exchange_id: &str,
    result: Result<String, Failure>,
) {
    match result {
        Ok(run_id) => {
            app.accept_held_draft();
            if let Err(why) = attach_to(app, conn, link, &run_id) {
                app.outcome(
                    exchange_id,
                    Outcome::error(
                        "未能附着",
                        format!("已新建 Run {run_id}，但未能附着：{why}"),
                    ),
                );
                return;
            }
            app.outcome(
                exchange_id,
                Outcome::answer(format!("已新建 Run {run_id}，已附着")),
            );
        }
        Err(f) => {
            if f.status == Some(503) {
                app.restore_unaccepted_draft();
                app.outcome(
                    exchange_id,
                    Outcome::error(
                        "未接受",
                        format!("未提交：未接受：{}：{}", f.code, f.message),
                    ),
                );
            } else {
                app.release_submit_hold();
                app.outcome(
                    exchange_id,
                    Outcome::error("未提交", format!("未提交：{}：{}", f.code, f.message)),
                );
            }
        }
    }
}

fn apply_effect(app: &mut App, conn: &Conn, link: &mut Option<Link>, effect: worker::Effect) {
    let exchange_id = effect.exchange_id;
    match effect.work {
        worker::Work::Control(_) => {
            let worker::Done::Control { kind, line } = effect.done else {
                return;
            };
            if kind.is_empty() {
                return;
            }
            control(app, &kind, line);
        }
        worker::Work::Bound(request) => match (request, effect.done) {
            (Request::Start { .. }, worker::Done::Start(result)) => {
                apply_start(app, conn, link, &exchange_id, result);
            }
            (Request::SetMode(_), worker::Done::SetMode { mode, result, run }) => {
                set_mode(app, conn, &exchange_id, &mode, Some(result), run);
            }
            (Request::Input(_), worker::Done::Input(sent))
            | (Request::InputTo { .. }, worker::Done::Input(sent)) => {
                deliver_input(app, &exchange_id, Some(sent));
            }
            (
                Request::Answer { .. } | Request::RejectDraft { .. },
                worker::Done::Answer {
                    question_id,
                    choice,
                    result,
                    run,
                },
            ) => {
                answer_question(
                    app,
                    conn,
                    &exchange_id,
                    &question_id,
                    &choice,
                    Some(result),
                    run,
                );
            }
            _ => {}
        },
    }
}

/// Queue one command, or run a non-command request on the draw thread. True when the worker took it.
fn dispatch_one(
    app: &mut App,
    conn: &Conn,
    link: &mut Option<Link>,
    jobs: &std::sync::mpsc::Sender<worker::Job>,
    generation: u64,
    exchange_id: String,
    request: Request,
) -> bool {
    let send = |endpoint: worker::Endpoint, work: worker::Work, command_id: Option<String>| {
        jobs.send(worker::Job {
            generation,
            exchange_id: exchange_id.clone(),
            endpoint,
            work,
            command_id,
        })
        .is_ok()
    };
    if matches!(request, Request::Start { .. }) {
        // Bind before the worker POSTs. The acceptance echo can arrive on the next
        // poll, before this effect is applied, and must find this exchange.
        let command_id = crate::client::new_id();
        app.bind_command(&exchange_id, &command_id);
        return send(
            endpoint_of_conn(conn),
            worker::Work::Bound(request),
            Some(command_id),
        );
    }
    if matches!(request, Request::CycleMode) {
        let Some(current) = link.as_ref() else {
            set_mode(app, conn, &exchange_id, "", None, None);
            return false;
        };
        if let Ok(Some(run)) = current.run() {
            app.projection(&run);
            load_inputs_history(app, conn, &run);
        }
        let mode = app.next_mode();
        let endpoint = endpoint_of(current);
        return send(endpoint, worker::Work::Bound(Request::SetMode(mode)), None);
    }
    if blocks_on_submit(&request) {
        let Some(current) = link.as_ref() else {
            apply_unattached(app, conn, &exchange_id, request);
            return false;
        };
        let endpoint = endpoint_of(current);
        let command_id = match &request {
            Request::Input(_) | Request::InputTo { .. } => {
                let command_id = crate::client::new_id();
                app.bind_command(&exchange_id, &command_id);
                Some(command_id)
            }
            _ => None,
        };
        return send(endpoint, worker::Work::Bound(request), command_id);
    }
    perform(app, conn, link, &exchange_id, request);
    false
}

/// Start queued commands until one is in flight. A follow-up from resolving a target is queued
/// ahead of whatever was already waiting, and before the next key.
fn pump_requests(
    app: &mut App,
    conn: &Conn,
    link: &mut Option<Link>,
    jobs: &std::sync::mpsc::Sender<worker::Job>,
    generation: u64,
    held: &mut std::collections::VecDeque<(String, Request)>,
    in_flight: &mut u64,
) -> bool {
    if *in_flight != 0 {
        return false;
    }
    let mut dirty = false;
    while *in_flight == 0 {
        if held.is_empty() {
            held.extend(app.take_bound_requests());
        }
        let Some((exchange_id, request)) = held.pop_front() else {
            break;
        };
        let queued = dispatch_one(app, conn, link, jobs, generation, exchange_id, request);
        for item in app.take_bound_requests().into_iter().rev() {
            held.push_front(item);
        }
        dirty = true;
        if queued {
            *in_flight += 1;
            break;
        }
    }
    dirty
}

fn event_loop(
    app: &mut App,
    signal: &AtomicUsize,
    resized: &AtomicBool,
    conn: &Conn,
    link: &mut Option<Link>,
) -> std::io::Result<End> {
    let mut terminal = Terminal::new(CrosstermBackend::new(terminal::Output::new()?))?;
    let stdin = std::io::stdin();
    let mut decoder = input::Decoder::default();
    let mut buf = [0u8; 4096];
    let mut dirty = true;
    // `spawn` drops the `JoinHandle`. Returning from this loop drops both channels and does not
    // join, so detach is not ordered behind an in-flight POST or `busy_timeout` (ADR-041 S4).
    let (jobs, effects) = worker::spawn();
    let generation = 1u64;
    let mut in_flight = 0u64;
    let mut held = std::collections::VecDeque::<(String, Request)>::new();
    // Keys already in the read that set `submit_in_flight`, applied once that hold ends.
    let mut deferred = std::collections::VecDeque::<HeldInput>::new();
    loop {
        let sig = signal.load(Ordering::SeqCst);
        if sig != 0 {
            return Ok(End::Signal(sig));
        }
        if let Some(link) = link.as_ref()
            && take_events_until(app, link, || stdin_ready(&stdin))
        {
            dirty = true;
        }
        while let Ok(effect) = effects.try_recv() {
            if effect.generation != generation {
                continue;
            }
            in_flight = in_flight.saturating_sub(1);
            apply_effect(app, conn, link, effect);
            dirty = true;
        }
        // A same-read tail waits until this hold ends, then becomes the next command.
        if !app.submit_is_in_flight() && !deferred.is_empty() {
            if let Some(exit) = flush_deferred(app, &mut deferred) {
                return Ok(End::Left(exit));
            }
            dirty = true;
        }
        if pump_requests(
            app,
            conn,
            link,
            &jobs,
            generation,
            &mut held,
            &mut in_flight,
        ) {
            dirty = true;
        }
        if resized.swap(false, Ordering::SeqCst) {
            dirty = true;
        }
        // Paint before waiting, so a frame that only changed from SSE is on screen.
        paint(&mut terminal, app, &mut dirty)?;
        let limit = match decoder.pending() {
            input::Pending::Nothing => TICK,
            input::Pending::Esc => ESC_WAIT,
            input::Pending::Sequence => SEQUENCE_WAIT,
        };
        let idle = match wait(&stdin, limit)? {
            Wait::Input => {
                // A signal that came while the loop drew (a held terminal blocks the write) ends it before it reads
                // what was typed after the signal (M1T08R-19).
                if signal.load(Ordering::SeqCst) != 0 {
                    continue;
                }
                // poll said there is input (or end of file): this read does not block.
                let n = match rustix::io::read(&stdin, &mut buf) {
                    Ok(n) => n,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(e) => return Err(e.into()),
                };
                if n == 0 {
                    return Err(hangup());
                }
                decoder.feed(&buf[..n]);
                false
            }
            Wait::Idle => true,
            Wait::Interrupted => continue,
        };
        match handle(
            app,
            &mut decoder,
            idle,
            || signal.load(Ordering::SeqCst),
            &mut dirty,
            &mut deferred,
        ) {
            // Pause and cancel are sent and the shell stays (REQ-043 behaviour 6, ADR-021 decision 10).
            // The worker submits. This thread keeps drawing.
            Some(End::Left(exit @ (Exit::Pause | Exit::Cancel))) => {
                if let Some(current) = link.as_ref() {
                    let kind = if exit == Exit::Pause {
                        "PauseRun"
                    } else {
                        "CancelRun"
                    };
                    if jobs
                        .send(worker::Job {
                            generation,
                            exchange_id: String::new(),
                            endpoint: endpoint_of(current),
                            work: worker::Work::Control(kind.to_owned()),
                            command_id: None,
                        })
                        .is_ok()
                    {
                        in_flight += 1;
                    }
                }
                dirty = true;
            }
            Some(end) => return Ok(end),
            None => {}
        }
        // Keys may have queued a command. Enqueue it before the next poll, still without waiting.
        if pump_requests(
            app,
            conn,
            link,
            &jobs,
            generation,
            &mut held,
            &mut in_flight,
        ) {
            dirty = true;
        }
        // A local refusal can end the hold without a worker effect. Apply the tail, then send it.
        if !app.submit_is_in_flight() && !deferred.is_empty() {
            if let Some(exit) = flush_deferred(app, &mut deferred) {
                return Ok(End::Left(exit));
            }
            dirty = true;
        }
        if pump_requests(
            app,
            conn,
            link,
            &jobs,
            generation,
            &mut held,
            &mut in_flight,
        ) {
            dirty = true;
        }
        // Draw the key before a scroll-triggered inputs GET and before the next `take_events`.
        // Both do synchronous HTTP; an event storm must not delay the detach menu or a PageUp.
        paint(&mut terminal, app, &mut dirty)?;
        if let Some(req) = app.take_pending_inputs_page() {
            load_next_inputs_page(app, conn, req);
            dirty = true;
            paint(&mut terminal, app, &mut dirty)?;
        }
    }
}

/// One input that arrived in the same read as the Enter that put a host submit in flight.
/// It is applied after that hold ends, so a pasted next command is not concatenated onto the draft.
enum HeldInput {
    Key(KeyEvent),
    Paste(String),
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Apply inputs until one Enter sets `submit_in_flight`. Later inputs in this batch are queued.
/// Ctrl+C is never queued: detach has to stay live while a command is in flight.
fn apply_batch(
    app: &mut App,
    inputs: impl IntoIterator<Item = HeldInput>,
    deferred: &mut std::collections::VecDeque<HeldInput>,
) -> Option<Exit> {
    let mut deferring = false;
    for input in inputs {
        match input {
            HeldInput::Key(key) if deferring && !is_ctrl_c(&key) => {
                deferred.push_back(HeldInput::Key(key));
            }
            HeldInput::Paste(text) if deferring => deferred.push_back(HeldInput::Paste(text)),
            HeldInput::Key(key) => {
                let before = app.submit_is_in_flight();
                if let Some(exit) = app.key(key) {
                    return Some(exit);
                }
                if !before && app.submit_is_in_flight() {
                    deferring = true;
                }
            }
            HeldInput::Paste(text) => app.paste(&text),
        }
    }
    None
}

/// Apply a queued tail. `None` stays in the shell. The caller paints.
fn flush_deferred(
    app: &mut App,
    deferred: &mut std::collections::VecDeque<HeldInput>,
) -> Option<Exit> {
    let pending: Vec<HeldInput> = deferred.drain(..).collect();
    apply_batch(app, pending, deferred)
}

/// Act on the events decoded from what was read, one at a time. The signal flag is looked at before each, so a long
/// batch (each Enter writes the history) cannot hold up the exit (M1T08R-21); what is left is not acted on.
/// Keys after the Enter that starts a host submit, in this same read, are deferred (ADR-041 decision 35).
fn handle(
    app: &mut App,
    decoder: &mut input::Decoder,
    idle: bool,
    signal: impl Fn() -> usize,
    dirty: &mut bool,
    deferred: &mut std::collections::VecDeque<HeldInput>,
) -> Option<End> {
    let mut deferring = false;
    loop {
        let sig = signal();
        if sig != 0 {
            return Some(End::Signal(sig));
        }
        match decoder.next(idle)? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if deferring && !is_ctrl_c(&key) {
                    deferred.push_back(HeldInput::Key(key));
                } else {
                    let before = app.submit_is_in_flight();
                    if let Some(exit) = app.key(key) {
                        return Some(End::Left(exit));
                    }
                    if !before && app.submit_is_in_flight() {
                        deferring = true;
                    }
                }
                *dirty = true;
            }
            Event::Paste(text) => {
                if deferring {
                    deferred.push_back(HeldInput::Paste(text));
                } else {
                    app.paste(&text);
                }
                *dirty = true;
            }
            Event::Mouse(mouse) => {
                app.mouse(mouse);
                *dirty = true;
            }
            _ => {}
        }
    }
}

/// How a wait for input ended.
enum Wait {
    /// There is something to read.
    Input,
    /// Nothing came within the time.
    Idle,
    /// A signal came: its flag is to be looked at.
    Interrupted,
}

/// Wait up to `timeout` for input on the terminal (stdin, which bare `hoh` requires to be one), without reading
/// anything. A hung-up terminal (its window or connection closed) is an error.
fn wait(stdin: &Stdin, timeout: Duration) -> std::io::Result<Wait> {
    let mut fds = [PollFd::new(stdin, PollFlags::IN)];
    let limit = Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    match rustix::event::poll(&mut fds, Some(&limit)) {
        Ok(0) => Ok(Wait::Idle),
        Ok(_)
            if fds[0]
                .revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) =>
        {
            Err(hangup())
        }
        Ok(_) => Ok(Wait::Input),
        Err(rustix::io::Errno::INTR) => Ok(Wait::Interrupted),
        Err(e) => Err(e.into()),
    }
}

fn hangup() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::BrokenPipe, "终端已断开")
}

/// Debug builds only: `HOH_DEBUG_TUI_SEQS=<path>` appends the seq of every event a link's reader receives to that file,
/// one per line in the order received, so the PTY test sees the sequence attach received (TEST-005-01, docs/adr/
/// ADR-031.md S5). It writes that file only, never the project's store (E11). Release builds have no such trace.
fn received_trace() -> Option<std::fs::File> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_SEQS") {
        return std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok();
    }
    None
}

/// Page size for `GET /v1/runs/{id}/inputs`.
///
/// Debug builds read `HOH_DEBUG_TUI_INPUTS_LIMIT` (clamped to 1..=500) so a PTY test can
/// obtain a real `next_cursor` from two inputs. Release builds keep the projection's limit.
fn inputs_page_limit(page_limit: usize) -> usize {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("HOH_DEBUG_TUI_INPUTS_LIMIT")
        && let Ok(limit) = raw.trim().parse::<usize>()
    {
        return limit.clamp(1, 500);
    }
    page_limit.clamp(1, 500)
}

/// Debug builds only: `HOH_DEBUG_TUI_SETMODE_REVISION` forces the next SetMode's `expected_revision`.
/// An integer uses that revision. Anything else is a path read on each SetMode; an empty or unreadable file
/// keeps the run's current revision (AC-010-02). Release builds ignore it.
fn debug_setmode_revision(actual: i64) -> i64 {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("HOH_DEBUG_TUI_SETMODE_REVISION") {
        if let Ok(forced) = raw.trim().parse::<i64>() {
            return forced;
        }
        if let Ok(text) = std::fs::read_to_string(raw)
            && let Ok(forced) = text.trim().parse::<i64>()
        {
            return forced;
        }
    }
    actual
}

/// Debug builds only: `HOH_DEBUG_TUI_SENDINPUT_REVISION` forces the initial `expected_revision` of
/// the next SendInput (one shot: clears the file on consume) so `client::fresh` observes a real
/// 409 `STALE_REVISION`, re-reads revision and retries with a new UUID (AC-010-02, Q4). Release
/// builds ignore it.
fn debug_sendinput_revision(actual: i64) -> i64 {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("HOH_DEBUG_TUI_SENDINPUT_REVISION")
        && let Ok(text) = std::fs::read_to_string(&raw)
        && let Ok(forced) = text.trim().parse::<i64>()
    {
        let _ = std::fs::write(&raw, b"");
        return forced;
    }
    actual
}

/// Debug builds only: `HOH_DEBUG_TUI_COMMANDS=<path>` appends each submitted command kind, one per line,
/// including a refusal. Release builds write nothing.
fn trace_command(kind: &str) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_COMMANDS")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        use std::io::Write as _;
        let _ = writeln!(file, "{kind}");
    }
    #[cfg(not(debug_assertions))]
    let _ = kind;
}

/// Stdin already has a byte. Used to leave an event batch before the next synchronous getRun.
fn stdin_ready(stdin: &Stdin) -> bool {
    matches!(wait(stdin, Duration::ZERO), Ok(Wait::Input))
}

/// Draw when `dirty`. One place so a key is painted before the next event batch and before poll.
fn paint<W: std::io::Write>(
    terminal: &mut Terminal<CrosstermBackend<terminal::Output<'_, W>>>,
    app: &App,
    dirty: &mut bool,
) -> std::io::Result<()> {
    if !*dirty {
        return Ok(());
    }
    terminal.draw(|frame| app.draw(frame))?;
    write_debug_draft(app);
    *dirty = false;
    debug_panic();
    Ok(())
}

/// Debug builds only: `HOH_DEBUG_TUI_DRAFT=<path>` rewrites `{"draft","target"}` after each draw so a
/// 32KiB draft can be compared verbatim (ADR-041 S4 decision 37). Release builds write nothing.
fn write_debug_draft(app: &App) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_DRAFT") {
        let body = json!({
            "draft": app.draft_debug(),
            "target": app.target_debug(),
        });
        let _ = std::fs::write(path, body.to_string());
    }
    #[cfg(not(debug_assertions))]
    let _ = app;
}

/// Debug builds only: `HOH_DEBUG_TUI_PANIC` panics after a draw, so the PTY test can see the terminal restored
/// before the message (ADR-014 decision 8). Release builds have no such entry.
fn debug_panic() {
    #[cfg(debug_assertions)]
    if std::env::var_os("HOH_DEBUG_TUI_PANIC").is_some() {
        panic!("HOH_DEBUG_TUI_PANIC: a panic asked for by the PTY test");
    }
}

/// AnswerQuestion is a host submission. Acceptance and refusal are that submission's outcome
/// (ADR-041 DC-M4T02d), never a loose notice. The worker already submitted; `None` means there
/// was no attached run.
fn answer_question(
    app: &mut App,
    conn: &Conn,
    exchange_id: &str,
    question_id: &str,
    choice: &str,
    result: Option<Result<Value, Failure>>,
    run: Option<Value>,
) {
    let Some(result) = result else {
        app.outcome(
            exchange_id,
            Outcome::error("答复未受理", "答复未受理：没有附着的 Run"),
        );
        return;
    };
    match result {
        Ok(_) => app.outcome(
            exchange_id,
            Outcome::answer(format!("已答复 {question_id}：{choice}")),
        ),
        Err(f) => app.outcome(
            exchange_id,
            Outcome::error(
                "答复未受理",
                format!("答复未受理：{}：{}", f.code, f.message),
            ),
        ),
    }
    if let Some(run) = run.as_ref() {
        app.projection(run);
        load_inputs_history(app, conn, run);
    }
}

#[cfg(test)]
mod debug_hooks_guard {
    /// CTO decision Q4: every `HOH_DEBUG_TUI_*` hook in production `hoh-client` source must be
    /// gated under `#[cfg(debug_assertions)]` so release builds compile none of those entries.
    #[test]
    fn s3_debug_tui_hooks_are_cfg_debug_assertions_only() {
        let mut found = 0usize;
        for (name, source) in [
            ("tui.rs", include_str!("tui.rs")),
            ("client.rs", include_str!("client.rs")),
            ("tui/app.rs", include_str!("tui/app.rs")),
            ("tui/fold.rs", include_str!("tui/fold.rs")),
        ] {
            let prod = match source.find("\n#[cfg(test)]\nmod ") {
                Some(pos)
                    if source[pos..]
                        .lines()
                        .nth(2)
                        .is_some_and(|l| l.contains('{')) =>
                {
                    &source[..pos]
                }
                _ => match source.rfind("\n#[cfg(test)]\nmod ") {
                    Some(pos)
                        if source[pos..]
                            .lines()
                            .nth(2)
                            .is_some_and(|l| l.contains('{')) =>
                    {
                        &source[..pos]
                    }
                    _ => source,
                },
            };
            let lines: Vec<&str> = prod.lines().collect();
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") || !trimmed.contains("HOH_DEBUG_TUI_") {
                    continue;
                }
                found += 1;
                let mut guarded = false;
                for back in (0..idx).rev() {
                    let prev = lines[back].trim();
                    if prev == "#[cfg(debug_assertions)]" {
                        guarded = true;
                        break;
                    }
                    if prev.starts_with("fn ")
                        || prev.starts_with("pub fn ")
                        || prev.starts_with("pub(crate) fn ")
                    {
                        if back > 0 && lines[back - 1].trim() == "#[cfg(debug_assertions)]" {
                            guarded = true;
                        }
                        break;
                    }
                }
                assert!(
                    guarded,
                    "Q4 violation in {name}:{}: HOH_DEBUG_TUI_* must be inside #[cfg(debug_assertions)]: {trimmed}",
                    idx + 1
                );
            }
        }
        assert!(
            found >= 6,
            "expected all six HOH_DEBUG_TUI_* hooks to be checked, saw {found}"
        );
    }
}

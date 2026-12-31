//! `hoh` with a terminal on stdin and stdout: the Workspace shell (REQ-001; ADR-014; docs/adr/ADR-031.md decision 13).
//! Signals are registered first; bare `hoh` then refuses an invalid configuration (78) and ensures the project's host
//! on a worker thread while it looks at the signal flags (a host that cannot be had is 69), reads the first Run page, and only
//! then changes the terminal, so a SIGTERM, SIGHUP or SIGINT at any point after that restores it. The draw thread waits
//! for input in poll(2), in short slices, looks at the signal flags between them, reads only what poll said is there
//! and decodes it itself (`input`). Command HTTP (`POST /v1/commands`) runs on one worker thread ([`worker`]); the
//! draw thread never waits on it and never joins it (ADR-041 S4, decision 30). It ends when the terminal hangs up.
//! Opening, listing, attaching and leaving write nothing (E11); leaving only closes this client.

mod actions;
mod app;
mod block_queue;
pub(crate) mod canvas;
#[cfg(test)]
mod connection_tests;
#[cfg(debug_assertions)]
mod corpus;
mod decisions;
mod editor;
mod feed;
mod fold;
mod history;
mod icons;
mod input;
#[cfg(test)]
mod mouse_tests;
mod pages;
mod settings;
mod statusline;
mod style;
#[cfg(test)]
mod style_tests;
#[cfg(test)]
mod t10tx_tests;
mod terminal;
#[cfg(test)]
pub(crate) mod tests;
mod worker;

use crate::client::{Failure, HostInfo};
use crate::connection::Connection;
use crate::exit::{ClientEvent, Ending, exit_code};
use crate::signals::State;
use app::{App, Exit, Fact, InputsPageRequest, Outcome, Request};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
use rustix::event::{PollFd, PollFlags, Timespec};
use serde_json::{Value, json};
use std::io::Stdin;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// How long one wait for input lasts before the signal flags are looked at again (a signal also ends it early).
const TICK: Duration = Duration::from_millis(100);

/// How long the loop waits for more after a lone ESC: then it is the Esc key.
const ESC_WAIT: Duration = Duration::from_millis(30);

/// How long the loop waits for the rest of a begun sequence (`ESC [`, a paste marker, a character in pieces), which
/// a slow link may split: then what came is settled (M1T08R-20). A signal ends a wait at once; an unfinished `ESC [` or
/// `ESC O` sequence ends at a deadline this long after it began, never restarted ([`input::Decoder::deadline`]).
const SEQUENCE_WAIT: Duration = input::SEQUENCE_LIMIT;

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

/// The project's host as the shell talks to it: the one found last, which a host found again after a request that got
/// no answer replaces for the shell and its link (M2T06R-04). A 403 marks the connection stale until
/// `connection.reconnect` (M4-T05 S5a-2, lead ruling Q2; [`crate::connection`]).
pub struct Conn {
    connection: Arc<Connection>,
    note: Arc<crate::client::Note>,
}

impl Conn {
    fn new(project: &Path, host: HostInfo) -> Conn {
        Conn {
            note: crate::client::Note::open(&host),
            connection: Connection::open(project, host),
        }
    }

    fn host(&self) -> HostInfo {
        self.connection.host()
    }

    /// Why the connection is stale (a request was answered 403), or `None` (M4-T05 S5a-2, lead ruling Q2).
    fn refused(&self) -> Option<String> {
        self.connection.refused()
    }

    /// GET `path`; once more from the host found again when it does not answer (never after a 403); the client's
    /// signal state looked at while it waits.
    fn get(&self, path: &str) -> Result<crate::client::Reply, String> {
        let (connection, path) = (self.connection.clone(), path.to_owned());
        waited(crate::signals::wait(move || get_from(&connection, &path)))
    }

    /// The first Run page; the client's signal state looked at while it waits.
    fn runs(&self) -> Result<crate::client::RunsPage, Failure> {
        let host = self.host();
        crate::signals::wait(move || crate::client::runs_page(&host, None))
            .unwrap_or_else(|code| Err(Failure::unreachable(format!("收到信号（{code}）"))))
    }

    /// One page of persisted input states (`GET /v1/runs/{run_id}/inputs`, CR-028 C3).
    #[cfg(test)]
    fn inputs_page(
        &self,
        run_id: &str,
        watermark: Option<i64>,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<hoh_core::persistence::InputsPage, Failure> {
        let (host, run_id, cursor) = (self.host(), run_id.to_owned(), cursor.map(str::to_owned));
        // A 403 is the answer (the connection is stale now), never a reason to read host.json again.
        match crate::signals::wait(move || {
            crate::client::inputs_page(&host, &run_id, watermark, limit, cursor.as_deref())
        }) {
            Ok(result) => result,
            Err(_) => Err(Failure::unreachable("信号中断了输入历史读取")),
        }
    }

    /// Each attachment owns its receiver. Dropping it retires even responses already queued.
    fn bootstrap(&self, run: &Value, project_events: bool) -> Link {
        self.reader(
            run["run_id"].as_str().unwrap_or_default(),
            project_events,
            Some(run.clone()),
            0,
        )
    }
    fn resume(&self, run_id: &str, project_events: bool, h: i64) -> Link {
        self.reader(run_id, project_events, None, h)
    }
    fn reader(
        &self,
        run_id: &str,
        project_events: bool,
        snapshot: Option<Value>,
        watermark: i64,
    ) -> Link {
        let (out, events) = std::sync::mpsc::channel();
        let budget = Arc::new(feed::Budget::default());
        budget.applied.store(watermark, Ordering::Release);
        budget
            .first_paint
            .store(snapshot.is_some() || watermark <= 0, Ordering::Release);
        let send = feed::Sender(out, budget.clone());
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (connection, run_id, stop) =
                (self.connection.clone(), run_id.to_owned(), stop.clone());
            std::thread::spawn(move || {
                let mut h0 = watermark;
                let mut seed = snapshot;
                let mut booting = seed.is_some() || h0 <= 0;
                let generation = connection.generation();
                let mut up = false;
                // Whether the connection's host was found again since a read failed ([`Read::Gone`] or
                // [`Read::Lost`]). After a failure the host is looked for again first ([`look_again`]), never asked
                // against the one that did not answer: its socket path may be the next host's, which answers this
                // token 403 and would end the reader while the run goes on (DC-FLAKE69-HOST H2; REQ-005 behaviour 3,
                // ADR-021 decision 10). Every request of the reader is classified by [`Read::of`], the stream's
                // frames included: a closed stream is a lost answer and looks first too (R-101).
                let mut found = true;
                // Whether the outage in course was said (H4): one `暂不可用` per outage, again only after a usable
                // 200 (status 200 and a positive watermark) ends it (FL69-R-201). Any other answer of the host
                // leaves the outage. A stopping host's 503 can reach this reader (Amendment 2).
                let outage = std::cell::Cell::new(false);
                // One debug drop per reader. `remove_var` is unsafe on edition 2024; this flag is the one-shot.
                let mut drop_armed = true;
                // Debug builds: the seq dropped once, held again when it is redelivered.
                let mut redelivery: Option<i64> = None;
                let mut trace = received_trace();
                while !stop.load(Ordering::SeqCst) {
                    if connection.generation() != generation {
                        let _ = send.send(Got::Down);
                        return;
                    }
                    if !found {
                        if let Look::Found = look_again(&connection, &stop, generation) {
                            found = true;
                        }
                        // The stream's outage is not said again: stale is on screen (as before). A refusal ends the
                        // reader here; a stop or a change at the loop's top.
                        if connection.refused().is_some() {
                            return;
                        }
                        continue;
                    }
                    if booting {
                        if run_id.is_empty() {
                            // (DC-FLAKE69-HOST H1-H4) The project's page is read by the one page request of the
                            // reader: a 503 or no answer is said once and the host is looked for again before the same
                            // page is read of the host found again (R-102). A 500 or a 404 is the route's answer, said
                            // once per outage and polled until a usable 200 (status 200 and a positive watermark) ends
                            // it (H4, FL69-R-201).
                            let page = match feed::page(
                                &connection,
                                "/v1/project/events?order=desc&limit=1",
                                &send,
                                &stop,
                                generation,
                                &outage,
                                None,
                            ) {
                                Ok(page) => page,
                                Err(_) => return,
                            };
                            h0 = page.json()["watermark"].as_i64().unwrap_or_default();
                            if page.status != 200 || h0 <= 0 {
                                if page.status != 200 {
                                    let _ = said(&outage, &send, &format!("HTTP {}", page.status));
                                }
                                std::thread::sleep(Duration::from_millis(500));
                                continue;
                            }
                            send.1.applied.store(h0, Ordering::Release);
                        } else {
                            crate::debug_hold::at("tx-snapshot");
                            h0 = match feed::bootstrap(
                                &connection,
                                &run_id,
                                seed.take(),
                                &send,
                                &stop,
                                generation,
                                &outage,
                            ) {
                                feed::Boot::At(h) => h,
                                // Stopped, changed, refused, closed, or any other answer of the route (said once).
                                feed::Boot::Ended => return,
                            };
                            crate::debug_hold::at("tx-tail");
                        }
                        booting = false;
                    }
                    let last = send.1.applied.load(Ordering::Acquire).max(h0);
                    let after = h0.max(last.saturating_sub(1));
                    if stop.load(Ordering::Acquire) || connection.generation() != generation {
                        return;
                    }
                    let mut stream = match crate::client::Events::open_scope(
                        &connection.host(),
                        (!project_events).then_some(run_id.as_str()),
                        after,
                    ) {
                        Ok(stream) => stream,
                        // (DC-FLAKE69-HOST H1) The one classification of the answer: 403 or refused meanwhile, 503,
                        // any other answer, or no answer.
                        Err(error) => {
                            match Read::of((error.status != 0).then_some(error.status), &connection)
                            {
                                // Answered 403, or stopped because the connection is stale: this reader ends; the stream
                                // opens again only after `connection.reconnect` took its snapshot (lead ruling Q2).
                                Read::Refused => {
                                    if up {
                                        let _ = send.send(Got::Down);
                                    }
                                    return;
                                }
                                // Said once, then the host is looked for again before the stream opens (never against
                                // the one that answered: it is stopping, and the next host holds its socket path).
                                Read::Gone => {
                                    if said(&outage, &send, &format_stream_open(&error)).is_err() {
                                        return;
                                    }
                                    found = false;
                                    continue;
                                }
                                Read::Answered if error.status == 410 && !run_id.is_empty() => {
                                    if send.send(Got::Expired(None)).is_err() {
                                        return;
                                    }
                                    booting = true;
                                    continue;
                                }
                                Read::Answered
                                    if error.status == 409
                                        || error.status == 410
                                        || error.code == "CONFLICT"
                                        || error.code == "CURSOR_EXPIRED" =>
                                {
                                    let _ = send.send(Got::Conflict(format_stream_open(&error)));
                                    return;
                                }
                                // Any other answer (the existing retry, not stale), or no answer: the host is looked
                                // for again before the stream opens (R-101: a stream that closed too).
                                Read::Answered | Read::Lost => {
                                    if up {
                                        up = false;
                                        let _ = send.send(Got::Down);
                                    }
                                    found = false;
                                    continue;
                                }
                            }
                        }
                    };
                    // The stream opens: the outage is over.
                    outage.set(false);
                    up = true;
                    if send.send(Got::Up).is_err() {
                        return;
                    }
                    let mut dropped = false;
                    let mut backlog = Some(0usize);
                    while !stop.load(Ordering::SeqCst) {
                        // Another request was answered 403: the stream with that token stops too.
                        if connection.refused().is_some() {
                            let _ = send.send(Got::Down);
                            return;
                        }
                        let frame = stream.next_frame();
                        // Scope switches retire a Link while its socket read may still be
                        // in flight. Its completion is not a delivery on the new Link.
                        if stop.load(Ordering::Acquire) {
                            return;
                        }
                        if connection.generation() != generation {
                            let _ = send.send(Got::Down);
                            return;
                        }
                        match frame {
                            Ok(Some(crate::client::Frame::Upto(upto))) => {
                                backlog = None;
                                if send.send(Got::Caught(upto)).is_err() {
                                    return;
                                }
                            }
                            Ok(Some(crate::client::Frame::Event(event))) => {
                                crate::client::transport(&format!("sse {}", event["seq"]));
                                if let Some(trace) = trace.as_mut() {
                                    use std::io::Write as _;
                                    let _ = writeln!(trace, "{}", event["seq"]);
                                }
                                let Some(seq) = event["seq"].as_i64().filter(|s| *s > 0) else {
                                    let _ = send.send(Got::Unreadable("seq".to_owned()));
                                    return;
                                };
                                if let Some(count) = backlog.as_mut() {
                                    *count += 1;
                                    if *count > 1000 {
                                        if send.send(Got::Down).is_err() {
                                            return;
                                        }
                                        booting = true;
                                        break;
                                    }
                                }
                                if send.send(Got::Event(event)).is_err() {
                                    return;
                                }
                                if redelivery == Some(seq) {
                                    redelivery = None;
                                    debug_hold_replay();
                                }
                                if drop_armed && debug_drop_after_seq(seq) {
                                    drop_armed = false;
                                    redelivery = Some(seq);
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
                            // An open stream that closed or failed is no answer ([`Read::Lost`], R-101): the host
                            // is looked for again before the stream opens, never against the one it came from.
                            Err(_) if Read::of(None, &connection) == Read::Lost => {
                                up = false;
                                let _ = send.send(Got::Down);
                                found = false;
                                break;
                            }
                            // Refused meanwhile: the stream is down, and the loop's top ends the reader (as before).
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
            connection: self.connection.clone(),
            run_id: run_id.to_owned(),
            events,
            budget,
            stop,
            project_events,
        }
    }
}

fn viewport_rows() -> usize {
    ratatui::crossterm::terminal::size()
        .map_or(24, |(_, height)| usize::from(height))
        .clamp(1, 500)
}

fn format_stream_open(error: &crate::client::StreamOpenError) -> String {
    let mut line = format!("SSE {} {} {}", error.status, error.code, error.message);
    if let Some(watermark) = error.snapshot_watermark {
        line.push_str(&format!(" snapshot_watermark={watermark}"));
    }
    line
}

/// (DC-FLAKE69-HOST H1) How a request of the reader to its connection's host ended: the one classification of every
/// outcome, whatever the site (a stream open, a frame read on an open stream, getRun, a page of the window, the
/// project page). The site decides what it does with it; nothing else tells a 503 from a lost request.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    /// An answer the site goes on with: it reads the body (a body it cannot use is the site's own failure, never a
    /// lost request).
    Answered,
    /// 403, or the connection was refused meanwhile: the reader ends (ADR-021 decision 10).
    Refused,
    /// 503 on any route: the host is stopping (ADR-016 decision 12).
    Gone,
    /// No answer: the connection failed or timed out, or an open stream closed or failed.
    Lost,
}

impl Read {
    /// `answer`: the status the host answered with, or `None` when it did not answer.
    fn of(answer: Option<u16>, connection: &Connection) -> Read {
        match answer {
            _ if answer == Some(403) || connection.refused().is_some() => Read::Refused,
            Some(503) => Read::Gone,
            Some(_) => Read::Answered,
            None => Read::Lost,
        }
    }
}

/// (H4) Says `why` once per outage: [`Got::Unavailable`] when no outage is in course, nothing while it lasts.
/// A usable 200 (status 200 and a positive watermark) ends the outage ([`feed::page`], FL69-R-201); a host's
/// other answer does not. A reason that ends the reader is said by that branch, also inside an outage
/// (FL69-R-300), not through here. `Err` once the link closed under it.
fn said(outage: &std::cell::Cell<bool>, send: &feed::Sender, why: &str) -> Result<(), ()> {
    if outage.get() {
        return Ok(());
    }
    outage.set(true);
    send.send(Got::Unavailable(why.to_owned()))
}

/// (H3) What the reader's look for the host again ended in ([`look_again`]).
enum Look {
    Found,
    NotFound(Failure),
    /// Stopped, the connection changed or was refused: the reader ends.
    Ended,
}

/// (H3) The reader's one look for the host again after [`Read::Gone`] or [`Read::Lost`]: a pause of 500 ms first,
/// then stop and the generation looked at (nothing is asked of any host after a stop), then the look. The reader's
/// next request is made only once the host was found, and to that host: never to the one that did not answer with
/// its token (its socket path may be the next host's, which answers that token 403).
fn look_again(connection: &Connection, stop: &AtomicBool, generation: u64) -> Look {
    std::thread::sleep(Duration::from_millis(500));
    if stop.load(Ordering::Acquire) || connection.generation() != generation {
        return Look::Ended;
    }
    let found = connection.find_again();
    // Another request was answered 403 meanwhile, or the look's own: this reader ends as one whose own read did.
    if connection.refused().is_some() {
        return Look::Ended;
    }
    match found {
        Ok(_) => Look::Found,
        Err(why) => Look::NotFound(why),
    }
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
        let path = std::path::PathBuf::from(path);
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

/// Debug builds only: `HOH_DEBUG_TUI_REPLAY_GATE` holds the reader right after it passed on
/// the redelivered drop seq, while the file exists (at most 30 s). The PTY test reads the
/// screen there: the stream is up, 105 is applied again, and stale must still show.
fn debug_hold_replay() {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_REPLAY_GATE") {
        let path = std::path::PathBuf::from(path);
        let started = std::time::Instant::now();
        while path.exists() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// What a link's reader thread hands the shell.
enum Got {
    Window(Box<feed::Window>),
    Unavailable(String),
    Expired(Option<i64>),
    /// An event of the run.
    Event(Value),
    /// An event whose data could not be read, as the error names it (its SSE id): the reader follows no further.
    Unreadable(String),
    /// The stream is open. Stale stays until this stream's [`Got::Caught`].
    Up,
    /// The host's `: upto H`: this stream has delivered every event of the run up to H.
    Caught(i64),
    /// The stream that had been up is down. The draft stays; the status shows stale.
    Down,
    /// SSE 409 or a parsed 410. Shown once. The reader does not reopen and does not POST.
    Conflict(String),
}

/// A run the shell is attached to (docs/adr/ADR-021.md decision 10): its connection, its id, and its events as a
/// reader thread receives them over the host's socket. The host is the one found last: a host that does not answer is
/// found again by the reader and by the commands, which go on after the last event and with the same key (M2T06R-04);
/// a 403 ends the reader and stops the commands until `connection.reconnect` (M4-T05 S5a-2, lead ruling Q2).
pub struct Link {
    connection: Arc<Connection>,
    run_id: String,
    events: std::sync::mpsc::Receiver<Got>,
    budget: Arc<feed::Budget>,
    project_events: bool,
    /// Ends the reader thread (it looks between reads, at least every 200 ms).
    stop: Arc<AtomicBool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.budget.close();
    }
}

impl Link {
    fn host(&self) -> HostInfo {
        self.connection.host()
    }

    /// GET `path` from the run's host; once more from the host found again when it does not answer (never after a
    /// 403); the client's signal state looked at while it waits.
    fn get(&self, path: &str) -> Result<crate::client::Reply, String> {
        let (connection, path) = (self.connection.clone(), path.to_owned());
        waited(crate::signals::wait(move || get_from(&connection, &path)))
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
        crate::client::submit_on_connection(self.connection.project(), &self.host(), command)
    }
}

/// The worker's port. It talks to the host directly and does not consult the draw thread's signal flags:
/// `signals::wait` would stall this thread on the same HTTP the draw loop must stay free of.
struct CmdPort {
    connection: Arc<Connection>,
    run_id: String,
}

impl Port for CmdPort {
    fn run(&self) -> Result<Option<Value>, Failure> {
        match get_from(
            &self.connection,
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
        crate::client::submit_on_connection(
            self.connection.project(),
            &self.connection.host(),
            command,
        )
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
            Err(f) if f.is_unknown() => sent
                .said
                .push(format!("ResumeRun 未能确认：{}", f.message)),
            Err(f) => sent
                .said
                .push(format!("ResumeRun 未受理：{}：{}", f.code, f.message)),
        }
    }
    sent
}

/// GET `path` from the connection's host; once more from the host found again when it does not answer. A 403 is the
/// answer (the transport marked the connection stale), and a request the stale connection stopped is not retried
/// (M4-T05 S5a-2, lead ruling Q2).
fn get_from(connection: &Connection, path: &str) -> Result<crate::client::Reply, String> {
    get_from_while(connection, path, || true)
}

fn get_from_while(
    connection: &Connection,
    path: &str,
    current: impl Fn() -> bool,
) -> Result<crate::client::Reply, String> {
    let check = || {
        current()
            .then_some(())
            .ok_or_else(|| "连接已更改".to_owned())
    };
    check()?;
    match crate::client::call(&connection.host(), "GET", path, None) {
        Ok(reply) => return Ok(reply),
        Err(e) if crate::connection::is_stale(&e) => return Err(e.to_string()),
        Err(_) => {}
    }
    check()?;
    let found = connection
        .find_again()
        .map_err(|f| format!("{}: {}", f.code, f.message))?;
    check()?;
    crate::client::call(&found, "GET", path, None).map_err(|e| e.to_string())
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
    app.list_page(runs, false);
    app.attach(&run_id, &label);
    app.projection(run);
    app.mark_stale();
    run_with(app, state, &conn, Some(run))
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
    // Debug builds only: `HOH_DEBUG_TUI_CORPUS=<dir>` draws the list of slots in that directory and leaves, before
    // anything of a client starts (AC-015-01, [`corpus`]). A release build has neither the switch nor the module.
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("HOH_DEBUG_TUI_CORPUS") {
        return corpus::run(Path::new(&dir));
    }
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
    if let Err(e) = actions::load(project) {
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
    app.list_page(runs, false);
    run_with(app, state, &conn, None)
}

/// The project's host (ensured: found, or started and waited for) and the first Run page, while the client looks at its
/// signal `state` (the design correction, rule 3): a signal ends the wait with its code and the terminal untouched; a
/// host that cannot be had or read is said on stderr, with its code (69; 78 for a refused location).
fn connect(project: &Path, state: &State) -> Result<(HostInfo, crate::client::RunsPage), u8> {
    let dir = project.to_path_buf();
    let found = state.wait(move || {
        crate::client::ensure(&dir)
            .and_then(|host| crate::client::runs_page(&host, None).map(|runs| (host, runs)))
    })?;
    found.map_err(|failure| crate::session::fail(&failure))
}

/// The terminal's mouse setting, read with the client's own registry before the terminal changes: `hoh attach` and the
/// run picker exit with the configuration code on an invalid file, as bare `hoh` does before it connects, and never fall
/// back to a default (ADR-041 decision 79, T08S1-R-114).
fn terminal_mouse(app: &mut App) -> Result<bool, u8> {
    app.reload_ui()
        .map(|config| config.ui.mouse)
        .map_err(|error| {
            say!("hoh：配置无效：{error}");
            code(ClientEvent::Config)
        })
}

fn require_width<T, E>(loaded: Result<T, E>, report: impl FnOnce(&str)) -> Result<(), u8> {
    loaded.map(|_| ()).map_err(|_| {
        report("终端字符列数表加载失败");
        code(ClientEvent::Config)
    })
}

/// Debug builds only: `HOH_DEBUG_TUI_WIDTH_FAIL` (any value) is a measured-width table that does not load, so the PTY
/// test can see every way into the TUI end before the terminal changes (T07S4B2-R-1350). A release build has no switch.
fn debug_width_fail() -> Result<(), ()> {
    #[cfg(debug_assertions)]
    if std::env::var_os("HOH_DEBUG_TUI_WIDTH_FAIL").is_some() {
        return Err(());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn width_load_failure_reports_once_and_prevents_entry() {
    let mut lines = Vec::new();
    let invalid = crate::width::Intersection::of(&[], &[]);
    let result = require_width(invalid.as_ref(), |message| lines.push(message.to_owned()))
        .map(|()| panic!("entered terminal"));
    assert_eq!(result, Err(78));
    assert_eq!(lines, ["终端字符列数表加载失败"]);
    assert!(std::ptr::eq(
        canvas::cached().expect("first"),
        canvas::cached().expect("cached")
    ));
}

fn run_with(mut app: App, state: &State, conn: &Conn, initial: Option<&Value>) -> u8 {
    // The shell only restores the terminal: nothing else says a signal (the design correction, rule 2).
    state.mark_said();
    // NO_COLOR is read once, here, and passed down as the style set; drawing never reads the environment
    // (ADR-041 decision 80).
    app.set_color(style::Look::color_from(
        std::env::var_os("NO_COLOR").as_deref(),
    ));
    let (signal, resized) = (state.signal(), state.resized());
    terminal::restore_on_panic();
    let mouse = match terminal_mouse(&mut app) {
        Ok(mouse) => mouse,
        Err(code) => return code,
    };
    let loaded = debug_width_fail().and_then(|()| canvas::load());
    if let Err(exit) = require_width(loaded, |message| say!("hoh：{message}")) {
        return exit;
    }
    // Do not let the attach reader run ahead of the first frame while
    // the embedded measurements are being decoded and checked.
    let mut link = initial.map(|run| conn.bootstrap(run, app.timeline_active()));
    let (guard, entered) = terminal::enter(mouse);
    let end = entered.and_then(|()| event_loop(&mut app, signal, resized, conn, &mut link));
    drop(link);
    terminal::debug_restore_gate();
    let restored = guard.finish();
    // Loaded after the restore: a signal that came while restoring decides too (M1T08R-06).
    let (code, message) = outcome(end, restored, signal.load(Ordering::SeqCst));
    let background = terminal::take_background_panics();
    if message.is_some() || !background.is_empty() {
        terminal::settle();
    }
    for line in background {
        say!("{line}");
    }
    if let Some(message) = message {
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
    take_events_until(app, link, || false).changed
}

/// What one round of [`take_events_until`] did.
struct Round {
    /// Something on the screen may have changed.
    changed: bool,
    /// It took messages and left some queued: the loop goes on after its draw instead of sitting out the idle wait, or
    /// with slow events the screen would fall behind by up to a TICK for each round. Never true for a round that took
    /// nothing (a refused connection leaves its queue as it is): that would spin.
    behind: bool,
}

/// Like [`take_events`], but returns before the next event when `yield_now` is true so a waiting
/// key is handled before another synchronous getRun.
///
/// Stale is a pending re-check, not an HTTP read. It is looked at on entry, before any yield,
/// and after every message, so a key waiting at `Got::Up` or at the last catch-up event cannot
/// skip it. While stale, an applied run event does not getRun; one refresh follows the catch-up
/// (ADR-041 S4, decision 31; M4T02S4-101, M4T02S4-205).
fn take_events_until(app: &mut App, link: &Link, yield_now: impl Fn() -> bool) -> Round {
    let idle = |changed| Round {
        changed,
        behind: false,
    };
    if link.connection.refused().is_some() {
        if app.is_stale() {
            return idle(false);
        }
        app.mark_stale();
        return idle(true);
    }
    let mut any = settle_stale(app, link, true);
    // A key already in the kernel buffer must not wait behind this batch's getRun.
    if yield_now() {
        return idle(any);
    }
    any |= settle_stale(app, link, false);
    let start = std::time::Instant::now();
    let mut took = false;
    while let Ok(got) = link.events.try_recv() {
        any = true;
        took = true;
        link.budget.release(&got);
        match got {
            Got::Window(window) => {
                link.budget.first_paint.store(true, Ordering::Release);
                link.budget.caught.store(false, Ordering::Release);
                let previous = link.budget.applied.swap(
                    window.snapshot["watermark"].as_i64().unwrap_or_default(),
                    Ordering::AcqRel,
                );
                app.install_window(*window);
                // Events may have accumulated since getRun while the terminal
                // widths loaded. Paint the pinned attach window once before
                // consuming its backlog, without discarding any events.
                if previous == 0 {
                    break;
                }
            }
            Got::Expired(h) => {
                app.mark_stale();
                app.note_expired_snapshot(h);
            }
            Got::Unavailable(why) => {
                app.mark_stale();
                app.say(format!("暂不可用：{why}"));
            }
            Got::Up => app.mark_stream_up(),
            Got::Caught(upto) => {
                link.budget.caught.store(true, Ordering::Release);
                crate::client::transport(if link.project_events {
                    "caught project"
                } else {
                    "caught run"
                });
                app.stream_caught_up(upto);
                app.timeline_caught_up(upto);
            }
            Got::Down => {
                app.mark_stale();
                app.timeline_disconnected();
            }
            Got::Conflict(text) => app.say(text),
            Got::Unreadable(why) => {
                app.say(format!("{why}；之后的事件不再跟随（脱离后重新附着可再试）"));
            }
            Got::Event(event) => {
                let seq = event["seq"].as_i64().unwrap_or(0);
                app.timeline_fact(&event);
                app.timeline_changed();
                if (!link.project_events || event["run_id"].as_str() == Some(link.run_id.as_str()))
                    && app.event(&event)
                {
                    app.defer_snapshot_refresh();
                }
                link.budget.applied.fetch_max(seq, Ordering::Release);
            }
        }
        let yielding = yield_now() || start.elapsed() > Duration::from_millis(25);
        if app.maybe_clear_stale() {
            any = true;
        }
        // A key already waiting (Ctrl+C during an event storm) is handled before the next getRun.
        if yielding {
            return Round {
                changed: any,
                behind: link.budget.waiting(),
            };
        }
    }
    if settle_stale(app, link, yield_now()) {
        any = true;
    }
    Round {
        changed: any,
        behind: took && link.budget.waiting(),
    }
}

/// The pending stale re-check, then a deferred snapshot refresh once not stale and not yielding.
/// True when something changed on screen.
fn settle_stale(app: &mut App, link: &Link, yielding: bool) -> bool {
    let cleared = app.maybe_clear_stale();
    if !yielding
        && !link.budget.first_paint.load(Ordering::Acquire)
        && !app.is_stale()
        && app.pages.snapshot.is_none()
        && app.take_snapshot_refresh()
    {
        refresh_snapshot(app, link);
        return true;
    }
    cleared
}

/// A Run event schedules a refresh. Coalesce while an earlier read is in flight.
fn refresh_snapshot(app: &mut App, link: &Link) {
    crate::client::transport("refresh requested");
    app.pages.refresh(&link.connection, &link.run_id);
}

/// Pause or Cancel is a submission (M4A-254). The host's line is that exchange's outcome, through
/// the submission state machine like every other handler (DC-M4T02S4b item 1). `line` is already
/// the worker's result: this runs on the draw thread and does not submit.
fn control(app: &mut App, kind: &str, line: String) {
    app.settle(
        "",
        Fact::Control {
            kind: kind.to_owned(),
            line,
        },
    );
}

/// `未接受` for a pre-acceptance 503, `未受理` otherwise (ADR-041 S4, decisions 34 and 35).
fn refusal_mark(failure: &Failure) -> &'static str {
    if failure.status == Some(503) {
        "未接受"
    } else {
        "未受理"
    }
}

/// SendInput refusal. `STORAGE_LOW_SPACE` names the three byte counts and is not a generic 503; an
/// unknown result is said as the one of a worker that panicked (ADR-041 decision 41), no refusal.
fn input_refusal(failure: &Failure) -> String {
    if failure.is_unknown() {
        format!("输入{}", failure.message)
    } else if failure.status == Some(503) && failure.code == "STORAGE_LOW_SPACE" {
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
            Err(failure) if failure.is_unknown() => {
                return format!("{kind} 未能确认：{}", failure.message);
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
        request @ Request::ResolveTarget { .. } => resolve_target(
            app,
            conn,
            exchange_id,
            request,
            link.as_ref().map(|l| l.run()),
            link.as_ref().map(|l| l.run_id.as_str()),
        ),
        other => apply_unattached(app, conn, exchange_id, other),
    }
}

/// Resolve `@role` / `/agent` against the attached run (getRun read on the draw thread), then
/// queue its `InputTo`. A host read error or a run the host no longer knows is a pre-acceptance
/// failure of the worker path: the draft and the target stay (M4T02S4-402). Only a shell with
/// no attached Run refuses locally (DC-M4T02S4b item 1).
fn resolve_target(
    app: &mut App,
    conn: &Conn,
    exchange_id: &str,
    request: Request,
    run: Option<Result<Option<Value>, Failure>>,
    run_id: Option<&str>,
) {
    let Request::ResolveTarget {
        name,
        text,
        draft,
        role_only,
    } = request
    else {
        return;
    };
    match run {
        Some(Ok(Some(run))) => {
            take_run(app, conn, &run);
            app.target(exchange_id, &name, &text, &draft, role_only);
        }
        // The machine writes the refusal: pinned for a pending submission, and never a second
        // time as a notice (M4T02S4-600).
        Some(Ok(None)) => {
            let line = format!("输入未发送：没有 Run {}", run_id.unwrap_or_default());
            app.settle(exchange_id, Fact::Failed { line });
        }
        Some(Err(f)) => {
            let line = format!("输入未发送：{}：{}", f.code, f.message);
            app.settle(exchange_id, Fact::Failed { line });
        }
        None => {
            app.settle(
                exchange_id,
                Fact::LocalRefusal {
                    line: "输入未发送：没有附着的 Run".to_owned(),
                },
            );
        }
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
        Request::Start { .. } => {
            app.settle(
                exchange_id,
                Fact::LocalRefusal {
                    line: "未提交：没有可提交的目标".to_owned(),
                },
            );
        }
        Request::Attach(_) | Request::ResolveTarget { .. } => {}
    }
}

/// Record one input's worker result. `None` means there was no attached run, so nothing was sent.
/// The effect names its submission by `exchange_id` (M4T02S4-106). Only a 202 opens the
/// exchange; any refusal keeps the editor, the target and zero acceptance facts (M4T02S4-202).
fn deliver_input(app: &mut App, exchange_id: &str, sent: Option<Sent>) {
    let Some(sent) = sent else {
        // A local refusal is the machine's to write: the discarded exchange's error before any
        // POST, the pinned refusal after one, each once (M4T02S4-600).
        app.settle(
            exchange_id,
            Fact::LocalRefusal {
                line: "输入未发送：没有附着的 Run".to_owned(),
            },
        );
        return;
    };
    // 202 wins over a later ResumeRun refusal: the input itself was accepted. The accepted
    // command id joins the submission through the state machine, which decides whether its
    // receipt is still awaited (DC-M4T02S4b item 1; M4T02S4-401).
    if let Some(command) = sent.awaiting {
        app.settle(
            exchange_id,
            Fact::Accepted {
                command_id: Some(command),
            },
        );
        for line in sent.said {
            app.outcome(exchange_id, said_outcome(line));
        }
        return;
    }
    app.settle(
        exchange_id,
        Fact::Failed {
            line: sent.said.join("；"),
        },
    );
}

/// Record a SetMode the worker already submitted, and take in the answer it read (`run`). A stale `expected_revision` is
/// one refusal and does not submit again (AC-010-02). `None` means there was no attached run.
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
    if let Some(run) = run.as_ref() {
        take_run(app, conn, run);
    }
    match result {
        Ok(_) => app.outcome(
            exchange_id,
            Outcome::answer(format!("SetMode {mode} 已受理")),
        ),
        Err(f) if f.is_unknown() => {
            app.outcome(exchange_id, Outcome::error("未能确认", f.message));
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
    drop(link.take());
    app.take_note(&conn.note);
    *link = Some(conn.bootstrap(&run, app.timeline_active()));
    app.attach(run_id, &label);
    app.projection(&run);
    app.mark_stale();
    if let Ok(runs) = conn.runs() {
        app.list_page(runs, false);
    }
    Ok(())
}

/// A getRun answer read after the attach's: shown, and its first page of inputs asked for, unless a newer one is shown.
fn take_run(app: &mut App, conn: &Conn, run: &Value) {
    if app.projection(run) {
        load_inputs_history(app, conn, run);
    }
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
    app.pages.inputs(
        &conn.connection,
        InputsPageRequest {
            run_id: run_id.to_owned(),
            watermark,
            limit,
            cursor: page_ref["cursor"].as_str().unwrap_or_default().to_owned(),
        },
        true,
    );
}

fn load_next_inputs_page(app: &mut App, conn: &Conn, req: InputsPageRequest) {
    app.pages.inputs(&conn.connection, req, false);
}

fn endpoint_of(link: &Link) -> worker::Endpoint {
    worker::Endpoint {
        connection: Arc::clone(&link.connection),
        run_id: link.run_id.clone(),
    }
}

fn endpoint_of_conn(conn: &Conn) -> worker::Endpoint {
    worker::Endpoint {
        connection: Arc::clone(&conn.connection),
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
    debug_worker_panic();
    let port = CmdPort {
        connection: Arc::clone(&job.endpoint.connection),
        run_id: job.endpoint.run_id.clone(),
    };
    let done = match &job.work {
        worker::Work::Timeline(query) => worker::Done::Timeline(
            crate::timeline::load_timeline(&job.endpoint.connection.host(), query)
                .map_err(|error| error.to_string()),
        ),
        worker::Work::TimelineDetail(query) => worker::Done::TimelineDetail(
            crate::timeline::detail::load_detail(&job.endpoint.connection.host(), query),
        ),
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
                crate::client::submit_on_connection(
                    job.endpoint.connection.project(),
                    &job.endpoint.connection.host(),
                    command,
                )
                .map(|accepted| accepted["run_id"].as_str().unwrap_or_default().to_owned()),
            )
        }
        worker::Work::Bound(Request::SetMode(mode)) => {
            let mode = mode.clone();
            let result = run_of(&port).and_then(|run| {
                let revision = run["revision"].as_i64().unwrap_or_default();
                submit_set_mode(&port, &job.endpoint.run_id, &mode, revision)
            });
            set_mode_done(&port, mode, result, None)
        }
        worker::Work::NextMode(cycle) => {
            // One read decides both what is asked for and the revision it is asked at; no second try.
            let read = run_of(&port);
            let next = read.as_ref().map_err(Clone::clone).and_then(|run| {
                app::next_mode_of(cycle, run)
                    .zip(run["revision"].as_i64())
                    .ok_or_else(|| Failure::unreachable("read failed"))
            });
            let mode = next
                .as_ref()
                .map_or(String::new(), |(mode, _)| mode.clone());
            let result = next.and_then(|(mode, revision)| {
                submit_set_mode(&port, &job.endpoint.run_id, &mode, revision)
            });
            set_mode_done(&port, mode, result, read.ok())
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
        exchange_id: job.exchange_id,
        work: job.work,
        done,
    }
}

/// A control queued by the draw thread is observable before its worker can POST it.
fn debug_queued_control(kind: &str) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_COMMAND_LOG") {
        let line = json!({ "queued_control": kind }).to_string();
        crate::debug_hold::append_line(Path::new(&path), &line);
    }
    #[cfg(not(debug_assertions))]
    let _ = kind;
}

/// The decoder's retained unfinished paste bytes; a logical bound, not an RSS measurement.
fn debug_paste_buffer(decoder: &input::Decoder) {
    #[cfg(debug_assertions)]
    if let (Some(path), Some(held)) = (std::env::var_os("HOH_DEBUG_TUI_KEYS"), decoder.paste_held())
    {
        crate::debug_hold::append_line(Path::new(&path), &json!({"paste_held":held}).to_string());
    }
    #[cfg(not(debug_assertions))]
    let _ = decoder;
}

/// The real decoder's key, before App dispatch; never injected or changed by this debug hook.
fn debug_decoded_key(key: &KeyEvent) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_KEYS") {
        let line = json!({ "code": format!("{:?}", key.code), "modifiers": key.modifiers.bits() })
            .to_string();
        crate::debug_hold::append_line(Path::new(&path), &line);
    }
    #[cfg(not(debug_assertions))]
    let _ = key;
}

/// The real decoder's mouse event, before App dispatch, in the same debug key log (M4-T07 S3).
fn debug_decoded_mouse(mouse: &MouseEvent) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_KEYS") {
        let line = json!({
            "mouse": format!("{:?}", mouse.kind),
            "column": mouse.column,
            "row": mouse.row,
            "modifiers": mouse.modifiers.bits(),
        })
        .to_string();
        crate::debug_hold::append_line(Path::new(&path), &line);
    }
    #[cfg(not(debug_assertions))]
    let _ = mouse;
}

/// Debug builds only: `HOH_DEBUG_TUI_COMMAND_LOG=<path>` also gets `{"bound": id}` when the draw
/// thread binds a command id before queueing it, so the PTY test can compare it with the id of
/// the first POST (M4T02S4-109). The line is published whole, with the worker's command line.
/// Release builds write nothing.
fn debug_bound_command(command_id: &str) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_COMMAND_LOG") {
        let line = json!({ "bound": command_id }).to_string();
        crate::debug_hold::append_line(Path::new(&path), &line);
    }
    #[cfg(not(debug_assertions))]
    let _ = command_id;
}

/// Debug builds only: `HOH_DEBUG_TUI_WORKER_PANIC=<path>` makes the next command job panic once
/// while the file exists (the job removes it), so the PTY test sees the worker's panic caught
/// and the terminal kept (M4T02S4-105). Release builds have no such entry.
fn debug_worker_panic() {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_WORKER_PANIC")
        && std::fs::remove_file(&path).is_ok()
    {
        panic!("HOH_DEBUG_TUI_WORKER_PANIC: a worker panic asked for by the PTY test");
    }
}

fn run_of(port: &impl Port) -> Result<Value, Failure> {
    port.run()?
        .ok_or_else(|| Failure::unreachable("Run 不存在"))
}

/// What became of a SetMode, with the newest answer: the one read after its 202, else the one it was decided on.
fn set_mode_done(
    port: &impl Port,
    mode: String,
    result: Result<Value, Failure>,
    read: Option<Value>,
) -> worker::Done {
    let after = result.is_ok().then(|| port.run().ok().flatten()).flatten();
    let run = after.or(read);
    worker::Done::SetMode { mode, result, run }
}

fn submit_set_mode(
    port: &impl Port,
    run_id: &str,
    mode: &str,
    revision: i64,
) -> Result<Value, Failure> {
    let revision = debug_setmode_revision(revision);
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
            app.settle(exchange_id, Fact::Accepted { command_id: None });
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
            let line = if f.is_unknown() {
                format!("输入{}", f.message)
            } else if f.status == Some(503) {
                format!("未提交：未接受：{}：{}", f.code, f.message)
            } else {
                format!("未提交：{}：{}", f.code, f.message)
            };
            app.settle(exchange_id, Fact::Failed { line });
        }
    }
}

fn apply_effect(app: &mut App, conn: &Conn, link: &mut Option<Link>, effect: worker::Effect) {
    let exchange_id = effect.exchange_id;
    if let worker::Done::Panicked(why) = effect.done {
        // Whether the POST reached the host is unknown: no acceptance is claimed (M4T02S4-105).
        let line = format!("结果未知：命令线程出错（{why}），未确认受理");
        match effect.work {
            worker::Work::Timeline(query) => {
                app.apply_timeline_read(&query, Err(format!("Timeline: {why}")))
            }
            worker::Work::TimelineDetail(query) => {
                app.apply_timeline_detail(&query, Err(format!("Timeline 详情: {why}")))
            }
            worker::Work::Control(kind) => control(app, &kind, format!("{kind} 未能确认：{line}")),
            worker::Work::Bound(
                Request::Input(_) | Request::InputTo { .. } | Request::Start { .. },
            ) => app.settle(
                &exchange_id,
                Fact::Failed {
                    line: format!("输入{line}"),
                },
            ),
            worker::Work::Bound(_) | worker::Work::NextMode(_) => {
                app.outcome(&exchange_id, Outcome::error("未能确认", line));
            }
        }
        return;
    }
    match effect.work {
        worker::Work::Timeline(query) => {
            let result = match effect.done {
                worker::Done::Timeline(result) => result,
                _ => Err("Timeline: unexpected worker result".to_owned()),
            };
            app.apply_timeline_read(&query, result);
        }
        worker::Work::TimelineDetail(query) => {
            let result = match effect.done {
                worker::Done::TimelineDetail(result) => result,
                _ => Err("Timeline 详情: unexpected worker result".to_owned()),
            };
            app.apply_timeline_detail(&query, result);
        }
        worker::Work::Control(_) => {
            let worker::Done::Control { kind, line } = effect.done else {
                return;
            };
            if kind.is_empty() {
                return;
            }
            control(app, &kind, line);
        }
        worker::Work::NextMode(_) => {
            if let worker::Done::SetMode { mode, result, run } = effect.done {
                set_mode(app, conn, &exchange_id, &mode, Some(result), run);
            }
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
    exchange_id: String,
    request: Request,
) -> bool {
    let send = |app: &mut App,
                endpoint: worker::Endpoint,
                work: worker::Work,
                command_id: Option<String>| {
        let queued = jobs
            .send(worker::Job {
                exchange_id: exchange_id.clone(),
                endpoint,
                work,
                command_id,
            })
            .is_ok();
        if !queued {
            // The worker is gone (M4T02S4-105): nothing was sent. A pending submission is
            // refused through the state machine; another exchange records the error.
            let line = "未发送：命令线程已退出，脱离后重新附着可再试".to_owned();
            if app.submit_is_in_flight() {
                app.settle(
                    &exchange_id,
                    Fact::Failed {
                        line: format!("输入{line}"),
                    },
                );
            } else {
                app.outcome(&exchange_id, Outcome::error("未发送", line));
            }
        }
        queued
    };
    if matches!(request, Request::Start { .. }) {
        // Bind before the worker POSTs. The acceptance echo can arrive on the next
        // poll, before this effect is applied, and must find this exchange.
        let command_id = crate::client::new_id();
        app.bind_command(&exchange_id, &command_id);
        debug_bound_command(&command_id);
        return send(
            app,
            endpoint_of_conn(conn),
            worker::Work::Bound(request),
            Some(command_id),
        );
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
                debug_bound_command(&command_id);
                Some(command_id)
            }
            _ => None,
        };
        let work = match request {
            Request::CycleMode => worker::Work::NextMode(app.mode_cycle.clone()),
            request => worker::Work::Bound(request),
        };
        return send(app, endpoint, work, command_id);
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
    held: &mut std::collections::VecDeque<(String, Request)>,
    in_flight: &mut u64,
) -> bool {
    if *in_flight != 0 {
        return false;
    }
    let mut dirty = false;
    while *in_flight == 0 {
        if held.is_empty() {
            held.extend(app.take_held_requests());
        }
        let Some((exchange_id, request)) = held.pop_front() else {
            break;
        };
        let queued = dispatch_one(app, conn, link, jobs, exchange_id, request);
        for item in app.take_held_requests().into_iter().rev() {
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

/// How the event loop runs one content block job: against the host the connection found last, copies under the
/// project.
type BlockRun = Arc<dyn Fn(app::blocks::Job) -> app::blocks::JobDone + Send + Sync>;

/// The content blocks' loads that answered and job results that came back, then the jobs the keys asked for, handed
/// to the blocks' one job queue with their generation (a GET or an export blocks; the draw thread never waits for it;
/// DC-T05S5A-FIX1 rules 1 and 2). True when the frame changed.
fn pump_blocks(
    app: &mut App,
    queue: &block_queue::BlockQueue,
    run: &BlockRun,
    done: &std::sync::mpsc::Sender<app::blocks::JobDone>,
    results: &std::sync::mpsc::Receiver<app::blocks::JobDone>,
) -> bool {
    let mut changed = app.poll_blocks();
    while let Ok(result) = results.try_recv() {
        app.block_job_done(result);
        changed = true;
    }
    for job in app.take_block_jobs() {
        let (done, run) = (done.clone(), run.clone());
        // A job that panics still answers, as a failure, and frees its slot (S5AMEM-R-104).
        let panicked = job.panicked();
        queue.submit(
            job.tag().generation,
            Box::new(move || {
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job)))
                    .unwrap_or(panicked);
                let _ = done.send(answer);
            }),
        );
        changed = true;
    }
    changed
}

/// The Status page's count of `.hoh/exports`: asked for, it is one job of the blocks' queue, never the draw's
/// (DC-T05S5A-FIX1 rule 5); its answer is cached with the second it was counted at. True when the frame changed.
fn pump_usage(
    app: &mut App,
    queue: &block_queue::BlockQueue,
    done: &std::sync::mpsc::Sender<app::ExportsUsageResult>,
    results: &std::sync::mpsc::Receiver<app::ExportsUsageResult>,
) -> bool {
    let mut changed = false;
    while let Ok(usage) = results.try_recv() {
        app.exports_usage_done(usage, statusline::now_epoch_secs());
        changed = true;
    }
    if let Some(root) = app.take_usage_request() {
        let done = done.clone();
        // Not of a block generation: a reset never drops it.
        queue.submit(
            u64::MAX,
            Box::new(move || {
                let _ = done.send(app::count_exports_usage(&root));
            }),
        );
    }
    changed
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
    // The connection's state as the event loop last showed it (DC-FLAKE69-HOST H5).
    let mut connection_shown: Option<String> = None;
    // `spawn` drops the `JoinHandle`. Returning from this loop drops both channels and does not
    // join, so detach is not ordered behind an in-flight POST or `busy_timeout` (ADR-041 S4).
    let (jobs, effects) = worker::spawn();
    let mut in_flight = 0u64;
    let mut worker_gone = false;
    let mut held = std::collections::VecDeque::<(String, Request)>::new();
    // Keys already in the read that put a submission in flight, applied once it is accepted.
    let mut deferred = std::collections::VecDeque::<HeldInput>::new();
    // The content blocks read segments from the host found last; their evidence/task reads and copies run on threads
    // of their own and come back here (M4-T05 S5a). Read-only GETs and a file under `.hoh/exports`, never a command.
    app.set_block_fetch(Arc::new(block_fetch(conn)));
    let (block_done, block_results) = std::sync::mpsc::channel::<app::blocks::JobDone>();
    // One queue for every block job, two workers at most; closed when this loop returns, never joined (ADR-041 S4).
    let block_queue = block_queue::BlockQueue::waking()?;
    let mut wait_until = None;
    let _close_blocks = block_queue::CloseOnDrop(block_queue.clone());
    let (usage_done, usage_results) = std::sync::mpsc::channel::<app::ExportsUsageResult>();
    app.set_block_queue(block_queue.clone());
    let block_run: BlockRun = {
        let connection = conn.connection.clone();
        let project = app.project_root().map(Path::to_path_buf);
        Arc::new(move |job| {
            app::blocks::run_job(
                job,
                &connection.host(),
                project.as_deref(),
                crate::signals::spawner(),
            )
        })
    };
    loop {
        let sig = signal.load(Ordering::SeqCst);
        if sig != 0 {
            #[cfg(debug_assertions)]
            if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_IO_AND_SIGNAL") {
                let _ = std::fs::write(&path, b"io-and-signal");
                return Err(std::io::Error::other("HOH_DEBUG_TUI_IO_AND_SIGNAL"));
            }
            return Ok(End::Signal(sig));
        }
        if pages::poll(app, conn) {
            dirty = true;
        }
        // Changing scope replaces the same S4 reader just as attaching another Run does.
        // Drop its stop owner before starting the replacement; there is no Timeline reader loop.
        let project_events = app.timeline_active();
        if link.as_ref().is_some_and(|link| {
            link.project_events != project_events
                && !link.budget.first_paint.load(Ordering::Acquire)
        }) || (project_events && link.is_none())
        {
            let run_id = link
                .as_ref()
                .map(|link| link.run_id.clone())
                .unwrap_or_default();
            let h = link
                .as_ref()
                .filter(|l| !l.budget.first_paint.load(Ordering::Acquire))
                .map_or(0, |l| l.budget.applied.load(Ordering::Acquire));
            drop(link.take());
            if project_events || !run_id.is_empty() {
                *link = Some(conn.resume(&run_id, project_events, h));
            }
        }
        let mut behind = false;
        if let Some(link) = link.as_ref() {
            let round = take_events_until(app, link, || stdin_ready(&stdin));
            dirty |= round.changed;
            behind = round.behind;
        }
        loop {
            match effects.try_recv() {
                Ok(effect) => {
                    if !matches!(
                        effect.work,
                        worker::Work::Timeline(_) | worker::Work::TimelineDetail(_)
                    ) {
                        in_flight = in_flight.saturating_sub(1);
                    }
                    apply_effect(app, conn, link, effect);
                    dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // Fatal for what was in flight, not for the shell: the terminal stays in TUI
                    // mode until a normal exit (M4T02S4-105).
                    if !worker_gone {
                        worker_gone = true;
                        in_flight = 0;
                        app.lose_pending(
                            "结果未知：命令线程已退出，未确认受理；脱离后重新附着可再试".to_owned(),
                        );
                        dirty = true;
                    }
                    break;
                }
            }
        }
        if let Some(end) = settle_tail(app, link, &jobs, &mut in_flight, &mut deferred, &mut dirty)
        {
            return Ok(end);
        }
        if pump_requests(app, conn, link, &jobs, &mut held, &mut in_flight) {
            dirty = true;
        }
        if pump_blocks(app, &block_queue, &block_run, &block_done, &block_results)
            | pump_usage(app, &block_queue, &usage_done, &usage_results)
        {
            dirty = true;
        }
        // The connection's state as its requests found it (M4-T05 S5a-2); a change is drawn at once, though no
        // event came (DC-FLAKE69-HOST H5, R-103: a 403 on an already stale screen kept `host 已连接`).
        let refused = conn.refused();
        if show_connection(app, &mut connection_shown, refused.as_deref()) {
            dirty = true;
        }
        if resized.swap(false, Ordering::SeqCst) {
            dirty = true;
        }
        // Paint before waiting, so a frame that only changed from SSE is on screen.
        let woke = paint_then_wait(
            &mut decoder,
            || {
                paint(&mut terminal, app, &mut dirty)?;
                if let Some(current) = link.as_ref() {
                    if !app.is_stale()
                        && current.budget.caught.load(Ordering::Acquire)
                        && current.budget.first_paint.swap(false, Ordering::AcqRel)
                    {
                        crate::client::transport("stable");
                    }
                    #[cfg(debug_assertions)]
                    if std::env::var_os("HOH_DEBUG_TUI_TRANSPORT").is_some() {
                        if let Some(sample) = app
                            .owner_sample(current.budget.counters(), conn.connection.page_counts())
                        {
                            crate::client::transport(&format!("owners {sample}"));
                        }
                        crate::client::transport(&format!(
                            "queue {:?} pages {:?}",
                            current.budget.counters(),
                            conn.connection.page_counts()
                        ));
                    }
                }
                Ok(())
            },
            |timeout| {
                // A block wake is neither input nor an idle timeout. Keep the original
                // deadline across redraws, including the lone Esc and split UTF-8 waits.
                let now = std::time::Instant::now();
                let until = wait_until.get_or_insert(now + timeout);
                let left = timeout.min(until.saturating_duration_since(now));
                wait_behind(
                    &stdin,
                    left,
                    (!left.is_zero()).then_some(&block_queue),
                    behind,
                )
            },
        )?;
        if matches!(woke, Wait::Input | Wait::Idle) {
            wait_until = None;
        }
        let idle = match woke {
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
            Wait::Interrupted | Wait::Blocks | Wait::Events => continue,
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
            Some(End::Left(exit)) => {
                if let Some(end) = leave_or_control(app, link, &jobs, &mut in_flight, exit) {
                    return Ok(end);
                }
                dirty = true;
            }
            Some(end) => return Ok(end),
            None => {}
        }
        // Keys may have queued a command. Enqueue it before the next poll, still without waiting.
        if pump_requests(app, conn, link, &jobs, &mut held, &mut in_flight) {
            dirty = true;
        }
        // A local refusal can end the hold without a worker effect. Settle the tail, then send it.
        if let Some(end) = settle_tail(app, link, &jobs, &mut in_flight, &mut deferred, &mut dirty)
        {
            return Ok(end);
        }
        if pump_requests(app, conn, link, &jobs, &mut held, &mut in_flight) {
            dirty = true;
        }
        if pump_blocks(app, &block_queue, &block_run, &block_done, &block_results)
            | pump_usage(app, &block_queue, &usage_done, &usage_results)
        {
            dirty = true;
        }
        // Draw the key before a scroll-triggered inputs GET and before the next `take_events`.
        // The response will be polled after the next input turn.
        paint(&mut terminal, app, &mut dirty)?;
        if let Some(req) = app.take_pending_inputs_page() {
            load_next_inputs_page(app, conn, req);
            dirty = true;
            paint(&mut terminal, app, &mut dirty)?;
        }
        // A drawer opened by the key just drawn reads its first page: a GET, never a command.
        if let Some(read) = app.take_pending_drawer_read() {
            load_drawer(app, conn, &read);
            dirty = true;
            paint(&mut terminal, app, &mut dirty)?;
        }
        if let Some(query) = app.take_pending_timeline_detail() {
            let work = worker::Work::TimelineDetail(query.clone());
            if jobs
                .send(worker::Job {
                    exchange_id: "timeline-detail".to_owned(),
                    endpoint: endpoint_of_conn(conn),
                    work,
                    command_id: None,
                })
                .is_err()
            {
                app.apply_timeline_detail(
                    &query,
                    Err("Timeline 详情: worker unavailable".to_owned()),
                );
                dirty = true;
            }
        }
        if let Some(query) = app.take_pending_timeline_read() {
            let work = worker::Work::Timeline(query.clone());
            if jobs
                .send(worker::Job {
                    exchange_id: "timeline-read".to_owned(),
                    endpoint: endpoint_of_conn(conn),
                    work,
                    command_id: None,
                })
                .is_err()
            {
                app.apply_timeline_read(&query, Err("Timeline: worker unavailable".to_owned()));
                dirty = true;
            }
        }
        // `connection.reconnect` (M4-T05 S5a-2, lead ruling Q2).
        if app.take_pending_reconnect() {
            let _ = reconnect_shown(app, conn, link, &mut connection_shown);
            dirty = true;
        }
        // Focus reads its pinned slice from `GET /v1/runs/{run_id}/timeline?level=agent&...`
        // (read-only GET, never a command or spawn; AC-011-02 / AC-011-03).
        if let Some(query) = app.take_pending_focus_read() {
            load_focus_view(app, conn, &query);
            dirty = true;
            paint(&mut terminal, app, &mut dirty)?;
        }
    }
}

/// Draws a change of the connection's refusal (H5). `shown` is the text the event loop drew last. The same text
/// is not drawn again; a successful reconnect clears it ([`reconnect_shown`], FL69-R-204) so a refusal that
/// repeats that text is drawn.
fn show_connection(app: &mut App, shown: &mut Option<String>, refused: Option<&str>) -> bool {
    if shown.as_deref() == refused {
        return false;
    }
    app.set_connection(refused);
    *shown = refused.map(str::to_owned);
    true
}

/// `connection.reconnect`, then the event loop's memory of the refusal it drew. A success clears that memory
/// (FL69-R-204) so the same refusal afterwards is shown again.
fn reconnect_shown(
    app: &mut App,
    conn: &Conn,
    link: &mut Option<Link>,
    shown: &mut Option<String>,
) -> Result<(), String> {
    let result = reconnect(app, conn, link);
    if result.is_ok() {
        *shown = None;
    }
    result
}

/// What `connection.reconnect` reads with the credentials it found: the attached run (getRun), else the runs.
enum Snapshot {
    Run(Value),
    Runs(crate::client::RunsPage),
}

/// `connection.reconnect` (M4-T05 S5a-2, lead ruling Q2): the credentials read again (`ensure`), the snapshot taken
/// with them (getRun of the attached run, else the runs), and only then the stream opened again. Until all of it
/// succeeded the connection stays stale and sends nothing else; why not is said.
fn reconnect(app: &mut App, conn: &Conn, link: &mut Option<Link>) -> Result<(), String> {
    let run_id = app.attached_run_id().map(str::to_owned);
    let (connection, path) = (
        conn.connection.clone(),
        run_id
            .as_deref()
            .map(|id| format!("/v1/runs/{}", crate::client::encode(id))),
    );
    let taken = waited(crate::signals::wait(move || {
        connection.reconnect(|found| match &path {
            Some(path) => {
                // No frame is drawn while this read is awaited: what the connection is meanwhile, for the PTY test.
                #[cfg(debug_assertions)]
                crate::debug_hold::mark(
                    "reconnect-getrun",
                    &connection.refused().unwrap_or_default(),
                );
                match crate::client::call(found, "GET", path, None) {
                    Ok(reply) if reply.status == 200 => Ok(Snapshot::Run(reply.json())),
                    Ok(reply) => Err(format!("getRun 答 {}", reply.status)),
                    Err(e) => Err(e.to_string()),
                }
            }
            None => crate::client::runs_page(found, None)
                .map(Snapshot::Runs)
                .map_err(|f| format!("{}：{}", f.code, f.message)),
        })
    }));
    let taken = match taken {
        Ok(taken) => taken,
        Err(why) => {
            app.say(format!("重新连接失败：{why}；连接仍认证失效"));
            return Err(why);
        }
    };
    drop(link.take());
    app.pages = pages::Reads::default();
    app.reset_blocks();
    app.take_note(&conn.note);
    app.read_focus_again();
    app.set_connection(None);
    let project_events = app.timeline_active();
    match taken {
        Snapshot::Run(run) => {
            app.mark_stale();
            *link = Some(conn.bootstrap(&run, project_events));
        }
        Snapshot::Runs(runs) => {
            app.list_page(runs, false);
            if project_events {
                *link = Some(conn.resume("", true, 0));
            }
        }
    }
    Ok(())
}

/// The content blocks' segment reads, from the connection's host.
fn block_fetch(conn: &Conn) -> app::blocks::HostFetch {
    app::blocks::HostFetch::new(conn.connection.clone())
}

fn load_focus_view(app: &mut App, conn: &Conn, query: &crate::focus::FocusQuery) {
    let seek = app.focus_seek.take();
    app.pages.focus(&conn.connection, query.clone(), seek);
    #[cfg(test)]
    pages::drain(app, conn);
}

/// The first page of a drawer's read-only route (`GET /v1/runs/{run_id}/{tasks|issues|evidence}`,
/// limit 100, CR-028 §4). A refusal or an unreachable host is shown in the drawer, not retried.
fn load_drawer(app: &mut App, conn: &Conn, read: &app::DrawerRead) {
    let path = format!(
        "/v1/runs/{}/{}?limit=100",
        crate::client::encode(&read.run_id),
        read.kind.route()
    );
    let page = match conn.get(&path) {
        Ok(reply) if reply.status == 200 => Ok(reply.json()),
        Ok(reply) => {
            let error = reply.json();
            Err(format!(
                "{} {}",
                reply.status,
                error["code"].as_str().unwrap_or("refused")
            ))
        }
        Err(why) => Err(why),
    };
    app.apply_drawer_page(read, page);
}

/// A Ctrl+C menu choice. Pause and Cancel go to the worker and the shell stays; Detach (or any
/// other way out) ends the loop. The same for a key typed now and one from a same-read tail
/// (M4T02S4-114).
fn leave_or_control(
    app: &mut App,
    link: &Option<Link>,
    jobs: &std::sync::mpsc::Sender<worker::Job>,
    in_flight: &mut u64,
    exit: Exit,
) -> Option<End> {
    let kind = match exit {
        Exit::Pause => "PauseRun",
        Exit::Cancel => "CancelRun",
        other => return Some(End::Left(other)),
    };
    if let Some(current) = link.as_ref() {
        let queued = jobs
            .send(worker::Job {
                exchange_id: String::new(),
                endpoint: endpoint_of(current),
                work: worker::Work::Control(kind.to_owned()),
                command_id: None,
            })
            .is_ok();
        if queued {
            debug_queued_control(kind);
            *in_flight += 1;
        } else {
            control(app, kind, format!("{kind} 未发送：命令线程已退出"));
        }
    }
    None
}

/// The same-read tail once the submission is no longer pending. After an acceptance it is typed
/// as if just read. After a refusal it is dropped: its Enter must not carry the refused text
/// into a new command (M4T02S4-104).
fn settle_tail(
    app: &mut App,
    link: &Option<Link>,
    jobs: &std::sync::mpsc::Sender<worker::Job>,
    in_flight: &mut u64,
    deferred: &mut std::collections::VecDeque<HeldInput>,
    dirty: &mut bool,
) -> Option<End> {
    if app.submit_is_in_flight() {
        return None;
    }
    if app.take_drop_tail() {
        if !deferred.is_empty() {
            deferred.clear();
            *dirty = true;
        }
        return None;
    }
    if deferred.is_empty() {
        return None;
    }
    *dirty = true;
    let exit = flush_deferred(app, deferred)?;
    leave_or_control(app, link, jobs, in_flight, exit)
}

/// One input that arrived in the same read as the Enter that put a host submit in flight.
/// It is applied after that hold ends, so a pasted next command is not concatenated onto the draft.
enum HeldInput {
    Key(KeyEvent),
    Paste(String),
    PasteRefused(crate::input_model::multiline::InputTooLarge),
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
            HeldInput::PasteRefused(error) if deferring => {
                deferred.push_back(HeldInput::PasteRefused(error))
            }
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
            HeldInput::PasteRefused(error) => app.paste_refused(error),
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
        let event = decoder.next(idle);
        debug_paste_buffer(decoder);
        if let Some(error) = decoder.take_paste_error() {
            if deferring {
                deferred.push_back(HeldInput::PasteRefused(error));
            } else {
                app.paste_refused(error);
            }
            *dirty = true;
            continue;
        }
        match event? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                debug_decoded_key(&key);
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
                debug_decoded_mouse(&mouse);
                app.mouse(mouse);
                *dirty = true;
            }
            _ => {}
        }
    }
}

/// How long the loop waits for input while `decoder` holds what it holds. An unfinished escape sequence is settled
/// at its deadline, however its bytes trickle in (CR-028 section 4).
fn input_wait(decoder: &input::Decoder) -> Duration {
    match decoder.pending() {
        input::Pending::Nothing => TICK,
        input::Pending::Esc => ESC_WAIT,
        input::Pending::Sequence => decoder.deadline().map_or(SEQUENCE_WAIT, |deadline| {
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(SEQUENCE_WAIT)
        }),
    }
}

/// The loop's step before its wait, and the wait (T07S3B-R-350): draw what changed, then wait no longer than what
/// `decoder` holds allows. Nothing here moves a deadline: an unfinished `ESC [` / `ESC O` sequence is settled 500 ms
/// of wall-clock time after its first two bytes, however long the draw took and whether or not typed bytes are
/// already queued (CR-028 section 4, T07S3B-R-209). `event_loop` waits only through this, and the decoder's R-209
/// tests drive it with a slow draw. The decoder is lent mutably: whatever the loop does to it between its draw and
/// its wait belongs here, where those tests see it.
fn paint_then_wait(
    decoder: &mut input::Decoder,
    paint: impl FnOnce() -> std::io::Result<()>,
    wait: impl FnOnce(Duration) -> std::io::Result<Wait>,
) -> std::io::Result<Wait> {
    paint()?;
    wait(input_wait(decoder))
}

/// How a wait for input ended.
enum Wait {
    /// There is something to read.
    Input,
    /// Nothing came within the time.
    Idle,
    /// The queue finished work. Pump its answers before waiting again.
    Blocks,
    /// Events are queued. Take them before waiting again.
    Events,
    /// A signal came: its flag is to be looked at.
    Interrupted,
}

/// Wait for terminal input or a block completion. A hung-up terminal is an error.
/// Never read the terminal here. The nonblocking stdin probe subscribes only to stdin.
fn wait(
    stdin: &impl std::os::fd::AsFd,
    timeout: Duration,
    blocks: Option<&block_queue::BlockQueue>,
) -> std::io::Result<Wait> {
    let wake = blocks
        .map(block_queue::BlockQueue::wake_fd)
        .transpose()?
        .flatten();
    let input = PollFd::new(stdin, PollFlags::IN);
    let mut only;
    let mut both;
    let fds: &mut [_] = if let Some(fd) = wake {
        both = [input, PollFd::new(fd, PollFlags::IN)];
        &mut both
    } else {
        only = [input];
        &mut only
    };
    let limit = Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    match rustix::event::poll(fds, Some(&limit)) {
        Ok(0) => Ok(Wait::Idle),
        Ok(_)
            if fds[0]
                .revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) =>
        {
            Err(hangup())
        }
        Ok(_) if fds[0].revents().contains(PollFlags::IN) => Ok(Wait::Input),
        Ok(_) => {
            // There is one reader. One eventfd read clears all completions up to
            // this point. Later completions stay readable for the following wait.
            let fd = wake.ok_or_else(hangup)?;
            rustix::io::retry_on_intr(|| rustix::io::read(fd, &mut [0_u8; 8]))?;
            Ok(Wait::Blocks)
        }
        Err(rustix::io::Errno::INTR) => Ok(Wait::Interrupted),
        Err(e) => Err(e.into()),
    }
}

/// [`wait`], but only a look when the loop is `behind` with its events. Ending that look is no idle timeout (a lone Esc
/// and a split UTF-8 character keep their time): once `left` is over the wait ends as any other.
fn wait_behind(
    stdin: &impl std::os::fd::AsFd,
    left: Duration,
    blocks: Option<&block_queue::BlockQueue>,
    behind: bool,
) -> std::io::Result<Wait> {
    if !behind || left.is_zero() {
        return wait(stdin, left, blocks);
    }
    Ok(match wait(stdin, Duration::ZERO, blocks)? {
        Wait::Idle => Wait::Events,
        woke => woke,
    })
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
    matches!(wait(stdin, Duration::ZERO, None), Ok(Wait::Input))
}

fn debug_frame_path() -> Option<std::path::PathBuf> {
    #[cfg(debug_assertions)]
    {
        std::env::var_os("HOH_DEBUG_TUI_FRAME").map(std::path::PathBuf::from)
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// Draw when `dirty`. One place so a key is painted before the next event batch and before poll.
fn paint<W: std::io::Write>(
    terminal: &mut Terminal<CrosstermBackend<terminal::Output<'_, W>>>,
    app: &App,
    dirty: &mut bool,
) -> std::io::Result<()> {
    paint_cycle(
        |render| terminal.draw(|frame| render(frame)).map(|done| done.area),
        app,
        dirty,
        debug_frame_path().as_deref(),
    )
}

fn paint_cycle<E>(
    draw: impl FnOnce(&mut dyn FnMut(&mut ratatui::Frame)) -> Result<ratatui::layout::Rect, E>,
    app: &App,
    dirty: &mut bool,
    debug_frame: Option<&Path>,
) -> Result<(), E> {
    if !*dirty {
        return Ok(());
    }
    let now = statusline::now_epoch_secs();
    #[cfg(debug_assertions)]
    let began = std::time::Instant::now();
    let drawn = draw(&mut |frame| app.draw_at(frame, now))?;
    #[cfg(debug_assertions)]
    crate::debug_hold::timed(|us| json!({"drawn": us(began)}));
    write_debug_draft(app);
    write_debug_frame(app, drawn, debug_frame, now);
    *dirty = false;
    debug_panic();
    Ok(())
}

/// Debug builds only: `HOH_DEBUG_TUI_DRAFT=<path>` rewrites `{"draft","target"}` after each draw so a
/// 32KiB draft can be compared verbatim (ADR-041 S4 decision 37). Release builds write nothing.
fn write_debug_draft(app: &App) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_DRAFT") {
        write_debug_draft_at(app, Path::new(&path));
    }
    #[cfg(not(debug_assertions))]
    let _ = app;
}

/// One frame's draft record at `path`. The body is written beside `path` and renamed over it, so a
/// reader sees the previous complete record or this one. `std::fs::write` truncated `path` first,
/// and a reader then saw an empty file or a page-sized prefix (FLAKE-8).
#[cfg(debug_assertions)]
fn write_debug_draft_at(app: &App, path: &Path) {
    // `cursor` (a byte offset) and the content block anchor let a PTY test compare the real editor and anchor before
    // and after a block action (M4-T05 S5a, lead ruling Q10; S4 201).
    let (block, offset) = app.block_anchor_debug();
    let (load, settled) = app.block_load_debug();
    let (pending, timeline_settled) = app.timeline_load_debug();
    let held = match app.block_body_debug() {
        Some((seq, bytes, sha256)) => json!({"seq": seq, "bytes": bytes, "sha256": sha256}),
        None => serde_json::Value::Null,
    };
    let body = json!({
        "draft": app.draft_debug(),
        "target": app.target_debug(),
        "cursor": app.cursor_debug(),
        "block": block,
        "block_offset": offset,
        "block_layers": app.block_layers_debug(),
        "block_load": load,
        "block_body": held,
        "block_settled": settled,
        "timeline": { "pending": pending, "settled": timeline_settled },
        "legacy_anchor": app.legacy_anchor_debug(),
    });
    crate::debug_hold::publish(path, body.to_string().as_bytes());
}

/// Debug builds only: `HOH_DEBUG_TUI_FRAME=<path>` gets, after each draw, the same App state drawn
/// on a ratatui `TestBackend` of the terminal's size, one string per row (`{"rows": [...]}`, a wide
/// glyph once), written to a temporary file and renamed so a reader never sees half a frame. The
/// PTY test compares it with the real terminal's screen (AC-010-01 "同快照TestBackend与PTY对照",
/// ADR-041 decision 71). Release builds write nothing.
fn write_debug_frame(
    app: &App,
    area: ratatui::layout::Rect,
    path: Option<&Path>,
    now_epoch_secs: u64,
) {
    #[cfg(debug_assertions)]
    if let Some(path) = path {
        let Ok(mut test) =
            Terminal::new(ratatui::backend::TestBackend::new(area.width, area.height));
        if test
            .draw(|frame| app.draw_at(frame, now_epoch_secs))
            .is_err()
        {
            return;
        }
        let rows = canvas::buffer_rows(test.backend().buffer(), area);
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, json!({ "rows": rows }).to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = (app, area, path, now_epoch_secs);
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
        Err(f) if f.is_unknown() => {
            app.outcome(exchange_id, Outcome::error("未能确认", f.message));
        }
        Err(f) => app.outcome(
            exchange_id,
            Outcome::error(
                "答复未受理",
                format!("答复未受理：{}：{}", f.code, f.message),
            ),
        ),
    }
    if let Some(run) = run.as_ref() {
        take_run(app, conn, run);
    }
}

#[cfg(test)]
mod unknown_result {
    use super::{App, Conn, Failure, HostInfo, Outcome, Port, Value, json};

    /// Why the last attempt's outcome is unknown, as `client::submit` says it.
    const WHY: &str =
        "结果未知：最后一次重试 10 s 内没有回答，未确认受理；此前 host 答 503 DB_BUSY";

    fn unknown() -> Failure {
        Failure {
            details: json!({"status": 503, "code": "DB_BUSY", "details": {"reason": "DB_BUSY"}}),
            ..Failure::unreachable(WHY)
        }
    }

    /// A host whose run is in this state; it accepts so many commands, then the last attempt of one is not answered.
    struct Unanswered(&'static str, std::cell::Cell<u8>);

    impl Port for Unanswered {
        fn run(&self) -> Result<Option<Value>, Failure> {
            Ok(Some(
                json!({"run_id": "R", "state": self.0, "revision": 1, "projection": {}}),
            ))
        }

        fn submit(&self, _: Value) -> Result<Value, Failure> {
            match self.1.get() {
                0 => Err(unknown()),
                left => {
                    self.1.set(left - 1);
                    Ok(json!({"command_id": "c", "revision": 2}))
                }
            }
        }
    }

    /// DC-FLAKE71B E3 and E6 (ADR-041 decisions 40 and 41): a command whose last attempt had no answer is said as the
    /// unknown result of a worker that panicked is, with the host's earlier answer, by whatever sent it; never as one the
    /// host did not accept.
    #[test]
    fn flbr100_test_010_03_every_command_says_an_unknown_result_as_decision_41_does()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut problems = Vec::new();
        let mut check = |what: &str, said: &str, want: String| {
            if said != want {
                problems.push(format!("{what}: {said:?}, not {want:?}"));
            }
        };
        let running = |accepts| Unanswered("RUNNING", std::cell::Cell::new(accepts));
        check(
            "an input",
            &super::input(&running(0), "R", "x").said.join("；"),
            format!("输入{WHY}"),
        );
        let stopped = Unanswered("INCOMPLETE", std::cell::Cell::new(1));
        check(
            "the resume after an input",
            &super::input(&stopped, "R", "x").said.join("；"),
            format!("ResumeRun 未能确认：{WHY}"),
        );
        check(
            "a pause",
            &super::control_line(&running(0), "R", "PauseRun"),
            format!("PauseRun 未能确认：{WHY}"),
        );
        let dir = tempfile::tempdir()?;
        let host = HostInfo {
            pid: 1,
            socket: dir.path().join("none"),
            token: "t".to_owned(),
        };
        let conn = Conn::new(dir.path(), host);
        // The other handlers record the failure on their submission's exchange: what each draws is what the unknown
        // result of a panicked worker, `未能确认` and its line, draws there.
        let drawn = |record: &dyn Fn(&mut App, &str)| {
            let mut app = App::open(dir.path());
            let id = app.open_control("某条命令");
            record(&mut app, &id);
            super::tests::screen(&app, 200, 30).join("\n")
        };
        let as_decision_41 = drawn(&|app, id| app.outcome(id, Outcome::error("未能确认", WHY)));
        check(
            "a mode",
            &drawn(&|app, id| super::set_mode(app, &conn, id, "AUTO", Some(Err(unknown())), None)),
            as_decision_41.clone(),
        );
        check(
            "an answer",
            &drawn(&|app, id| {
                super::answer_question(app, &conn, id, "q", "a", Some(Err(unknown())), None);
            }),
            as_decision_41,
        );
        check(
            "a new run",
            &drawn(&|app, id| super::apply_start(app, &conn, &mut None, id, Err(unknown()))),
            drawn(&|app, id| app.outcome(id, super::said_outcome(format!("输入{WHY}")))),
        );
        assert!(problems.is_empty(), "{problems:#?}");
        Ok(())
    }
}

#[cfg(test)]
mod debug_hooks_guard {
    /// CTO decision Q4: every `HOH_DEBUG_` hook in production `hoh-client` source (the TUI's
    /// `HOH_DEBUG_TUI_*` family, the host's `HOH_DEBUG_WRITER_WAIT`, and the hold points'
    /// `HOH_DEBUG_HOLD_DIR` in `debug_hold.rs`) must be gated under `#[cfg(debug_assertions)]`
    /// so release builds compile none of those entries. The names found are compared with the
    /// exact list, so a new hook outside the scanned files, or one the scan misses, fails
    /// (M4T02S4-206, 603).
    #[test]
    fn s3_debug_tui_hooks_are_cfg_debug_assertions_only() {
        let mut found = std::collections::BTreeSet::new();
        for (name, source) in [
            ("tui.rs", include_str!("tui.rs")),
            ("client.rs", include_str!("client.rs")),
            ("debug_hold.rs", include_str!("debug_hold.rs")),
            ("tui/app.rs", include_str!("tui/app.rs")),
            ("tui/corpus.rs", include_str!("tui/corpus.rs")),
            ("tui/fold.rs", include_str!("tui/fold.rs")),
            ("tui/terminal.rs", include_str!("tui/terminal.rs")),
            ("tui/worker.rs", include_str!("tui/worker.rs")),
            (
                "hoh-core persistence/writer.rs",
                include_str!("../../hoh-core/src/persistence/writer.rs"),
            ),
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
                if trimmed.starts_with("//") || !trimmed.contains("HOH_DEBUG_") {
                    continue;
                }
                for (at, _) in trimmed.match_indices("HOH_DEBUG_") {
                    let hook: String = trimmed[at..]
                        .chars()
                        .take_while(|c| c.is_ascii_uppercase() || *c == '_')
                        .collect();
                    found.insert(hook.trim_end_matches('_').to_owned());
                }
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
                    "Q4 violation in {name}:{}: the hook must be inside #[cfg(debug_assertions)]: {trimmed}",
                    idx + 1
                );
            }
        }
        let expected: std::collections::BTreeSet<String> = [
            "HOH_DEBUG_TUI_COMMANDS",
            "HOH_DEBUG_TUI_COMMAND_LOG",
            "HOH_DEBUG_TUI_CORPUS",
            "HOH_DEBUG_TUI_DRAFT",
            "HOH_DEBUG_TUI_DROP_AFTER_SEQ",
            "HOH_DEBUG_TUI_FRAME",
            "HOH_DEBUG_TUI_INIT_FAIL",
            "HOH_DEBUG_TUI_INPUTS_LIMIT",
            "HOH_DEBUG_TUI_IO_AND_SIGNAL",
            "HOH_DEBUG_TUI_KEYS",
            "HOH_DEBUG_TUI_LINK_GATE",
            "HOH_DEBUG_TUI_PANIC",
            "HOH_DEBUG_TUI_PARTIAL_OUTPUT",
            "HOH_DEBUG_TUI_REPLAY_GATE",
            "HOH_DEBUG_TUI_RESTORE_GATE",
            "HOH_DEBUG_TUI_SENDINPUT_REVISION",
            "HOH_DEBUG_TUI_SEQS",
            "HOH_DEBUG_TUI_TRANSPORT",
            "HOH_DEBUG_TUI_SETMODE_REVISION",
            "HOH_DEBUG_TUI_SSE_LAST_EVENT_ID",
            "HOH_DEBUG_TUI_TIMES",
            "HOH_DEBUG_TUI_WIDTH_FAIL",
            "HOH_DEBUG_TUI_WORKER_PANIC",
            "HOH_DEBUG_WRITER_WAIT",
            "HOH_DEBUG_HOLD_DIR",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            found, expected,
            "the debug hooks checked are not the known set"
        );
    }
}

/// FLAKE-8: a reader of `HOH_DEBUG_TUI_DRAFT` must see a complete frame, never the hole
/// `std::fs::write` leaves while it rewrites a 32 KiB body.
#[cfg(all(test, debug_assertions))]
mod debug_draft_publish {
    use super::app::App;
    use super::history::History;
    use super::write_debug_draft_at;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Keep rewriting at least this long, and at least this many times. Against `std::fs::write`
    /// this window was red 10/10: each run saw about 1000-1500 empty or page-sized prefix reads
    /// out of about 90000 (FLAKE-8).
    const MIN_WINDOW: Duration = Duration::from_millis(200);
    const MIN_REWRITES: u32 = 200;

    #[test]
    fn s4_debug_draft_reader_never_sees_a_partial_or_empty_file() {
        let dir = tempfile::tempdir().expect("draft dir");
        let path = dir.path().join("draft.json");
        let mut app = App::new("flake8".to_owned(), History::load(dir.path()));
        let draft = format!("@developer {}", "q".repeat(32 * 1024));
        app.paste(&draft);
        assert_eq!(
            app.draft_debug().len(),
            draft.len(),
            "the editor kept the 32 KiB draft"
        );
        // The record also carries the cursor and the anchors (M4-T05 S5a, ruling Q10): no block is selected here.
        let expected = serde_json::json!({
            "draft": app.draft_debug(),
            "target": app.target_debug(),
            "cursor": app.cursor_debug(),
            "block": "",
            "block_offset": 0,
            "block_layers": serde_json::json!([]),
            "block_load": "",
            "block_body": serde_json::Value::Null,
            "block_settled": 0,
            "timeline": { "pending": false, "settled": 0 },
            "legacy_anchor": app.legacy_anchor_debug(),
        })
        .to_string();
        assert!(
            expected.len() > 32 * 1024,
            "the published body is the 32 KiB draft, len {}",
            expected.len()
        );
        write_debug_draft_at(&app, &path);
        let published = std::fs::read(&path).unwrap_or_default();
        assert_eq!(
            published,
            expected.as_bytes(),
            "the writer did not publish the body the reader compares"
        );

        let stop = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let torn = Arc::new(AtomicUsize::new(0));
        let sample = Arc::new(Mutex::new(None));
        let reader = {
            let path = path.clone();
            let expected = expected.clone();
            let stop = Arc::clone(&stop);
            let reads = Arc::clone(&reads);
            let torn = Arc::clone(&torn);
            let sample = Arc::clone(&sample);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let got = std::fs::read(&path).unwrap_or_default();
                    reads.fetch_add(1, Ordering::Relaxed);
                    if got.as_slice() != expected.as_bytes() {
                        torn.fetch_add(1, Ordering::Relaxed);
                        let mut slot = sample
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if slot.is_none() {
                            *slot = Some(bad_sample(&got, expected.as_bytes()));
                        }
                    }
                }
            })
        };
        std::thread::yield_now();
        let started = Instant::now();
        let mut rewrites = 0u32;
        while rewrites < MIN_REWRITES || started.elapsed() < MIN_WINDOW {
            write_debug_draft_at(&app, &path);
            rewrites += 1;
        }
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Release);
        reader.join().expect("reader");
        let torn = torn.load(Ordering::Relaxed);
        let reads = reads.load(Ordering::Relaxed);
        let sample = sample
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert!(reads > 0, "the reader never observed the draft file");
        assert_eq!(
            torn,
            0,
            "a reader saw a partial or empty debug draft ({torn} of {reads} reads, {rewrites} rewrites of {} bytes, {elapsed:?}). first bad read: {sample:?}",
            expected.len()
        );
    }

    fn bad_sample(got: &[u8], expected: &[u8]) -> String {
        let kind = if got.is_empty() {
            "empty"
        } else if expected.starts_with(got) {
            "prefix"
        } else {
            "other"
        };
        let head = String::from_utf8_lossy(&got[..got.len().min(64)]);
        format!("{kind} len={} head={head:?}", got.len())
    }
}

/// FLAKE-26: every clock read within one draw cycle must observe the same instant so the real draw,
/// any overlaid Status page, and `HOH_DEBUG_TUI_FRAME`'s `TestBackend` redraw render identical
/// `elapsed` snapshots even when wall time straddles an integer second boundary.
#[cfg(all(test, debug_assertions))]
mod draw_clock_consistency {
    use super::app::App;
    use super::history::History;
    use super::statusline::test_clock;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;
    use std::time::Duration;

    const STARTED_RFC3339: &str = "2026-12-07T00:00:00Z";

    fn attached_app(dir: &std::path::Path) -> App {
        let mut app = App::new("flake26".to_owned(), History::load(dir));
        app.attach("run-flake26", "RUNNING");
        app.projection(&json!({
            "state": "RUNNING",
            "revision": 2,
            "watermark": 46,
            "projection": {
                "mode": "BUILD",
                "blocked_reason": null,
                "active_roles": ["developer"],
                "team": [
                    {"role": "commander", "agent": "codex", "model": null, "role_epoch": 1, "session_id": "s-cmd"},
                    {"role": "developer", "agent": "claude", "model": null, "role_epoch": 1, "session_id": "s-dev"}
                ],
                "ui": {
                    "baseline": {"commit": null, "source": null},
                    "run_baseline": {"head": "abcdef1234567890", "baseline_complete": true, "dirty": []},
                    "task": {"task_id": "T-1", "phase": "implement"},
                    "index_status": {"state": "ready", "generation": 1, "indexed_through": 46}
                },
                "progress": {
                    "spec_id": "spec-1",
                    "spec_revision": 1,
                    "candidate_id": null,
                    "requirements_total": 1,
                    "requirements_accepted": 0,
                    "requirements_degraded": 0,
                    "issues_open": 0,
                    "issues_reopened": 0,
                    "scope_added": 0,
                    "scope_removed": 0
                },
                "status": {
                    "blocked_tasks": 0,
                    "started_at": STARTED_RFC3339,
                    "git_branch": "master",
                    "budget": {
                        "deadline_at": null,
                        "caps": [{"kind": "iterations", "limit": 100.0, "used": 0.0, "reserved": 0.0, "price_known": true}],
                        "risks": []
                    }
                }
            }
        }));
        app
    }

    fn normalize_rows(rows: &[String]) -> String {
        let mut out = rows
            .iter()
            .map(|r| r.trim_end())
            .collect::<Vec<_>>()
            .join("\n");
        while out.ends_with('\n') {
            out.pop();
        }
        out
    }

    fn rendered_screen(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let rows = super::canvas::buffer_rows(buf, *buf.area());
        normalize_rows(&rows)
    }

    fn open_status_page(app: &mut App) {
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        for _ in 0..4 {
            app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    #[test]
    fn flake26_debug_frame_matches_real_draw_across_second_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame_file = dir.path().join("flake26-debug-frame.json");
        let mut app = attached_app(dir.path());
        let started = hoh_core::time::parse_rfc3339(STARTED_RFC3339).expect("started");

        // Workspace frame: the real draw and write_debug_frame would straddle the 4s boundary.
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).expect("terminal");
        {
            let _clock = test_clock::install([
                started + Duration::from_millis(3_999),
                started + Duration::from_millis(4_001),
                started + Duration::from_millis(5_001),
            ]);
            let mut dirty = true;
            super::paint_cycle(
                |render| terminal.draw(|frame| render(frame)).map(|done| done.area),
                &app,
                &mut dirty,
                Some(&frame_file),
            )
            .expect("paint");
            assert!(!dirty);
        }
        let real = rendered_screen(&terminal);
        let raw = std::fs::read_to_string(&frame_file).expect("debug frame written");
        let backend_rows: Vec<String> = serde_json::from_str::<serde_json::Value>(&raw)
            .expect("debug frame json")["rows"]
            .as_array()
            .expect("rows array")
            .iter()
            .map(|r| r.as_str().unwrap_or("").to_owned())
            .collect();
        let backend = normalize_rows(&backend_rows);
        assert!(
            real.contains("elapsed 3s"),
            "real draw must still render elapsed 3s:\n{real}"
        );
        assert_eq!(
            backend, real,
            "workspace: TestBackend and PTY differ:\n{backend}\n---\n{real}"
        );

        // Status page overlay: statusline, status page, and debug frame all share one instant.
        open_status_page(&mut app);
        {
            let _clock = test_clock::install([
                started + Duration::from_millis(12_999),
                started + Duration::from_millis(13_001),
                started + Duration::from_millis(14_001),
                started + Duration::from_millis(15_001),
            ]);
            let mut dirty = true;
            super::paint_cycle(
                |render| terminal.draw(|frame| render(frame)).map(|done| done.area),
                &app,
                &mut dirty,
                Some(&frame_file),
            )
            .expect("paint");
            assert!(!dirty);
        }
        let real_status = rendered_screen(&terminal);
        let raw_status = std::fs::read_to_string(&frame_file).expect("status debug frame");
        let backend_status_rows: Vec<String> =
            serde_json::from_str::<serde_json::Value>(&raw_status).expect("status json")["rows"]
                .as_array()
                .expect("rows array")
                .iter()
                .map(|r| r.as_str().unwrap_or("").to_owned())
                .collect();
        let backend_status = normalize_rows(&backend_status_rows);
        assert!(
            real_status.contains("elapsed 12s") && !real_status.contains("elapsed 13s"),
            "status draw must keep elapsed 12s everywhere:\n{real_status}"
        );
        assert_eq!(
            backend_status, real_status,
            "status page: TestBackend and PTY differ:\n{backend_status}\n---\n{real_status}"
        );
    }
}

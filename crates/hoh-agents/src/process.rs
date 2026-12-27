//! Process substrate for native agent CLIs (docs/13-adapters.md "进程与终结", docs/14-resilience.md).
//!
//! - Every agent runs argv-only (no shell) as the leader of its own process group.
//! - stdout is read as [`Frame`]s with the frame limit while stderr is drained in parallel into a bounded tail, so
//!   neither pipe can stall the child or grow without bound. Frames wait in a bounded queue: a consumer that does not
//!   read stops the reader and, through the full pipe, the child (backpressure). After a refused frame stdout is
//!   drained and discarded, so the child is not blocked while the adapter cancels it.
//! - Cancellation and the wall deadline escalate: optional native signal to the leader, then SIGTERM to the group,
//!   then SIGKILL to the group, each after its grace, and the leader is reaped. Native requests sent over stdin are
//!   the adapter's; it sends them before calling [`Process::cancel`] with no native signal.
//! - When the leader exits, whatever it left in its group is killed before the leader is reaped (its process group
//!   id cannot be reused while the leader is an unreaped zombie), and the report says whether the group was gone
//!   within the reap grace. Descendants that left the group (`setsid`) are outside it; pipes they keep open are
//!   abandoned after the drain grace so the exit report is never held up by them.
//! - Dropping the [`Process`] escalates like a deadline; dropping the runtime kills the group with SIGKILL.
//!
//! The wall deadline here is the backstop: an inactivity watchdog is separate and does not kill (docs/13).

use crate::frame::{FRAME_LIMIT, Frame, FrameReader, READ_CHUNK, Skip};
use rustix::process::{Pid, Signal as RawSignal, test_kill_process_group};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{Command, Stdio};
#[cfg(test)]
use std::sync::Mutex;
use std::sync::{Arc, OnceLock, atomic::AtomicBool};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
use tokio::net::unix::pipe;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

/// Signals the substrate sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
    Kill,
}

impl Signal {
    fn raw(self) -> RawSignal {
        match self {
            Signal::Interrupt => RawSignal::INT,
            Signal::Terminate => RawSignal::TERM,
            Signal::Kill => RawSignal::KILL,
        }
    }
}

/// Who a signal went to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Leader,
    Group,
}

/// One escalation step, in the order sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub at: Instant,
    pub target: Target,
    pub signal: Signal,
}

/// How to end a process: `native` (if any) goes to the leader, SIGTERM to the group after `native_grace`, SIGKILL to
/// the group after a further `term_grace`; after another `kill_grace` without the leader exiting the process is
/// reported as not reaped. A leader that left its group gets SIGKILL as well, through its pidfd (M1T07R-103); SIGTERM
/// goes to the group only (FU-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Escalation {
    pub native: Option<Signal>,
    pub native_grace: Duration,
    pub term_grace: Duration,
    pub kill_grace: Duration,
}

impl Default for Escalation {
    fn default() -> Self {
        Self {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_secs(5),
            kill_grace: Duration::from_secs(5),
        }
    }
}

/// Limits and timings of one process.
#[derive(Debug, Clone)]
pub struct Config {
    pub public: Option<crate::public_stream::Publisher>,
    pub frame_limit: usize,
    pub read_chunk: usize,
    /// Frames over the limit that are skipped rather than refused (CR-040); `None`: every one is refused.
    pub skip: Option<Skip>,
    /// Known Codex item frames whose strings are bounded (CR-041).
    pub reduce: Option<Skip>,
    /// stderr bytes kept (the last ones).
    pub stderr_tail: usize,
    /// Frames waiting for the consumer before the reader stops.
    pub queue: usize,
    /// Wall-clock limit from spawn; reaching it escalates with `escalation`.
    pub deadline: Option<Duration>,
    /// Used at the deadline and when the [`Process`] is dropped.
    pub escalation: Escalation,
    /// How long the group may take to disappear after the leader is reaped.
    pub reap_grace: Duration,
    /// How long stdout/stderr may stay open once the group is gone (held by escaped descendants).
    pub drain_grace: Duration,
    /// Write every stdout byte, as read and before framing, to this file (created or truncated at spawn).
    pub stdout_copy: Option<PathBuf>,
    /// Write every stderr byte to this file; the bounded tail is kept as well.
    pub stderr_copy: Option<PathBuf>,
    /// Test-only: the raw copy handle spawn opened for a watched reduce rule (BR-2). Absent from the
    /// library integration tests build (`cfg(test)`), so their `Config` literals stay unchanged.
    #[cfg(test)]
    pub(crate) copy_observe: Option<Arc<Mutex<Option<Arc<FileRawCopy>>>>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            public: None,
            frame_limit: FRAME_LIMIT,
            read_chunk: READ_CHUNK,
            skip: None,
            reduce: None,
            stderr_tail: 64 << 10,
            queue: 64,
            deadline: None,
            escalation: Escalation::default(),
            reap_grace: Duration::from_secs(2),
            drain_grace: Duration::from_secs(2),
            stdout_copy: None,
            stderr_copy: None,
            #[cfg(test)]
            copy_observe: None,
        }
    }
}

/// A positioned read of the stdout copy (BR-2).
pub(crate) trait RawCopy: Send + Sync {
    /// Read at absolute `off` without moving any other offset. Short reads are `Ok(n)`.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// Current length of the copy.
    fn len(&self) -> io::Result<u64>;
}

/// The tee file, opened read-only on the same inode as the writer (BR-2).
#[derive(Debug)]
#[allow(dead_code)] // fields are read by the trait impl; C2 calls it.
pub(crate) struct FileRawCopy {
    fd: OwnedFd,
    dev: u64,
    ino: u64,
}

impl FileRawCopy {
    /// `(st_dev, st_ino)` captured when the handle was opened.
    #[allow(dead_code)] // the C4 unit test is the caller; the library build is not cfg(test).
    pub(crate) fn identity(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }
}

impl RawCopy for FileRawCopy {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        rustix::io::pread(&self.fd, buf, off).map_err(io::Error::from)
    }

    fn len(&self) -> io::Result<u64> {
        let stat = rustix::fs::fstat(&self.fd).map_err(io::Error::from)?;
        u64::try_from(stat.st_size).map_err(|e| io::Error::other(e.to_string()))
    }
}

/// An in-memory copy for offline compat and the reader tests (BR-2).
pub(crate) struct MemoryRawCopy {
    bytes: Arc<[u8]>,
}

impl MemoryRawCopy {
    pub(crate) fn new(bytes: impl AsRef<[u8]>) -> Self {
        Self {
            bytes: Arc::<[u8]>::from(bytes.as_ref()),
        }
    }
}

impl RawCopy for MemoryRawCopy {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = usize::try_from(off).unwrap_or(usize::MAX);
        if start >= self.bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.bytes.len() - start);
        buf[..n].copy_from_slice(&self.bytes[start..start + n]);
        Ok(n)
    }

    fn len(&self) -> io::Result<u64> {
        Ok(u64::try_from(self.bytes.len()).unwrap_or(u64::MAX))
    }
}

/// Open `path` read-only and require it to be the same regular file `writer` already has.
/// Any failure means the turn runs with no handle (BR-2).
pub(crate) fn open_raw_copy(
    path: &std::path::Path,
    writer: &std::fs::File,
) -> io::Result<FileRawCopy> {
    use rustix::fs::{FileType, Mode, OFlags};
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let opened = rustix::fs::fstat(&fd).map_err(io::Error::from)?;
    let wrote = rustix::fs::fstat(writer).map_err(io::Error::from)?;
    let regular = FileType::from_raw_mode(opened.st_mode) == FileType::RegularFile
        && FileType::from_raw_mode(wrote.st_mode) == FileType::RegularFile;
    if !regular || (opened.st_dev, opened.st_ino) != (wrote.st_dev, wrote.st_ino) {
        return Err(io::Error::other("raw copy handle is not the tee file"));
    }
    Ok(FileRawCopy {
        fd,
        dev: opened.st_dev,
        ino: opened.st_ino,
    })
}

/// The handle when `reduce` carries a watched rule and the copy file checks out; otherwise none.
fn watched_copy(config: &Config, writer: Option<&std::fs::File>) -> Option<Arc<FileRawCopy>> {
    let rule = config.reduce.as_ref()?;
    rule.watched?;
    let path = config.stdout_copy.as_deref()?;
    let writer = writer?;
    open_raw_copy(path, writer).ok().map(Arc::new)
}

/// How the leader ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Termination {
    Code(i32),
    Signal(i32),
}

/// Why the process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The leader exited without being asked.
    Exited,
    Cancelled,
    DeadlineExceeded,
    /// The [`Process`] was dropped.
    Abandoned,
}

/// What became of one output stream.
///
/// In slice E the host writes the debug log line from these counters and E1 records them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamReport {
    /// Test-only observation of work performed after public delivery closes (S2BP-R-654).
    #[cfg(test)]
    pub(crate) normalized_frames: u64,
    pub bytes: u64,
    /// Most bytes the frame reader held at once (stdout only).
    pub max_buffered: usize,
    /// Bytes read and dropped after a refused frame (stdout only).
    pub discarded: u64,
    /// The stream ended (EOF) rather than being abandoned or failing.
    pub eof: bool,
    pub error: Option<String>,
    /// First receive offset where public frames were dropped because the public queue closed (DC-M4T09a).
    pub public_gap: Option<u64>,
    /// Candidate handoffs accepted (BR-4).
    pub reread_granted: u64,
    /// Refused handoffs (including timeouts) and starts refused by the full reader table.
    /// Abandoning a wait ends the stream without a refusal.
    pub reread_refused: u64,
    /// Nonzero counts summing to `reread_refused` (BR-16). Only these keys can occur.
    /// The driver supplies `not_judged`, `duplicate_member`, `not_a_completion`, `not_this_turn`,
    /// `not_a_command`, `turn_not_active`, `scope_not_unique` or `no_unique_start`.
    /// The reader records `seq_mismatch`, `id_mismatch`, `start_seq_mismatch`, `dropped_ask`,
    /// `timeout`, `start_table_full` or `unknown_refusal` (an unrecognised driver reason).
    pub reread_refused_by_reason: BTreeMap<&'static str, u64>,
    pub reread_timeouts: u64,
    /// New command starts that did not fit the reader table (R-402).
    pub reread_starts_refused: u64,
    /// Re-read job accounting (BR-6.9). Zero until the job runs.
    pub reread_jobs: u64,
    /// Total wall time inside publish_job, including time waiting for the public queue.
    pub reread_elapsed: Duration,
    pub reread_peak: usize,
    pub reread_unnamed_bytes: u64,
}

impl StreamReport {
    fn record_refusals(&mut self, reason: &'static str, count: u64) {
        if count != 0 {
            self.reread_refused += count;
            *self.reread_refused_by_reason.entry(reason).or_default() += count;
        }
    }
}

/// The last event of a process.
#[derive(Debug, Clone)]
pub struct ExitReport {
    pub pid: u32,
    /// `None` if the leader did not exit even after SIGKILL and the kill grace.
    pub status: Option<Termination>,
    pub cause: Cause,
    pub steps: Vec<Step>,
    /// Group members other than the leader found when the leader exited (they were killed); `None` when the scan of
    /// /proc failed, which proves nothing (ADR-022 decision 10, convention v2; M2T07R-1150).
    pub orphans: Option<usize>,
    /// The leader was reaped and no member of its process group was left within the reap grace.
    pub group_reaped: bool,
    pub stdout: StreamReport,
    pub stderr: StreamReport,
    pub stderr_tail: Vec<u8>,
}

/// What a [`Process`] yields: stdout frames, then exactly one [`Event::Exit`].
#[derive(Debug, Clone)]
pub enum Event {
    Frame(Frame),
    Exit(Box<ExitReport>),
}

/// The App Server driver's answer for one proposed completion (BR-4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grant {
    Eligible {
        seq: u64,
        id: String,
        start_seq: u64,
    },
    Refused {
        seq: u64,
        why: &'static str,
    },
}

/// A receive offset when normalising, with a one-use reply channel only for a candidate.
#[derive(Debug, Default)]
pub struct Routing {
    pub seq: Option<u64>,
    pub ask: Option<tokio::sync::oneshot::Sender<Grant>>,
}

/// An event as the stdout reader hands it on (DC-S2BP-ONE-VERDICT): with a frame, its public stream normaliser's
/// verdict on it when the frame is a codex App Server agentMessage completion the normaliser judges.
pub type Judged = (Event, Option<crate::public_stream::hold::Verdict>, Routing);

/// Requests escalation from any task.
#[derive(Debug, Clone)]
pub struct Control {
    /// A single slot: the first plan is latched at once and later ones are dropped, so requests never queue
    /// (M1T02R-03) and a request made before the supervisor sees the exit still decides the cause (M1T02R-01).
    slot: std::sync::Arc<watch::Sender<Option<Escalation>>>,
    /// Single signals to the leader, with no escalation after them (docs/adr/ADR-022.md decision 14).
    leader: mpsc::UnboundedSender<Signal>,
}

impl Control {
    /// Ask to end the process with `plan`. The first request wins; it makes the exit report's cause
    /// [`Cause::Cancelled`] unless a deadline or abandonment escalation was already running, even if the process
    /// exits by itself before the plan takes effect.
    pub fn cancel(&self, plan: Escalation) {
        self.slot.send_if_modified(|slot| {
            let first = slot.is_none();
            if first {
                *slot = Some(plan);
            }
            first
        });
    }

    /// Send `signal` to the leader once, through its pidfd, recorded among the steps; nothing follows it (the
    /// caller's own ladder decides what does). Ignored once the leader is gone or an escalation runs.
    pub fn signal_leader(&self, signal: Signal) {
        let _ = self.leader.send(signal);
    }
}

/// A supervised child process.
#[derive(Debug)]
pub struct Process {
    pid: u32,
    stdin: Option<pipe::Sender>,
    events: Events,
    control: Control,
}

/// Where a [`Process`]'s events come from: its supervisor, or a unit test's stand-in.
#[derive(Debug)]
enum Events {
    Supervised(mpsc::Receiver<Judged>),
    #[cfg(test)]
    Fake(Box<dyn FakeEvents>),
}

/// A unit test's stand-in for a process's events: an adapter's event loop driven with no process
/// ([`Process::fake`]).
#[cfg(test)]
pub(crate) trait FakeEvents: Send + Sync + std::fmt::Debug {
    /// The next event, as [`Process::next`] gives it.
    fn next(&mut self) -> Pin<Box<dyn std::future::Future<Output = Option<Event>> + Send + '_>>;
}

/// Caught dispositions become SIG_DFL on exec; SIG_IGN survives it and even prevents a shell from installing a
/// trap. A background starter can ignore INT/QUIT, so make them caught before any agent turn starts (M2QA-001).
/// The flags live with the registrations for the process lifetime. Existing host/client handlers are chained;
/// HUP/TERM policy belongs to those owners, and Rust's Command already resets PIPE (ADR-021, 2026-11-21).
fn prepare_child_signals() -> io::Result<()> {
    static REGISTERED: OnceLock<io::Result<()>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            let received = Arc::new(AtomicBool::new(false));
            for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGQUIT] {
                signal_hook::flag::register(signal, Arc::clone(&received))?;
            }
            Ok(())
        })
        .as_ref()
        .copied()
        .map_err(|error| io::Error::new(error.kind(), format!("agent signal handlers: {error}")))
}

/// Inherited HoH context allowed by direct adapters and agent probes (DC-S2E-ENV R3).
/// Product attempt markers and verification helpers are explicit command edits, never inherited.
pub const AGENT_HOH_KEEP: &[&str] = &["HOH_AGENT_TEST_CONFIG"];

/// The caller's policy for inherited HoH context at the process boundary.
#[derive(Clone, Copy, Debug)]
pub enum InheritedHoh<'a> {
    /// Agent CLI: keep only the listed inherited `HOH_*` names; remove all others.
    AgentKeepOnly(&'a [&'a str]),
    /// Plain tool or check: inherit the environment unchanged.
    PlainInheritUnchanged,
}

/// Apply the inheritance policy. Explicit caller edits, including removals, take precedence over inherited names.
pub(crate) fn prepare_environment(command: &mut Command, inherited_hoh: InheritedHoh<'_>) {
    let InheritedHoh::AgentKeepOnly(keep) = inherited_hoh else {
        return;
    };
    let explicit: Vec<_> = command
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.map(std::ffi::OsStr::to_owned)))
        .collect();
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"HOH_")
            && !name.to_str().is_some_and(|name| keep.contains(&name))
        {
            command.env_remove(name);
        }
    }
    for (name, value) in explicit {
        match value {
            Some(value) => {
                command.env(name, value);
            }
            None => {
                command.env_remove(name);
            }
        }
    }
}

impl Process {
    /// Start `command` with piped stdio in a new process group, through `spawner` (docs/adr/ADR-031.md, 设计修正 2:
    /// the host's direct spawner or a client's gate). Agent callers pass `InheritedHoh::AgentKeepOnly(AGENT_HOH_KEEP)`;
    /// non-agent callers pass `InheritedHoh::PlainInheritUnchanged` to retain their environment.
    /// Must be called within a Tokio runtime with IO and time enabled.
    pub fn spawn(
        command: Command,
        config: Config,
        spawner: &dyn hoh_core::spawn::Spawner,
        inherited_hoh: InheritedHoh<'_>,
    ) -> io::Result<Process> {
        Self::spawn_with_stdin(command, config, spawner, Stdio::piped(), inherited_hoh)
    }

    /// As `spawn`, with caller-owned stdin (e.g. a private gate socket). Only piped stdin is returned by `take_stdin`.
    pub fn spawn_with_stdin(
        mut command: Command,
        mut config: Config,
        spawner: &dyn hoh_core::spawn::Spawner,
        stdin: Stdio,
        inherited_hoh: InheritedHoh<'_>,
    ) -> io::Result<Process> {
        prepare_environment(&mut command, inherited_hoh);
        prepare_child_signals()?;
        // The copies exist before the child does, so a file that cannot be created starts nothing.
        let create = |path: &Option<PathBuf>| path.as_ref().map(std::fs::File::create).transpose();
        let stdout_copy = create(&config.stdout_copy)?;
        let stderr_copy = create(&config.stderr_copy)?;
        // BR-2: right after the tee file exists, and only for a watched reduce rule. Failure leaves no handle.
        let raw_copy = watched_copy(&config, stdout_copy.as_ref());
        #[cfg(test)]
        if let Some(slot) = &config.copy_observe
            && let Ok(mut guard) = slot.lock()
        {
            *guard = raw_copy.clone();
        }
        let raw_copy: Option<Arc<dyn RawCopy + Send + Sync>> =
            raw_copy.map(|handle| handle as Arc<dyn RawCopy + Send + Sync>);
        // Without a pidfd the child cannot be supervised: the spawner ends it then (its group, its leader, a bounded
        // reap: M1T07R-103, CLT-700) rather than leave it running.
        let helper = spawner.helper(
            command.stdin(stdin).stdout(Stdio::piped()),
            hoh_core::spawn::HelperStderr::Piped,
        )?;
        // From here on the leader is ours to reap, through its handle (dropping `Leader` kills the group): until then
        // it holds its pid and process group id.
        let leader = Leader {
            pid: Pid::from_raw(i32::try_from(helper.shared.pid()).unwrap_or(i32::MAX))
                .ok_or_else(|| io::Error::other("a child without a pid"))?,
            shared: helper.shared,
        };
        let pid = leader.pid;
        let sigchld = signal(SignalKind::child())?;
        let piped = |fd: Option<OwnedFd>| fd.ok_or_else(|| io::Error::other("stdio was not piped"));
        let stdin = helper
            .stdin
            .map(OwnedFd::from)
            .map(pipe::Sender::from_owned_fd)
            .transpose()?;
        let stdout = pipe::Receiver::from_owned_fd(piped(helper.stdout.map(OwnedFd::from))?)?;
        let stderr = pipe::Receiver::from_owned_fd(piped(helper.stderr.map(OwnedFd::from))?)?;

        let (events_tx, events) = mpsc::channel(config.queue.max(1));
        let (cancel_tx, cancel_rx) = watch::channel(None);
        let (leader_tx, leader_rx) = mpsc::unbounded_channel();
        let (abandon_tx, abandon) = watch::channel(false);
        let reader = FrameReader::new(
            Tee {
                inner: stdout,
                copy: stdout_copy,
            },
            config.frame_limit,
            config.read_chunk,
        );
        let reader = match config.reduce {
            Some(rule) => reader.reducing(rule),
            None => reader,
        };
        let out = tokio::spawn(read_stdout(
            match config.skip {
                Some(skip) => reader.skipping(skip),
                None => reader,
            },
            events_tx.clone(),
            abandon.clone(),
            config.public.take(),
            raw_copy,
        ));
        let err = tokio::spawn(drain_stderr(
            stderr,
            config.stderr_tail,
            stderr_copy,
            abandon,
        ));
        tokio::spawn(supervise(Supervisor {
            leader,
            sigchld,
            config,
            started: tokio::time::Instant::now(),
            events: events_tx,
            cancel: cancel_rx,
            leader_signals: leader_rx,
            abandon: abandon_tx,
            out,
            err,
        }));
        Ok(Process {
            pid: pid.as_raw_pid() as u32,
            stdin,
            events: Events::Supervised(events),
            control: Control {
                slot: std::sync::Arc::new(cancel_tx),
                leader: leader_tx,
            },
        })
    }

    /// Process id of the leader, which is also the process group id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The child's stdin; dropping it closes the pipe.
    pub fn take_stdin(&mut self) -> Option<pipe::Sender> {
        self.stdin.take()
    }

    /// A process with no child for a unit test: `pid`, its stdin `stdin` and its events `events`; a cancel or a
    /// signal goes nowhere.
    #[cfg(test)]
    pub(crate) fn fake(
        pid: u32,
        stdin: Option<pipe::Sender>,
        events: Box<dyn FakeEvents>,
    ) -> Process {
        let (slot, _) = watch::channel(None);
        let (leader, _) = mpsc::unbounded_channel();
        Process {
            pid,
            stdin,
            events: Events::Fake(events),
            control: Control {
                slot: std::sync::Arc::new(slot),
                leader,
            },
        }
    }

    /// The plan a cancel asks to end it with, as it changes (none until one does), for a unit test.
    #[cfg(test)]
    pub(crate) fn cancels(&self) -> watch::Receiver<Option<Escalation>> {
        self.control.slot.subscribe()
    }

    /// The next frame, then the exit report; `None` after that.
    pub async fn next(&mut self) -> Option<Event> {
        self.next_judged().await.map(|(event, _, _)| event)
    }

    /// [`Process::next`] with the verdict of the turn's public stream normaliser on a frame it judges
    /// (DC-S2BP-ONE-VERDICT): only proposed command completions go to the driver first. A
    /// codex App Server agentMessage completion comes with what the stream decided of its item. A unit test's stand-in
    /// has no normaliser.
    pub async fn next_judged(&mut self) -> Option<Judged> {
        match &mut self.events {
            Events::Supervised(events) => events.recv().await,
            #[cfg(test)]
            Events::Fake(events) => events
                .next()
                .await
                .map(|event| (event, None, Routing::default())),
        }
    }

    pub fn control(&self) -> Control {
        self.control.clone()
    }

    /// See [`Control::cancel`].
    pub fn cancel(&self, plan: Escalation) {
        self.control.cancel(plan);
    }

    /// Send `signal` to the leader once, with no escalation after it (see [`Control::signal_leader`]).
    pub fn signal_leader(&self, signal: Signal) {
        self.control.signal_leader(signal);
    }
}

/// The group leader, reaped only through its pidfd.
struct Leader {
    pid: Pid,
    /// Its handle: the one place it is reaped, and numeric group signals only while it is not.
    shared: std::sync::Arc<hoh_core::spawn::Shared>,
}

/// How often the leader is checked when no SIGCHLD arrives (signals coalesce; this is only a fallback).
const EXIT_POLL: Duration = Duration::from_millis(100);

impl Leader {
    /// The exit status if the leader has exited, without reaping it.
    fn status(&self) -> io::Result<Option<Termination>> {
        use std::os::unix::process::ExitStatusExt as _;
        Ok(self.shared.observe()?.and_then(|s| {
            s.code()
                .map(Termination::Code)
                .or_else(|| s.signal().map(Termination::Signal))
        }))
    }

    /// Wait for the leader to exit, woken by SIGCHLD (the listener exists before the first check, so no exit is
    /// missed) or by the fallback poll.
    async fn exited(&self, sigchld: &mut tokio::signal::unix::Signal) -> io::Result<Termination> {
        loop {
            if let Some(status) = self.status()? {
                return Ok(status);
            }
            tokio::select! {
                _ = sigchld.recv() => {}
                _ = tokio::time::sleep(EXIT_POLL) => {}
            }
        }
    }

    fn signal(&self, target: Target, signal: Signal) {
        match target {
            Target::Leader => {
                let _ = self.shared.signal_leader(signal.raw());
            }
            Target::Group => {
                // Only the group gets any signal but SIGKILL: the kernel decides membership as it delivers, so the
                // leader gets it at most once, and not at all once it has left its group; no snapshot of its group
                // can decide that without a race (FU-01, FU-21). SIGKILL also goes to the leader through its pidfd,
                // which names it until it is reaped, so a leader that left its group is still killed after the
                // grace (M1T07R-103); a second SIGKILL changes nothing. The group is signalled by number only while
                // the leader is not reaped (its handle's lock), so the id is still its own.
                self.shared.signal_group(signal.raw());
                #[cfg(test)]
                tests::after_group_signal(self.pid);
                if signal == Signal::Kill {
                    let _ = self.shared.signal_leader(signal.raw());
                }
            }
        }
    }

    /// Reap the leader, once it was seen to exit (`exited`).
    fn reap(&mut self) -> io::Result<()> {
        match self.shared.reap()? {
            Some(_) => Ok(()),
            None => Err(io::Error::other("the leader has not exited")),
        }
    }
}

impl Drop for Leader {
    fn drop(&mut self) {
        // The supervisor was dropped (runtime shutdown) before the leader was reaped: kill the whole group and give
        // the leader a moment to be reaped, so at most a zombie stays until this process exits.
        if self.shared.reaped() {
            return;
        }
        // Its group and its leader (also one that left its group, M1T07R-103), then a bounded reap.
        let _ = self.shared.end(Duration::from_millis(100));
    }
}

struct Supervisor {
    leader: Leader,
    sigchld: tokio::signal::unix::Signal,
    config: Config,
    started: tokio::time::Instant,
    events: mpsc::Sender<Judged>,
    cancel: watch::Receiver<Option<Escalation>>,
    leader_signals: mpsc::UnboundedReceiver<Signal>,
    abandon: watch::Sender<bool>,
    out: tokio::task::JoinHandle<StreamReport>,
    err: tokio::task::JoinHandle<(StreamReport, Vec<u8>)>,
}

/// The next escalation action.
#[derive(Clone, Copy)]
enum Next {
    Term,
    Kill,
    GiveUp,
}

/// A running escalation: its plan and the next action with its due time.
struct Escalating {
    plan: Escalation,
    next: Next,
    due: tokio::time::Instant,
}

impl Escalating {
    fn begin(plan: Escalation, leader: &Leader, steps: &mut Vec<Step>) -> Self {
        // Graces run from the moment the previous signal was sent, so recorded steps are at least a grace apart.
        let sent = match plan.native {
            Some(native) => send(leader, steps, Target::Leader, native),
            None => Instant::now(),
        };
        Self {
            plan,
            next: Next::Term,
            due: tokio::time::Instant::from_std(sent + plan.native_grace),
        }
    }

    /// Take the due action; `false` once escalation is exhausted.
    fn advance(&mut self, leader: &Leader, steps: &mut Vec<Step>) -> bool {
        let (next, signal, grace) = match self.next {
            Next::Term => (Next::Kill, Signal::Terminate, self.plan.term_grace),
            Next::Kill => (Next::GiveUp, Signal::Kill, self.plan.kill_grace),
            Next::GiveUp => return false,
        };
        let sent = send(leader, steps, Target::Group, signal);
        (self.next, self.due) = (next, tokio::time::Instant::from_std(sent + grace));
        true
    }
}

/// Send `signal` and record it; returns when it was sent.
fn send(leader: &Leader, steps: &mut Vec<Step>, target: Target, signal: Signal) -> Instant {
    leader.signal(target, signal);
    let at = Instant::now();
    steps.push(Step { at, target, signal });
    at
}

async fn supervise(mut s: Supervisor) {
    let mut cause = Cause::Exited;
    let mut steps = Vec::new();
    let mut escalating: Option<Escalating> = None;
    let mut control_open = true;
    let deadline = s.config.deadline.map(|d| s.started + d);

    let status = loop {
        let idle = escalating.is_none();
        let due = escalating.as_ref().map_or(s.started, |e| e.due);
        let why = tokio::select! {
            biased;
            status = s.leader.exited(&mut s.sigchld) => break status.ok(),
            changed = s.cancel.changed(), if control_open && idle => match changed {
                Ok(()) => s.cancel.borrow_and_update().map(|plan| (plan, Cause::Cancelled)),
                Err(_) => {
                    control_open = false;
                    None
                }
            },
            _ = tokio::time::sleep_until(deadline.unwrap_or(s.started)), if idle && deadline.is_some() => {
                Some((s.config.escalation, Cause::DeadlineExceeded))
            }
            _ = s.events.closed(), if idle => Some((s.config.escalation, Cause::Abandoned)),
            Some(signal) = s.leader_signals.recv(), if idle => {
                send(&s.leader, &mut steps, Target::Leader, signal);
                None
            }
            _ = tokio::time::sleep_until(due), if !idle => {
                if let Some(e) = escalating.as_mut() && !e.advance(&s.leader, &mut steps) {
                    break None;
                }
                None
            }
        };
        if let Some((plan, why)) = why {
            cause = why;
            escalating = Some(Escalating::begin(plan, &s.leader, &mut steps));
        }
    };

    let pid = s.leader.pid.as_raw_pid() as u32;
    let mut orphans = None;
    let mut group_reaped = false;
    if status.is_some() {
        // The leader is an unreaped zombie, so its group id still names only its own group.
        orphans = crate::identity::group_left(pid, pid)
            .ok()
            .map(|left| left.len());
        s.leader.signal(Target::Group, Signal::Kill);
        if s.leader.reap().is_ok() {
            group_reaped = group_gone(s.leader.pid, s.config.reap_grace).await;
        }
    }

    // Output written before the group went away is still read; only pipes held open beyond the drain grace are
    // abandoned.
    let mut streams = Box::pin(async { (s.out.await, s.err.await) });
    let (out, err) = tokio::select! {
        r = &mut streams => r,
        _ = tokio::time::sleep(s.config.drain_grace) => {
            let _ = s.abandon.send(true);
            streams.await
        }
    };
    let joined = |e: tokio::task::JoinError| StreamReport {
        error: Some(e.to_string()),
        ..StreamReport::default()
    };
    // A cancel latched before the report is made decides the cause even if the exit was seen first (M1T02R-01).
    if cause == Cause::Exited && s.cancel.borrow().is_some() {
        cause = Cause::Cancelled;
    }
    let stdout = out.unwrap_or_else(joined);
    let (stderr, stderr_tail) = err.unwrap_or_else(|e| (joined(e), Vec::new()));
    let report = ExitReport {
        pid,
        status,
        cause,
        steps,
        orphans,
        group_reaped,
        stdout,
        stderr,
        stderr_tail,
    };
    send_exit(s.events, report).await;
}

async fn send_exit(events: mpsc::Sender<Judged>, report: ExitReport) {
    let _ = events
        .send((Event::Exit(Box::new(report)), None, Routing::default()))
        .await;
}

/// Wait until no process is left in group `pgid` (ESRCH), at most `grace`.
async fn group_gone(pgid: Pid, grace: Duration) -> bool {
    let until = tokio::time::Instant::now() + grace;
    loop {
        if test_kill_process_group(pgid).err() == Some(rustix::io::Errno::SRCH) {
            return true;
        }
        if tokio::time::Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn abandoned(abandon: &mut watch::Receiver<bool>) {
    let _ = abandon.wait_for(|a| *a).await;
}

/// A reader that writes what it reads to a file. The writes are plain blocking writes of what one read returned (at
/// most one chunk); a failed write fails the read, so an incomplete copy is reported as a stream error.
struct Tee<R> {
    inner: R,
    copy: Option<std::fs::File>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Tee<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let (Poll::Ready(Ok(())), Some(copy)) = (&polled, self.copy.as_mut())
            && let Err(e) = copy.write_all(&buf.filled()[before..])
        {
            return Poll::Ready(Err(e));
        }
        polled
    }
}

/// One stdout frame through a turn's public stream normaliser as the stdout reader feeds it (DC-S2BP-ONE-VERDICT: the
/// codex App Server driver's replay feeds its frames the same way): the frame's public parts, and the normaliser's
/// verdict on it when the normaliser judges it (an agentMessage completion it judges; a frame it cannot read as one, not
/// JSON, cut short, skipped or refused, gets its gap and a withheld verdict: the stream published nothing of it; a
/// reduced frame's strings are cut short, so nothing of it is published whole). `settled` notes a frame that ends the
/// turn.
pub(crate) fn normalise(
    normalizer: &mut crate::public_stream::Normalizer,
    mode: crate::public_stream::Mode,
    frame: &Frame,
    offset: u64,
    settled: &mut bool,
) -> (
    Vec<hoh_core::public_output::PublicPart>,
    Option<crate::public_stream::hold::Verdict>,
) {
    let (parts, verdict, _) = normalise_parsed(
        normalizer,
        mode,
        parse_frame(frame),
        matches!(frame, Frame::Reduced { .. }),
        offset,
        settled,
        None,
    );
    (parts, verdict)
}

pub(crate) fn parse_frame(frame: &Frame) -> Result<serde_json::Value, &'static str> {
    match frame {
        Frame::Line(bytes) | Frame::Reduced { line: bytes, .. } => {
            serde_json::from_slice(bytes).map_err(|_| "invalid_native_frame")
        }
        _ => Err("native_frame_incomplete_or_skipped"),
    }
}

/// A line of this many bytes or more is parsed only once no merge window is open. The parse has no place to stop, and
/// takes longer with more fields: 14 to 16 ms (optimized) for 100,000 in 989,118 bytes, more than the 10 ms that a window
/// has left when its timer ends (AC-015-05). A shorter line of that kind takes a sixteenth of it at most.
const LONG_LINE: usize = 64 << 10;

fn long(frame: &Frame) -> bool {
    matches!(frame, Frame::Line(line) | Frame::Reduced { line, .. } if line.len() >= LONG_LINE)
}

pub(crate) fn normalise_parsed(
    normalizer: &mut crate::public_stream::Normalizer,
    mode: crate::public_stream::Mode,
    parsed: Result<serde_json::Value, &'static str>,
    reduced: bool,
    offset: u64,
    settled: &mut bool,
    grant: Option<reread::Granted>,
) -> crate::public_stream::Judgment {
    let (mut parts, mut verdict, job) = match parsed {
        Ok(value) => {
            // Settlement belongs to the current native turn, not the lifetime of this stdout stream.
            use crate::public_stream::Mode;
            let (started, ended) = match mode {
                Mode::Claude => (
                    value["type"] == "system"
                        && matches!(value["subtype"].as_str(), Some("init" | "turn_starting")),
                    value["type"] == "result",
                ),
                Mode::CodexExec => (
                    value["type"] == "turn.started",
                    value["type"] == "turn.completed",
                ),
                Mode::CodexAppServer => (
                    value["method"] == "turn/started",
                    value["method"] == "turn/completed",
                ),
                Mode::Pi => (
                    value["type"] == "agent_start",
                    value["type"] == "agent_settled",
                ),
            };
            *settled = ended || (*settled && !started);
            normalizer.judge_with(&value, offset, None, grant)
        }
        Err(why) => {
            let mut parts = normalizer.flush_text();
            parts.push(crate::public_stream::gap(mode, offset, why));
            (parts, normalizer.unread(why), None)
        }
    };
    if reduced && job.is_none() {
        parts.extend(normalizer.flush_text());
        // BR-14 applies to every family, even a reduction of an ignored field.
        for part in &mut parts {
            part.complete = false;
        }
        parts.push(crate::public_stream::gap(
            mode,
            offset,
            "native_frame_reduced",
        ));
        if verdict == Some(crate::public_stream::hold::Verdict::Decided) {
            verdict = normalizer.unread("native_frame_reduced");
        }
    }
    (parts, verdict, job)
}

const VERDICT_WAIT: Duration = Duration::from_secs(30);

/// Pipe provenance stays on the reader side as well as in the delivered frame.
pub(crate) struct Candidate<'a> {
    id: &'a str,
    pub(crate) start_seq: u64,
    member: crate::frame::Member,
    frame_start: u64,
}

/// The reader proposes only typed reductions of a single, verified member.
/// Thread and turn routing belong exclusively to the driver (BR-4.9).
pub(crate) fn candidate<'a>(
    normalizer: &crate::public_stream::Normalizer,
    frame: &Frame,
    value: &'a serde_json::Value,
    seq: u64,
) -> Option<Candidate<'a>> {
    let Frame::Reduced {
        provenance: Some(p),
        ..
    } = frame
    else {
        return None;
    };
    if !normalizer.rereads() || p.reductions != 1 || p.watched_keys != [1, 1, 1] {
        return None;
    }
    let member = p.watched.as_ref()?;
    let item = &value["params"]["item"];
    let id = item["id"].as_str()?;
    if value["method"] != "item/completed" || item["type"] != "commandExecution" || id.len() > 256 {
        return None;
    }
    let start_seq = normalizer.start_seq(id).filter(|start| *start < seq)?;
    let marker = &item["aggregatedOutput"];
    if marker.as_object()?.len() != 4
        || marker["truncated"] != true
        || !marker["prefix"].is_string()
        || marker["original_bytes"].as_u64() != Some(member.length)
        || marker["sha256"] != crate::frame::hex(&member.sha256)
    {
        return None;
    }
    Some(Candidate {
        id,
        start_seq,
        member: member.clone(),
        frame_start: p.frame_start,
    })
}

impl Candidate<'_> {
    pub(crate) fn granted(self, copy: Arc<dyn RawCopy + Send + Sync>) -> reread::Granted {
        reread::Granted {
            member: self.member,
            frame_start: self.frame_start,
            copy,
        }
    }
}

enum Answer {
    Granted,
    Refused,
    Abandoned,
}

async fn wait_for_grant(
    rx: tokio::sync::oneshot::Receiver<Grant>,
    abandon: &mut watch::Receiver<bool>,
    report: &mut StreamReport,
    seq: u64,
    candidate: &Candidate<'_>,
) -> Answer {
    let reason = tokio::select! {
        biased;
        _ = abandoned(abandon) => return Answer::Abandoned,
        answer = rx => match answer {
            Ok(Grant::Eligible { seq: n, .. }) if n != seq => "seq_mismatch",
            Ok(Grant::Eligible { id, .. }) if id != candidate.id => "id_mismatch",
            Ok(Grant::Eligible { start_seq, .. }) if start_seq != candidate.start_seq => "start_seq_mismatch",
            Ok(Grant::Eligible { .. }) => {
                report.reread_granted += 1;
                return Answer::Granted;
            }
            // The public reply channel can carry arbitrary static strings. Keep only BR-4.6 keys.
            Ok(Grant::Refused { why, .. }) => match why {
                "not_judged" | "duplicate_member" | "not_a_completion" | "not_this_turn"
                | "not_a_command" | "turn_not_active" | "scope_not_unique" | "no_unique_start" => why,
                _ => "unknown_refusal",
            },
            Err(_) => "dropped_ask",
        },
        _ = tokio::time::sleep(VERDICT_WAIT) => {
            report.reread_timeouts += 1;
            "timeout"
        },
    };
    report.record_refusals(reason, 1);
    Answer::Refused
}

use crate::public_stream::reread;

/// What was found of the public queue; of two, the later one here is what the reader goes by.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PublishState {
    Sent,
    Abandoned,
    Closed,
}

fn latched(abandon: &watch::Receiver<bool>) -> bool {
    *abandon.borrow() || abandon.has_changed().is_err()
}

/// Between positioned reads the stdout task yields. Once send has been
/// polled its ticket owns loss accounting, even if abandon wins later.
async fn publish_job(
    sender: &crate::public_stream::Publisher,
    job: reread::RereadJob,
    abandon: &mut watch::Receiver<bool>,
    report: &mut StreamReport,
) -> PublishState {
    let started = Instant::now();
    report.reread_jobs += 1;
    let mut job = job.begin();
    let result = loop {
        if latched(abandon) {
            break PublishState::Abandoned;
        }
        match job.step() {
            reread::Step::Continue(None) => (),
            reread::Step::Break(()) => break PublishState::Sent,
            reread::Step::Continue(Some(offer)) => {
                let (part, receipt) = offer.split();
                let mut started = false;
                tokio::select! {
                    biased;
                    _ = abandoned(abandon) => {
                        if started {
                            receipt.finish(&mut job, false);
                        }
                        break PublishState::Abandoned;
                    }
                    sent = async {
                        started = true;
                        sender.send(part).await
                    } => {
                        if sent.is_err() {
                            report.reread_unnamed_bytes += job.unnamed();
                            break PublishState::Closed;
                        }
                        receipt.finish(&mut job, true);
                    }
                }
            }
        }
        // A send may be ready immediately, including at a chunk boundary.
        tokio::task::yield_now().await;
    };
    if matches!(result, PublishState::Abandoned) {
        crate::public_stream::try_publish(sender, job.abandon());
    }
    report.reread_peak = report.reread_peak.max(job.peak);
    report.reread_elapsed += started.elapsed();
    result
}

/// The one place where the reader waits with a merge window open: for room for `parts` (a frame's own, or a window's)
/// and for `wait` (its driver), both at once, each with its own time. Meanwhile an open window is still taken when its time
/// is over (AC-015-05 bounds every window, also one that the frame opened whose parts wait here); its parts go out
/// after those before them. Returns when all is done: `wait`'s result, whatever came of the parts, and what was found of
/// the public queue. Once found closed, the windows are observed no more and nothing else is offered.
async fn publish_during<T>(
    parts: Vec<hoh_core::public_output::PublicPart>,
    wait: impl Future<Output = T>,
    normalizer: Option<&mut crate::public_stream::Normalizer>,
    public: Option<&crate::public_stream::Publisher>,
    abandon: &watch::Receiver<bool>,
) -> (T, PublishState) {
    let mut wait = std::pin::pin!(wait);
    let (Some(normalizer), Some(sender)) = (normalizer, public) else {
        return (wait.await, PublishState::Sent);
    };
    let until = async |deadline: Option<Instant>| match deadline {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    };
    let mut abandon = abandon.clone();
    let mut done = None;
    let mut found = PublishState::Sent;
    // A frame's own parts that meet a latched abandon are counted lost (M4T09R-501); a window's are still offered, as those
    // of the reader's end are (M4T09R-305).
    let (mut parts, mut of_window) = (parts, false);
    loop {
        let mut taken = Vec::new();
        if of_window && latched(&abandon) {
            crate::public_stream::try_publish(sender, parts);
            found = found.max(PublishState::Abandoned);
            if sender.closed() {
                found = PublishState::Closed;
            }
        } else {
            let mut publish = std::pin::pin!(publish_batch(sender, parts, &mut abandon));
            let state = loop {
                tokio::select! {
                    biased;
                    of_wait = &mut wait, if done.is_none() => done = Some(of_wait),
                    state = &mut publish => break state,
                    () = until(normalizer.next_flush_deadline()) => {
                        taken.extend(normalizer.flush_due(Instant::now()));
                    }
                }
            };
            found = found.max(state);
        }
        if found == PublishState::Closed {
            normalizer.windows = None;
            crate::public_stream::try_publish(sender, taken); // counted lost
            let done = match done {
                Some(done) => done,
                None => wait.await,
            };
            return (done, found);
        }
        while taken.is_empty() {
            if let Some(done) = done {
                return (done, found);
            }
            tokio::select! {
                biased;
                of_wait = &mut wait => done = Some(of_wait),
                () = until(normalizer.next_flush_deadline()) => {
                    taken = normalizer.flush_due(Instant::now());
                }
            }
        }
        (parts, of_window) = (taken, true);
    }
}

async fn publish_batch(
    sender: &crate::public_stream::Publisher,
    parts: Vec<hoh_core::public_output::PublicPart>,
    abandon: &mut watch::Receiver<bool>,
) -> PublishState {
    if parts.is_empty() {
        return PublishState::Sent;
    }
    tokio::select! {
        biased;
        _ = abandoned(abandon) => PublishState::Abandoned,
        result = crate::public_stream::publish(sender, parts) => {
            if result.is_ok() { PublishState::Sent } else { PublishState::Closed }
        }
    }
}

/// The parts of a window: after abandon they are still offered, as those of the reader's end are (M4T09R-305).
async fn publish_window(
    sender: &crate::public_stream::Publisher,
    parts: Vec<hoh_core::public_output::PublicPart>,
    abandon: &mut watch::Receiver<bool>,
) -> PublishState {
    if !latched(abandon) {
        return publish_batch(sender, parts, abandon).await;
    }
    crate::public_stream::try_publish(sender, parts);
    if sender.closed() {
        PublishState::Closed
    } else {
        PublishState::Abandoned
    }
}

async fn read_stdout<R: AsyncRead + Unpin>(
    mut reader: FrameReader<Tee<R>>,
    events: mpsc::Sender<Judged>,
    mut abandon: watch::Receiver<bool>,
    mut public: Option<crate::public_stream::Publisher>,
    raw_copy: Option<Arc<dyn RawCopy + Send + Sync>>,
) -> StreamReport {
    let mut report = StreamReport::default();
    let mut refused = false;
    let mut normalizer = public
        .as_ref()
        .map(crate::public_stream::Publisher::live_normalizer);
    // Kept after the queue closes with the normaliser, which goes on judging every frame (DC-S2BP-ONE-VERDICT).
    let mode = public.as_ref().map(|p| p.mode);
    // Kept after the queue closes, so what is no longer published is still counted (M4T09R-301).
    let loss = public.as_ref().map(crate::public_stream::Publisher::loss);
    let mut receive_offset = 0u64;
    let mut settled = false;
    let mut was_abandoned = false;
    let mut abandoned_parts = Vec::new();
    loop {
        let flush_deadline = match (&public, normalizer.as_ref()) {
            (Some(_), Some(n)) => n.next_flush_deadline(),
            _ => None,
        };
        let frame = tokio::select! {
            biased;
            frame = reader.next() => Some(frame),
            _ = abandoned(&mut abandon) => {
                was_abandoned = true;
                break;
            }
            _ = async {
                if let Some(deadline) = flush_deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if flush_deadline.is_some() => None,
        };
        let Some(frame) = frame else {
            if let (Some(sender), Some(normalizer)) = (&public, normalizer.as_mut()) {
                let parts = normalizer.flush_due(Instant::now());
                // No window is open now, and nothing opens one before the next frame.
                match publish_batch(sender, parts, &mut abandon).await {
                    PublishState::Abandoned => {
                        was_abandoned = true;
                        break;
                    }
                    PublishState::Sent => {}
                    PublishState::Closed => {
                        if report.public_gap.is_none() {
                            report.public_gap = Some(receive_offset);
                        }
                        normalizer.windows = None;
                        public = None;
                    }
                }
            }
            continue;
        };
        match frame {
            Ok(Some(frame)) => {
                refused = matches!(frame, Frame::TooLarge(_));
                if long(&frame)
                    && let (Some(sender), Some(normalizer)) = (&public, normalizer.as_mut())
                    && let PublishState::Closed =
                        publish_window(sender, normalizer.flush_text(), &mut abandon).await
                {
                    report.public_gap.get_or_insert(receive_offset);
                    normalizer.windows = None;
                    public = None;
                }
                if public.is_none()
                    && let Some(loss) = &loss
                {
                    loss.frame_after_close(receive_offset);
                }
                // DC-S2BP-ONE-VERDICT: after close only a judging normaliser still needs frames for its verdict.
                // Native delivery and receive/loss accounting continue for every mode (S2BP-R-654).
                let seq = normalizer.as_ref().map(|_| receive_offset);
                let mut pending = None;
                if let (Some(normalizer), Some(mode)) = (normalizer.as_mut(), mode)
                    && (public.is_some() || normalizer.judges())
                {
                    let parsed = parse_frame(&frame);
                    let reduced = matches!(frame, Frame::Reduced { .. });
                    let proposal = match (&public, &raw_copy, &parsed) {
                        (Some(_), Some(_), Ok(value)) => {
                            candidate(normalizer, &frame, value, receive_offset)
                        }
                        _ => None,
                    };
                    let mut grant = None;
                    let mut found = PublishState::Sent;
                    if let Some(proposal) = proposal {
                        let (ask, answer) = tokio::sync::oneshot::channel();
                        let mut waiting = abandon.clone();
                        let routing = Routing {
                            seq,
                            ask: Some(ask),
                        };
                        // Backpressure, as for every other event. Only the reply wait is bounded.
                        let answer = async {
                            events
                                .send((Event::Frame(frame), None, routing))
                                .await
                                .ok()?;
                            Some(
                                wait_for_grant(
                                    answer,
                                    &mut waiting,
                                    &mut report,
                                    receive_offset,
                                    &proposal,
                                )
                                .await,
                            )
                        };
                        let (answer, state) = publish_during(
                            Vec::new(),
                            answer,
                            Some(normalizer),
                            public.as_ref(),
                            &abandon,
                        )
                        .await;
                        found = state;
                        if found == PublishState::Closed {
                            report.public_gap.get_or_insert(receive_offset);
                        }
                        let Some(answer) = answer else {
                            break;
                        };
                        match answer {
                            Answer::Granted => {
                                grant = raw_copy.clone().map(|copy| proposal.granted(copy));
                            }
                            Answer::Refused => {}
                            Answer::Abandoned => was_abandoned = true,
                        }
                    } else {
                        pending = Some((frame, None));
                    }
                    #[cfg(test)]
                    {
                        report.normalized_frames += 1;
                    }
                    let (parts, verdict, job) = normalise_parsed(
                        normalizer,
                        mode,
                        parsed,
                        reduced,
                        receive_offset,
                        &mut settled,
                        grant,
                    );
                    if let Some((_, slot)) = &mut pending {
                        *slot = verdict;
                    }
                    if was_abandoned {
                        abandoned_parts = parts;
                        break;
                    }
                    if let Some(sender) = &public {
                        let ((), state) = publish_during(
                            parts,
                            std::future::ready(()),
                            Some(normalizer),
                            public.as_ref(),
                            &abandon,
                        )
                        .await;
                        // What the wait above found holds though this frame has no parts: then its job does not start.
                        let mut state = state.max(found);
                        if let Some(job) = job {
                            match state {
                                PublishState::Sent => {
                                    state =
                                        publish_job(sender, job, &mut abandon, &mut report).await
                                }
                                PublishState::Closed => {
                                    report.reread_unnamed_bytes += job.source.member.length
                                }
                                PublishState::Abandoned => crate::public_stream::try_publish(
                                    sender,
                                    job.abandon_unstarted(),
                                ),
                            }
                        }
                        match state {
                            // Only the public send was abandoned. A non-candidate still owes
                            // the driver its frame and verdict below (TS4-H3).
                            PublishState::Abandoned => was_abandoned = true,
                            PublishState::Sent => {}
                            PublishState::Closed => {
                                if report.public_gap.is_none() {
                                    report.public_gap = Some(receive_offset);
                                }
                                normalizer.windows = None;
                                public = None;
                            }
                        }
                    }
                } else {
                    pending = Some((frame, None));
                }
                if seq.is_some() && !was_abandoned {
                    receive_offset += 1;
                }
                // Waiting here for the consumer is the backpressure; it is never abandoned.
                if let Some((frame, verdict)) = pending {
                    let sent =
                        events.send((Event::Frame(frame), verdict, Routing { seq, ask: None }));
                    let (sent, state) = publish_during(
                        Vec::new(),
                        sent,
                        normalizer.as_mut(),
                        public.as_ref(),
                        &abandon,
                    )
                    .await;
                    if matches!(state, PublishState::Closed) {
                        report.public_gap.get_or_insert(receive_offset);
                        public = None;
                    }
                    if sent.is_err() {
                        break;
                    }
                }
                if was_abandoned {
                    break;
                }
            }
            Ok(None) => {
                report.eof = !refused;
                break;
            }
            Err(e) => {
                report.error = Some(e.to_string());
                break;
            }
        }
    }
    if !was_abandoned && let (Some(sender), Some(normalizer)) = (&public, normalizer.as_mut()) {
        let flushed = normalizer.flush();
        if let PublishState::Closed = publish_batch(sender, flushed, &mut abandon).await {
            if report.public_gap.is_none() {
                report.public_gap = Some(receive_offset);
            }
            public = None;
        }
    }
    if was_abandoned && let (Some(sender), Some(normalizer)) = (&public, normalizer.as_mut()) {
        // Abandoned: nothing may wait, but pending and held text (redacted per DC-M4T09b) and the unfinished gap are
        // still offered to the queue; what does not fit is counted lost for the process-end gap (M4T09R-305).
        let mut parts = abandoned_parts;
        parts.extend(normalizer.flush());
        parts.push(crate::public_stream::gap(
            sender.mode,
            receive_offset,
            "native_stream_unfinished",
        ));
        crate::public_stream::try_publish(sender, parts);
    } else if let Some(sender) = &public
        && (!report.eof || !settled)
    {
        let gap =
            crate::public_stream::gap(sender.mode, receive_offset, "native_stream_unfinished");
        // A send cut short by abandon counts its gap lost itself; one never started is offered without waiting.
        let mut started = false;
        tokio::select! {
            biased;
            _ = abandoned(&mut abandon) => {}
            _ = async {
                started = true;
                sender.send(gap.clone()).await
            } => {}
        }
        if !started {
            crate::public_stream::try_publish(sender, vec![gap]);
        }
    }
    if let Some(n) = normalizer {
        report.reread_starts_refused = n.starts_refused();
        report.record_refusals("start_table_full", report.reread_starts_refused);
    }
    report.bytes = reader.bytes_read();
    report.max_buffered = reader.max_buffered();
    if refused {
        // Keep the child unblocked while the adapter ends it; nothing more is framed or kept.
        let mut inner = reader.into_inner();
        let mut sink = vec![0; READ_CHUNK];
        loop {
            let n = tokio::select! {
                biased;
                _ = abandoned(&mut abandon) => break,
                n = async {
                    let n = inner.read(&mut sink).await?;
                    if n > 0 {
                        report.discarded += n as u64;
                        // DC-M3CX-500: keep consumed bytes before the control branch can drop us.
                        tokio::task::yield_now().await;
                    }
                    Ok::<_, io::Error>(n)
                } => n,
            };
            match n {
                Ok(0) => {
                    report.eof = true;
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    report.error = Some(e.to_string());
                    break;
                }
            }
        }
        report.bytes += report.discarded;
    }
    report
}

async fn drain_stderr<R: AsyncRead + Unpin>(
    mut stderr: R,
    keep: usize,
    mut copy: Option<std::fs::File>,
    mut abandon: watch::Receiver<bool>,
) -> (StreamReport, Vec<u8>) {
    let mut report = StreamReport::default();
    let mut tail = Vec::new();
    let mut chunk = vec![0; READ_CHUNK];
    loop {
        let n = tokio::select! {
            biased;
            _ = abandoned(&mut abandon) => break,
            n = async {
                let n = stderr.read(&mut chunk).await?;
                if n > 0 {
                    report.bytes += n as u64;
                    if let Some(file) = copy.as_mut()
                        && let Err(e) = file.write_all(&chunk[..n])
                    {
                        report.error = Some(format!("stderr copy: {e}"));
                        copy = None;
                    }
                    tail.extend_from_slice(&chunk[..n]);
                    if tail.len() > keep {
                        tail.drain(..tail.len() - keep);
                    }
                    // DC-M3CX-500: the read side yields, with all read effects already recorded.
                    tokio::task::yield_now().await;
                }
                Ok::<_, io::Error>(n)
            } => n,
        };
        match n {
            Ok(0) => {
                report.eof = true;
                break;
            }
            Ok(_) => {}
            Err(e) => {
                report.error = Some(e.to_string());
                break;
            }
        }
    }
    (report, tail)
}

#[cfg(test)]
pub(crate) type JudgedFrame = (Event, Option<crate::public_stream::hold::Verdict>);

/// The stdout reader over `bytes` with the public channel `public` (DC-S2BP-ONE-VERDICT, for unit tests elsewhere in
/// the crate): every event it hands on with its verdict, in order, and every part `receiver` got, drained as the reader
/// publishes. Without a receiver the channel's queue is closed from the start (its receiver dropped). The reader, the
/// writer of `bytes`, the event collector and the drain are futures of the calling task, never spawned tasks
/// (S2BP-LEAD-01: host::begun's spawn scan).
#[cfg(test)]
pub(crate) async fn read_stdout_for_test(
    bytes: &[u8],
    public: crate::public_stream::Publisher,
    receiver: Option<crate::public_stream::Receiver>,
) -> (Vec<JudgedFrame>, Vec<hoh_core::public_output::PublicPart>) {
    let (_report, delivered, parts) = read_stdout_report_for_test(bytes, public, receiver).await;
    (delivered, parts)
}

/// [`read_stdout_for_test`] with the reader's own report: whether it met a closed queue (`public_gap`) shows only
/// there, never in the parts a receiver got (S2BP-R-602).
#[cfg(test)]
pub(crate) async fn read_stdout_report_for_test(
    bytes: &[u8],
    public: crate::public_stream::Publisher,
    receiver: Option<crate::public_stream::Receiver>,
) -> (
    StreamReport,
    Vec<JudgedFrame>,
    Vec<hoh_core::public_output::PublicPart>,
) {
    use tokio::io::AsyncWriteExt as _;
    let (mut write, read) = tokio::io::duplex(1 << 16);
    let reader = FrameReader::new(
        Tee {
            inner: read,
            copy: None,
        },
        FRAME_LIMIT,
        READ_CHUNK,
    );
    let (events, mut rx) = mpsc::channel(1 << 16);
    let (_stop, abandoned) = watch::channel(false);
    let writer = async move {
        write.write_all(bytes).await.expect("the reader reads");
        drop(write);
    };
    let collect = async move {
        let mut delivered = Vec::new();
        while let Some((event, verdict, _)) = rx.recv().await {
            delivered.push((event, verdict));
        }
        delivered
    };
    let drain = async move {
        let mut parts = Vec::new();
        let Some(mut receiver) = receiver else {
            return parts;
        };
        while let Some(pending) = receiver.recv().await {
            receiver.loss.settled();
            parts.push(pending.part);
        }
        parts
    };
    // join! drops each future as it completes: the reader's end drops its event sender and its publisher, which ends
    // the collector and the drain.
    let (report, (), delivered, parts) = tokio::join!(
        read_stdout(reader, events, abandoned, Some(public), None),
        writer,
        collect,
        drain
    );
    (report, delivered, parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{PidfdFlags, pidfd_open, pidfd_send_signal};
    use std::os::fd::AsFd as _;

    async fn frames_until_exit(process: &mut Process) -> Vec<Frame> {
        let mut frames = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(2), process.next()).await {
                Ok(Some(Event::Frame(frame))) => frames.push(frame),
                Ok(Some(Event::Exit(_))) => return frames,
                Ok(None) => break,
                Err(_) => {}
            }
        }
        frames
    }

    #[tokio::test]
    async fn test_027_06_raw_copy_handle_is_the_tee_file() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("stdout.copy");
        let slot = Arc::new(Mutex::new(None));
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "printf 'hello\\n'"]);
        let mut process = Process::spawn(
            command,
            Config {
                stdout_copy: Some(path.clone()),
                reduce: Some(crate::codex::app_server::REDUCE),
                copy_observe: Some(Arc::clone(&slot)),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let _frames = frames_until_exit(&mut process).await;
        let handle = slot
            .lock()
            .expect("observe")
            .clone()
            .expect("spawn with v2 REDUCE opens a raw copy handle");
        let file = std::fs::File::open(&path)?;
        let stat = rustix::fs::fstat(&file).map_err(std::io::Error::from)?;
        assert_eq!(handle.identity(), (stat.st_dev, stat.st_ino));
        let mut buf = [0u8; 16];
        let n = RawCopy::read_at(handle.as_ref(), 0, &mut buf)?;
        assert_eq!(&buf[..n], b"hello\n");
        drop(process);

        let target = dir.path().join("target.copy");
        std::fs::File::create(&target)?;
        let link = dir.path().join("link.copy");
        std::os::unix::fs::symlink(&target, &link)?;
        let link_slot = Arc::new(Mutex::new(None));
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "printf '%s\\n' '{\"ok\":1}'"]);
        let mut process = Process::spawn(
            command,
            Config {
                stdout_copy: Some(link),
                reduce: Some(crate::codex::app_server::REDUCE),
                copy_observe: Some(Arc::clone(&link_slot)),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let frames = frames_until_exit(&mut process).await;
        assert!(
            link_slot.lock().expect("observe").is_none(),
            "a pre-placed symlink opens no raw copy handle"
        );
        assert!(
            frames
                .iter()
                .any(|frame| matches!(frame, Frame::Line(line) if line == br#"{"ok":1}"#)),
            "the turn runs as today"
        );
        drop(process);

        let other = dir.path().join("other.copy");
        let writer = std::fs::File::create(&path)?;
        std::fs::File::create(&other)?;
        assert!(
            open_raw_copy(&other, &writer).is_err(),
            "a different inode is not the tee file"
        );
        Ok(())
    }

    /// TSC1-R-101 / TSC1-R-100. The copy fd is opened with `O_CLOEXEC` before the child starts, so a
    /// spawned child's `/proc/self/fd` holds no descriptor on the copy's `(st_dev, st_ino)`.
    /// `RawCopy::len` is the tee file's length. A non-regular file, and a rule with `watched: None`
    /// (`EXEC_REDUCE`, `SKIP`), opens no handle. Green on the production flags; dropping
    /// `OFlags::CLOEXEC` leaks the copy into the child.
    #[tokio::test]
    async fn test_027_06_raw_copy_fd_is_not_inherited_and_unwatched_opens_none()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("stdout.copy");
        let slot = Arc::new(Mutex::new(None));
        // List every fd the child actually holds. `stat` follows the `/proc/self/fd` symlink, so
        // the numbers are the open file's `(st_dev, st_ino)`, not the proc symlink's.
        let script = r#"for f in /proc/self/fd/*; do devino=$(/usr/bin/stat -c '%d %i' "$f") || continue; target=$(/usr/bin/readlink "$f" || true); printf '%s %s\n' "$devino" "$target"; done"#;
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", script]);
        let mut process = Process::spawn(
            command,
            Config {
                stdout_copy: Some(path.clone()),
                reduce: Some(crate::codex::app_server::REDUCE),
                copy_observe: Some(Arc::clone(&slot)),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let frames = frames_until_exit(&mut process).await;
        let handle = slot
            .lock()
            .expect("observe")
            .clone()
            .expect("watched REDUCE opens a raw copy handle");
        let file = std::fs::File::open(&path)?;
        let stat = rustix::fs::fstat(&file).map_err(std::io::Error::from)?;
        assert_eq!(handle.identity(), (stat.st_dev, stat.st_ino));
        let reported = RawCopy::len(handle.as_ref())?;
        let on_disk = std::fs::metadata(&path)?.len();
        assert_eq!(reported, on_disk, "RawCopy::len is the tee file length");
        assert!(reported > 0, "the child wrote the fd list into the copy");
        let (dev, ino) = handle.identity();
        let mut listed = 0usize;
        for frame in &frames {
            let Frame::Line(line) = frame else {
                continue;
            };
            let text = std::str::from_utf8(line).unwrap_or("");
            let mut parts = text.split_whitespace();
            let Some(child_dev) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
                continue;
            };
            let Some(child_ino) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
                continue;
            };
            listed += 1;
            let target = parts.next().unwrap_or("");
            assert!(
                (child_dev, child_ino) != (dev, ino),
                "raw copy fd leaked into child process: {child_dev} {child_ino} {target}"
            );
            assert_ne!(
                target,
                path.to_str().unwrap_or(""),
                "raw copy path leaked into child process"
            );
        }
        assert!(listed > 0, "child listed no /proc/self/fd entries");
        drop(process);

        let null_slot = Arc::new(Mutex::new(None));
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "printf 'x\\n'"]);
        let mut process = Process::spawn(
            command,
            Config {
                stdout_copy: Some(std::path::PathBuf::from("/dev/null")),
                reduce: Some(crate::codex::app_server::REDUCE),
                copy_observe: Some(Arc::clone(&null_slot)),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let _frames = frames_until_exit(&mut process).await;
        assert!(
            null_slot.lock().expect("observe").is_none(),
            "a non-regular file (/dev/null) opens no raw copy handle"
        );
        drop(process);

        for (label, reduce, skip) in [
            ("EXEC_REDUCE", Some(crate::codex::EXEC_REDUCE), None),
            ("SKIP", None, Some(crate::codex::app_server::SKIP)),
        ] {
            let quiet = dir.path().join(label);
            let quiet_slot = Arc::new(Mutex::new(None));
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", "printf 'ok\\n'"]);
            let mut process = Process::spawn(
                command,
                Config {
                    stdout_copy: Some(quiet),
                    reduce,
                    skip,
                    copy_observe: Some(Arc::clone(&quiet_slot)),
                    ..Config::default()
                },
                &hoh_core::spawn::Direct::plain(),
                InheritedHoh::PlainInheritUnchanged,
            )?;
            let _frames = frames_until_exit(&mut process).await;
            assert!(
                quiet_slot.lock().expect("observe").is_none(),
                "{label} has watched=None and opens no raw copy handle"
            );
            drop(process);
        }
        Ok(())
    }

    // T09R-107 / AC-011-05: EOF belongs to the current native turn, even in a reused process. Only a start frame
    // clears the settled turn: a frame after the end that starts nothing (`after`) leaves it settled (LOW10-R-100).
    async fn low10_current_turn_gap(
        mode: crate::public_stream::Mode,
        start: &str,
        end: &str,
        after: &str,
    ) {
        for (label, frames, expected) in [
            ("single settled turn", vec![start, end], 0),
            ("last turn settled", vec![start, end, start, end], 0),
            ("second turn unfinished", vec![start, end, start], 1),
            (
                "a frame after the end that starts nothing",
                vec![start, end, after],
                0,
            ),
        ] {
            let (publisher, receiver) = crate::public_stream::channel(
                mode,
                &crate::compat::admission::testing::admitted(mode.transport()),
            );
            let bytes = frames.join("\n") + "\n";
            let (events, parts) =
                read_stdout_for_test(bytes.as_bytes(), publisher, Some(receiver)).await;
            assert_eq!(
                events
                    .iter()
                    .filter(|(e, _)| matches!(e, Event::Frame(_)))
                    .count(),
                frames.len(),
                "{mode:?} / {label}: all native frames delivered"
            );
            assert_eq!(
                parts
                    .iter()
                    .filter(|p| p.activity.as_deref() == Some("native_stream_unfinished"))
                    .count(),
                expected,
                "{mode:?} / {label}: exactly one gap only when the current turn is unfinished"
            );
        }
    }

    /// PK4A-R-101: only this transport's end can suppress the EOF gap.
    #[tokio::test]
    async fn test_011_05_pk4c_turn_ends_only_in_its_own_protocol() {
        use crate::public_stream::Mode::*;
        let protocols = [
            (
                Claude,
                r#"{"type":"system","subtype":"init"}"#,
                r#"{"type":"result"}"#,
            ),
            (
                CodexExec,
                r#"{"type":"turn.started"}"#,
                r#"{"type":"turn.completed"}"#,
            ),
            (
                CodexAppServer,
                r#"{"method":"turn/started"}"#,
                r#"{"method":"turn/completed"}"#,
            ),
            (
                Pi,
                r#"{"type":"agent_start"}"#,
                r#"{"type":"agent_settled"}"#,
            ),
        ];
        let mut wrong = Vec::new();
        for (mode, start, _) in protocols {
            for (source, _, end) in protocols {
                let (publisher, receiver) = crate::public_stream::channel(
                    mode,
                    &crate::compat::admission::testing::admitted(mode.transport()),
                );
                let bytes = format!("{start}\n{end}\n");
                let (events, parts) =
                    read_stdout_for_test(bytes.as_bytes(), publisher, Some(receiver)).await;
                assert_eq!(events.len(), 2);
                let gaps = parts
                    .iter()
                    .filter(|p| p.activity.as_deref() == Some("native_stream_unfinished"))
                    .count();
                if gaps != usize::from(mode != source) {
                    wrong.push((mode, end, gaps));
                }
            }
        }
        assert!(wrong.is_empty(), "unexpected EOF gap counts: {wrong:?}");
    }

    #[tokio::test]
    async fn test_011_05_low10_t09r107_claude_current_turn_gap() {
        low10_current_turn_gap(
            crate::public_stream::Mode::Claude,
            r#"{"type":"system","subtype":"init"}"#,
            r#"{"type":"result"}"#,
            r#"{"type":"rate_limit_event"}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn test_011_05_low10_t09r107_claude_turn_starting_gap() {
        // Both pinned Claude registries identify system/turn_starting as well as the initial system/init.
        low10_current_turn_gap(
            crate::public_stream::Mode::Claude,
            r#"{"type":"system","subtype":"turn_starting"}"#,
            r#"{"type":"result"}"#,
            r#"{"type":"system","subtype":"status"}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn test_011_05_low10_t09r107_exec_current_turn_gap() {
        low10_current_turn_gap(
            crate::public_stream::Mode::CodexExec,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"turn.completed"}"#,
            r#"{"type":"thread.started","thread_id":"t"}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn test_011_05_low10_t09r107_app_server_current_turn_gap() {
        low10_current_turn_gap(
            crate::public_stream::Mode::CodexAppServer,
            r#"{"method":"turn/started"}"#,
            r#"{"method":"turn/completed"}"#,
            r#"{"method":"thread/tokenUsage/updated","params":{}}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn test_011_05_low10_t09r107_pi_current_turn_gap() {
        low10_current_turn_gap(
            crate::public_stream::Mode::Pi,
            r#"{"type":"agent_start"}"#,
            r#"{"type":"agent_settled"}"#,
            r#"{"type":"response","command":"get_state","success":true}"#,
        )
        .await;
    }

    /// LOW10-R-100: Pi's turn is settled by `agent_settled` alone. An `agent_end`, with or without `willRetry`, leaves it
    /// open, so EOF right after it is the one `native_stream_unfinished` gap.
    #[tokio::test]
    async fn test_011_05_pk4a_low10_r100_pi_agent_end_leaves_the_turn_open() {
        let mode = crate::public_stream::Mode::Pi;
        for end in [
            r#"{"type":"agent_end","messages":[]}"#,
            r#"{"type":"agent_end","messages":[],"willRetry":false}"#,
            r#"{"type":"agent_end","messages":[],"willRetry":true}"#,
        ] {
            let (publisher, receiver) = crate::public_stream::channel(
                mode,
                &crate::compat::admission::testing::admitted(mode.transport()),
            );
            let bytes = format!("{{\"type\":\"agent_start\"}}\n{end}\n");
            let (_events, parts) =
                read_stdout_for_test(bytes.as_bytes(), publisher, Some(receiver)).await;
            assert_eq!(
                parts
                    .iter()
                    .filter(|p| p.activity.as_deref() == Some("native_stream_unfinished"))
                    .count(),
                1,
                "{end}: EOF after agent_end is an unfinished turn"
            );
        }
    }

    /// FLAKE25-R-002: the lifecycle queue holds its one frame, so the supervisor cannot deliver Exit yet.
    /// Public EOF belongs to the finished stdout reader and must not wait for that unrelated delivery.
    #[tokio::test]
    async fn test_011_05_flake25_public_close_does_not_wait_for_exit_delivery()
    -> Result<(), Box<dyn std::error::Error>> {
        let (publisher, mut receiver) = crate::public_stream::channel(
            crate::public_stream::Mode::Pi,
            &crate::compat::admission::testing::admitted(crate::compat::Transport::Rpc),
        );
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "printf '%s\\n' '{\"type\":\"agent_settled\"}'"]);
        let mut process = Process::spawn(
            command,
            Config {
                queue: 1,
                public: Some(publisher),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let closed = tokio::time::timeout(Duration::from_secs(1), async {
            while receiver.recv().await.is_some() {}
        })
        .await
        .is_ok();
        // Reap before asserting, including on red: only the process this test created is touched.
        while let Some(event) =
            tokio::time::timeout(Duration::from_secs(10), process.next()).await?
        {
            if matches!(event, Event::Exit(_)) {
                break;
            }
        }
        assert!(
            closed,
            "FLAKE25-R-002: an unused supervisor Publisher kept the public channel open after stdout EOF"
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_low10_s2bp654_closed_nonjudging_queue_skips_normalization()
    -> Result<(), Box<dyn std::error::Error>> {
        // docs/m4-native-public-streams.md: after close normalization is needed "only for the verdict".
        // Each first frame produces a part, observes the closed queue, and leaves two later native frames to drain.
        for (mode, transport, frame, normalized) in [
            (
                crate::public_stream::Mode::Claude,
                crate::compat::Transport::StreamJson,
                r#"{"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text","text":"hello"}]}}"#,
                1,
            ),
            (
                crate::public_stream::Mode::CodexAppServer,
                crate::compat::Transport::AppServer,
                r#"{"method":"item/completed","params":{"threadId":"t","turnId":"r","item":{"id":"m","type":"agentMessage","text":"hello"}}}"#,
                3,
            ),
        ] {
            let (publisher, receiver) = crate::public_stream::channel(
                mode,
                &crate::compat::admission::testing::admitted(transport),
            );
            let loss = publisher.loss();
            drop(receiver);
            let bytes = format!("{frame}\n{frame}\n{frame}\n");
            let reader = FrameReader::new(
                Tee {
                    inner: bytes.as_bytes(),
                    copy: None,
                },
                FRAME_LIMIT,
                READ_CHUNK,
            );
            let (events, mut delivered) = mpsc::channel(8);
            let (_stop, abandon) = watch::channel(false);
            let report = read_stdout(reader, events, abandon, Some(publisher), None).await;
            let mut count = 0;
            while delivered.recv().await.is_some() {
                count += 1;
            }
            assert_eq!(count, 3, "native delivery continues after close");
            assert!(report.eof);
            assert_eq!(report.public_gap, Some(0));
            assert_eq!(
                loss.summary().frames_after_close,
                2,
                "every later receive position is counted"
            );
            assert_eq!(
                report.normalized_frames, normalized,
                "{mode:?}: normalization after close is only for a verdict"
            );
        }
        Ok(())
    }

    // An always-ready synthetic pipe with the same cooperative debit as Tokio pipes. The finite
    // fuse makes the broken loop end with an assertion, never a timer-dependent test timeout.
    struct CooperativePipe {
        reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        stop: watch::Sender<bool>,
        signal_at: usize,
    }

    impl AsyncRead for CooperativePipe {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            use std::sync::atomic::Ordering;
            let coop = std::task::ready!(tokio::task::coop::poll_proceed(cx));
            let n = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 512 {
                return Poll::Ready(Err(io::Error::other("test read fuse")));
            }
            buf.put_slice(b"xx");
            if n == self.signal_at {
                self.stop.send_replace(true);
            }
            coop.made_progress();
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn test_027_03_m3cx500_stderr_abandon_within_one_cooperative_read()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        for initially_set in [false, true] {
            let reads = Arc::new(AtomicUsize::new(0));
            let (stop, abandoned) = watch::channel(initially_set);
            let pipe = CooperativePipe {
                reads: reads.clone(),
                stop,
                signal_at: 1,
            };
            let (report, tail) = tokio::spawn(async move {
                for _ in 0..127 {
                    tokio::task::consume_budget().await;
                }
                drain_stderr(pipe, 4, None, abandoned).await
            })
            .await?;
            let count = reads.load(Ordering::SeqCst);
            assert!(count <= 1, "abandon starved for {count} reads");
            assert!(!report.eof && report.error.is_none());
            assert_eq!(report.bytes, (2 * count) as u64);
            assert_eq!(tail, b"xx"[..2 * count]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn test_027_03_m3cx500_refused_stdout_abandon_within_one_cooperative_read()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let reads = Arc::new(AtomicUsize::new(0));
        let (stop, abandoned) = watch::channel(false);
        let pipe = CooperativePipe {
            reads: reads.clone(),
            stop,
            signal_at: 2,
        };
        let reader = FrameReader::new(
            Tee {
                inner: pipe,
                copy: None,
            },
            1,
            2,
        );
        let (events, mut rx) = mpsc::channel(4);
        let report = read_stdout(reader, events, abandoned, None, None).await;
        let count = reads.load(Ordering::SeqCst);
        assert!(count <= 2, "abandon starved for {} drain reads", count - 1);
        assert!(matches!(
            rx.recv().await,
            Some((Event::Frame(Frame::TooLarge(_)), _, _))
        ));
        assert_eq!(report.discarded, 2);
        assert_eq!(report.bytes, 4);
        assert!(!report.eof && report.error.is_none());
        Ok(())
    }

    /// Set by a test: after a group signal to this leader, wait until this file exists (the leader's handler ran).
    static AFTER_GROUP_SIGNAL: std::sync::Mutex<Option<(Pid, PathBuf)>> =
        std::sync::Mutex::new(None);

    pub(super) fn after_group_signal(pid: Pid) {
        let marker = AFTER_GROUP_SIGNAL.lock().ok().and_then(|hook| {
            hook.as_ref()
                .filter(|(leader, _)| *leader == pid)
                .map(|(_, marker)| marker.clone())
        });
        if let Some(marker) = marker {
            let until = Instant::now() + Duration::from_secs(2);
            while !marker.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// docs/adr/ADR-022.md decision 14: in the runner's mode the host's ladder decides SIGTERM and SIGKILL; an
    /// adapter's native cancel is one signal to the leader, recorded, with no escalation after it.
    #[tokio::test]
    async fn a_leader_signal_is_sent_once_and_starts_no_escalation()
    -> Result<(), Box<dyn std::error::Error>> {
        // The handlers write with os.write: a print in a handler can re-enter the buffered writer that print('ready')
        // is still flushing when SIGINT comes (RuntimeError: reentrant call), seen under load.
        let mut command = Command::new("python3");
        command.arg("-c").arg(
            "import os, signal, sys, time\n\
             def interrupted(*_):\n    os.write(1, b'interrupted\\n')\n\
             signal.signal(signal.SIGINT, interrupted)\n\
             signal.signal(signal.SIGTERM, lambda *_: (os.write(1, b'terminated\\n'), sys.exit(0)))\n\
             print('ready', flush=True)\n\
             time.sleep(1.5)\n\
             print('done', flush=True)\n",
        );
        let mut p = Process::spawn(
            command,
            Config {
                escalation: Escalation {
                    native: None,
                    native_grace: Duration::ZERO,
                    term_grace: Duration::from_millis(100),
                    kill_grace: Duration::from_millis(100),
                },
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let mut lines = Vec::new();
        let report = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = p.next().await {
                match event {
                    Event::Frame(Frame::Line(line)) => {
                        let line = String::from_utf8_lossy(&line).trim().to_owned();
                        if line == "ready" {
                            p.signal_leader(Signal::Interrupt);
                        }
                        lines.push(line);
                    }
                    Event::Exit(report) => return Some(*report),
                    Event::Frame(_) => {}
                }
            }
            None
        })
        .await?
        .ok_or("no exit report")?;
        assert_eq!(lines, ["ready", "interrupted", "done"], "{report:?}");
        assert_eq!(report.cause, Cause::Exited, "{report:?}");
        assert_eq!(report.status, Some(Termination::Code(0)), "{report:?}");
        let sent: Vec<(Target, Signal)> =
            report.steps.iter().map(|s| (s.target, s.signal)).collect();
        assert_eq!(sent, [(Target::Leader, Signal::Interrupt)]);
        Ok(())
    }

    /// Only the group is sent SIGTERM, so the leader gets it at most once, as a member when the group is signalled:
    /// a leader outside its group then gets none (this test), one back in it gets it once; SIGKILL still reaches a
    /// leader outside its group through its pidfd after the grace (FU-21, FU-30, M1T07R-103).
    #[tokio::test]
    async fn a_leader_outside_its_group_gets_sigkill_not_sigterm()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let count = tmp.path().join("terms");
        let mut command = std::process::Command::new("python3");
        command.arg("-c").arg(format!(
            "import os, signal, time\n\
             signal.signal(signal.SIGTERM, lambda *_: open('{count}', 'a').write('term\\n'))\n\
             os.setpgid(0, os.getpgid(os.getppid()))\n\
             print(os.getpid(), flush=True)\n\
             while True:\n    time.sleep(1)\n",
            count = count.display()
        ));
        let mut p = Process::spawn(
            command,
            Config::default(),
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let leader = Pid::from_raw(p.pid() as i32).ok_or("a pid")?;
        // Held while the leader is still unreaped (it runs until it is stopped): the cleanup below signals the process
        // and never a number the supervisor's reap has freed (CIR-103, -152).
        let held = pidfd_open(leader, PidfdFlags::empty())?;
        // Out of its group once it says its pid; only then is it ended (FU-32).
        match tokio::time::timeout(Duration::from_secs(10), p.next()).await? {
            Some(Event::Frame(_)) => {}
            other => return Err(format!("expected the leader's pid, got {other:?}").into()),
        }
        let started = Instant::now();
        p.cancel(Escalation {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_millis(500),
            kill_grace: Duration::from_secs(2),
        });
        let report = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = p.next().await {
                if let Event::Exit(report) = event {
                    return Some(*report);
                }
            }
            None
        })
        .await;
        // The supervisor reaps the leader before it reports, so its number can be another's by now: the process is
        // looked at through the pidfd held since the spawn, reaped by its fdinfo (a zombie left unreaped is left, as
        // the earlier !reaped(pid) had it; CIR-201), and killed through it.
        let left =
            !crate::identity::reaped_held(&held, leader.as_raw_pid() as u32).unwrap_or(false);
        if left {
            let _ = pidfd_send_signal(held.as_fd(), RawSignal::KILL);
        }
        let report = report?.ok_or("no exit report")?;
        let terms = std::fs::read_to_string(&count)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            terms, 0,
            "SIGTERM delivered {terms} times to a leader outside its group"
        );
        assert_eq!(report.status, Some(Termination::Signal(9)), "{report:?}");
        assert!(
            started.elapsed() >= Duration::from_millis(500),
            "killed before the grace"
        );
        assert!(!left, "leader survived");
        Ok(())
    }

    /// A leader whose SIGTERM handler moves it out of its group gets SIGTERM once, not again through its pidfd, and
    /// is still killed after the grace (FU-01). The stop is started once the leader says its handler is set (its pid
    /// line), not by a deadline running from the spawn, which a slow start would outrun (ADR-022 decision 10, v2;
    /// CIR-301).
    #[tokio::test]
    async fn a_leader_leaving_its_group_on_sigterm_gets_it_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let (count, marker) = (tmp.path().join("terms"), tmp.path().join("moved"));
        let mut command = std::process::Command::new("python3");
        command.arg("-c").arg(format!(
            "import os, signal, time\n\
             def on_term(*_):\n    open('{count}', 'a').write('term\\n')\n    \
             if not os.path.exists('{marker}'):\n        \
             os.setpgid(0, os.getpgid(os.getppid()))\n        open('{marker}', 'w').close()\n\
             signal.signal(signal.SIGTERM, on_term)\n\
             print(os.getpid(), flush=True)\n\
             while True:\n    time.sleep(1)\n",
            count = count.display(),
            marker = marker.display()
        ));
        let mut p = Process::spawn(
            command,
            Config::default(),
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let leader = Pid::from_raw(p.pid() as i32).ok_or("a pid")?;
        // Held while the leader is still unreaped (it runs until it is stopped): the cleanup below signals the process
        // and never a number the supervisor's reap has freed (CIR-103, -152).
        let held = pidfd_open(leader, PidfdFlags::empty())?;
        *AFTER_GROUP_SIGNAL.lock().map_err(|_| "hook")? = Some((leader, marker.clone()));
        match tokio::time::timeout(Duration::from_secs(10), p.next()).await? {
            Some(Event::Frame(_)) => {}
            other => return Err(format!("expected the leader's pid, got {other:?}").into()),
        }
        p.cancel(Escalation {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_millis(500),
            kill_grace: Duration::from_secs(2),
        });
        let report = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = p.next().await {
                if let Event::Exit(report) = event {
                    return Some(*report);
                }
            }
            None
        })
        .await;
        *AFTER_GROUP_SIGNAL.lock().map_err(|_| "hook")? = None;
        // The supervisor reaps the leader before it reports, so its number can be another's by now: the process is
        // looked at through the pidfd held since the spawn, reaped by its fdinfo (a zombie left unreaped is left, as
        // the earlier !reaped(pid) had it; CIR-201), and killed through it.
        let left =
            !crate::identity::reaped_held(&held, leader.as_raw_pid() as u32).unwrap_or(false);
        if left {
            let _ = pidfd_send_signal(held.as_fd(), RawSignal::KILL);
        }
        let report = report?.ok_or("no exit report")?;
        let terms = std::fs::read_to_string(&count)
            .unwrap_or_default()
            .lines()
            .count();
        assert!(marker.exists(), "the handler did not move the leader");
        assert_eq!(terms, 1, "SIGTERM delivered {terms} times");
        assert_eq!(report.status, Some(Termination::Signal(9)), "{report:?}");
        assert!(!left, "leader survived");
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_reader_keeps_reading_stdout_and_stays_cancellable_when_public_drain_drops()
    -> Result<(), Box<dyn std::error::Error>> {
        let (publisher, receiver) = crate::public_stream::channel(
            crate::public_stream::Mode::Claude,
            &crate::compat::admission::testing::admitted(crate::compat::Transport::StreamJson),
        );
        drop(receiver);
        let mut command = std::process::Command::new("python3");
        command.arg("-c").arg(
            "import json\nfor i in range(3):\n    print(json.dumps({'type':'assistant','uuid':f'u{i}','message':{'id':'m','content':[{'type':'text','text':f'msg-{i}'}]}}), flush=True)\n",
        );
        let mut p = Process::spawn(
            command,
            Config {
                public: Some(publisher.clone()),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let mut frames = Vec::new();
        let mut exit = None;
        while let Some(event) = tokio::time::timeout(Duration::from_secs(10), p.next()).await? {
            match event {
                Event::Frame(f) => frames.push(f),
                Event::Exit(r) => {
                    exit = Some(*r);
                    break;
                }
            }
        }
        let report = exit.ok_or("no exit report")?;
        assert!(
            report.stderr_tail.is_empty(),
            "child stderr must be empty: {}",
            String::from_utf8_lossy(&report.stderr_tail)
        );
        assert_eq!(
            frames.len(),
            3,
            "native reader must keep reading stdout after public drain disappears"
        );
        assert!(
            report.stdout.eof,
            "stdout must reach EOF cleanly: {report:?}"
        );
        assert_eq!(
            report.stdout.public_gap,
            Some(0),
            "dropped public frames must record one gap offset"
        );

        // Cancel stays reachable after the public drain is gone.
        let mut slow = std::process::Command::new("python3");
        slow.arg("-c").arg(
            "import json, signal\n\
             print(json.dumps({'type':'assistant','uuid':'s0','message':{'id':'m','content':[{'type':'text','text':'hi'}]}}), flush=True)\n\
             signal.pause()\n",
        );
        let mut p = Process::spawn(
            slow,
            Config {
                public: Some(publisher),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        match tokio::time::timeout(Duration::from_secs(10), p.next()).await? {
            Some(Event::Frame(_)) => {}
            other => {
                return Err(
                    format!("expected first frame after dropped drain, got {other:?}").into(),
                );
            }
        }
        p.cancel(Escalation {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_millis(200),
            kill_grace: Duration::from_secs(2),
        });
        let exit = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = p.next().await {
                if let Event::Exit(report) = event {
                    return Some(*report);
                }
            }
            None
        })
        .await?
        .ok_or("no cancel exit report")?;
        assert_eq!(exit.cause, Cause::Cancelled);
        assert_eq!(exit.stdout.public_gap, Some(0));
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_abandon_flushes_pending_public_text_and_sends_the_unfinished_gap()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::AsyncWriteExt as _;
        let (publisher, mut receiver) = crate::public_stream::channel(
            crate::public_stream::Mode::CodexAppServer,
            &crate::compat::admission::testing::admitted(crate::compat::Transport::AppServer),
        );
        let (mut write, read) = tokio::io::duplex(4096);
        let reader = FrameReader::new(
            Tee {
                inner: read,
                copy: None,
            },
            1 << 20,
            4096,
        );
        let (events, mut rx) = mpsc::channel(4);
        let (stop, abandoned) = watch::channel(false);
        let task = tokio::spawn(read_stdout(
            reader,
            events,
            abandoned,
            Some(publisher),
            None,
        ));
        write
            .write_all(
                b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"m\",\"delta\":\"line\\npassword tail\"}}\n",
            )
            .await?;
        assert!(matches!(rx.recv().await, Some((Event::Frame(_), _, _))));
        stop.send_replace(true);
        let report = task.await?;
        drop(write);
        assert!(!report.eof);
        let mut parts = Vec::new();
        while let Some(pending) = receiver.recv().await {
            parts.push(pending.part);
        }
        let text: String = parts
            .iter()
            .filter(|p| p.kind == hoh_core::public_output::PublicKind::Message)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(
            text, "line\n[redacted]",
            "pending coalesced text and the held tail flush (redacted) on abandon: {parts:?}"
        );
        assert!(
            parts
                .iter()
                .any(|p| p.kind == hoh_core::public_output::PublicKind::Gap
                    && p.activity.as_deref() == Some("native_stream_unfinished")),
            "an abandoned stream still sends its unfinished gap: {parts:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_an_unadmitted_channel_reaches_the_public_stream_only_as_its_diagnostic()
    -> Result<(), Box<dyn std::error::Error>> {
        // T11S1D-100 (docs/adr/ADR-043.md decisions 1 and 5) through the product's reader: codex verified on its App
        // Server with only the App Server's public group, its turn on exec (`for_mode`, as a downgrade gives it). The
        // reader's normaliser is the channel's: every exec frame reaches the public stream only as the aggregated
        // `public_stream_unsupported` diagnostic (its first per frame kind with the text, the counts at the end) or a
        // gap, never the native message, tool output or usage.
        use crate::compat::admission::testing;
        use crate::compat::{SuiteStatus, Transport};
        use hoh_core::public_output::PublicKind;
        use tokio::io::AsyncWriteExt as _;
        const NATIVE: &str = "T11S1D_100_NATIVE_TEXT";
        let (agent, version) = testing::reference(Transport::AppServer);
        let probed = testing::probed(agent, Transport::AppServer, version);
        let mut cases = testing::core_cases();
        cases.extend(testing::group(Transport::AppServer, SuiteStatus::Pass));
        let admission = testing::admission(agent, &probed, cases);
        let (app, mut receiver) =
            crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, &admission);
        assert!(
            app.authorization().granted().is_some(),
            "the App Server is admitted"
        );
        let exec = app.for_mode(crate::public_stream::Mode::CodexExec);
        drop(app);
        let why = exec
            .authorization()
            .unverified()
            .map(|u| u.text())
            .ok_or("exec has no proof of its own and is unsupported")?;
        let (mut write, read) = tokio::io::duplex(1 << 16);
        let (events, mut rx) = mpsc::channel(16);
        let (_stop, abandoned) = watch::channel(false);
        let task = tokio::spawn(read_stdout(
            duplex_reader(read),
            events,
            abandoned,
            Some(exec),
            None,
        ));
        let frames = [
            json_line(r#"{"type":"thread.started","thread_id":"t"}"#),
            json_line(r#"{"type":"turn.started"}"#),
            json_line(&format!(
                r#"{{"type":"item.completed","item":{{"id":"m1","type":"agent_message","text":"{NATIVE} one"}}}}"#
            )),
            json_line(&format!(
                r#"{{"type":"item.completed","item":{{"id":"m2","type":"agent_message","text":"{NATIVE} two"}}}}"#
            )),
            json_line(&format!(
                r#"{{"type":"item.completed","item":{{"id":"c1","type":"command_execution","command":"cat x","aggregated_output":"{NATIVE} tool","exit_code":0,"status":"completed"}}}}"#
            )),
            json_line(
                r#"{"type":"turn.completed","usage":{"input_tokens":20,"cached_input_tokens":0,"output_tokens":10}}"#,
            ),
        ];
        for frame in &frames {
            write.write_all(frame.as_bytes()).await?;
        }
        drop(write);
        let mut seen = 0;
        while let Some(event) = rx.recv().await {
            if matches!(event, (Event::Frame(_), _, _)) {
                seen += 1;
            }
        }
        let report = task.await?;
        assert!(report.eof, "{report:?}");
        assert_eq!(seen, frames.len(), "the adapter still gets every frame");
        let mut parts = Vec::new();
        while let Some(pending) = receiver.recv().await {
            parts.push(pending.part);
        }
        for part in &parts {
            assert!(
                matches!(part.kind, PublicKind::Diagnostic | PublicKind::Gap),
                "only the diagnostic or a gap: {part:?}"
            );
            assert!(
                !part.text.contains(NATIVE),
                "native text published: {part:?}"
            );
        }
        let diagnostics: Vec<_> = parts
            .iter()
            .filter(|p| p.activity.as_deref() == Some(crate::public_stream::UNSUPPORTED))
            .collect();
        let firsts: Vec<_> = diagnostics.iter().filter(|p| !p.text.is_empty()).collect();
        assert!(!firsts.is_empty(), "{parts:?}");
        assert!(firsts.iter().all(|p| p.text == why), "{firsts:?}");
        // Per frame kind the last count (the end's, or the first's when the kind came once) is how many came.
        let mut counts = std::collections::BTreeMap::new();
        for p in &diagnostics {
            let count = counts.entry(p.frame_kind.clone()).or_insert(0);
            *count = p.count.unwrap_or_default().max(*count);
        }
        assert_eq!(
            counts.values().sum::<u64>(),
            frames.len() as u64,
            "every frame is counted: {parts:?}"
        );
        Ok(())
    }

    fn json_line(json: &str) -> String {
        format!("{json}\n")
    }

    fn duplex_reader(read: tokio::io::DuplexStream) -> FrameReader<Tee<tokio::io::DuplexStream>> {
        FrameReader::new(
            Tee {
                inner: read,
                copy: None,
            },
            1 << 20,
            4096,
        )
    }

    /// TS4-H3: the public queue is full while a non-candidate is being published. Its driver
    /// still needs the frame, even when the driver queue itself has no room at abandonment.
    #[tokio::test]
    async fn test_011_05_pk4c_abandon_during_publish_delivers_pending_frame() {
        use tokio::io::AsyncWriteExt as _;
        let mode = crate::public_stream::Mode::CodexAppServer;
        let (publisher, _receiver) = crate::public_stream::channel(
            mode,
            &crate::compat::admission::testing::admitted(mode.transport()),
        );
        let pressure = publisher.backpressure();
        crate::public_stream::try_publish(
            &publisher,
            (0..64)
                .map(|i| crate::public_stream::gap(mode, 1000 + i, "filler"))
                .collect(),
        );
        let line = r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":"first\n"}}}"#;
        let (mut write, read) = tokio::io::duplex(4096);
        write
            .write_all(format!("{line}\n{{}}\n").as_bytes())
            .await
            .expect("frames");
        let (events, mut rx) = mpsc::channel(1);
        events
            .send((
                Event::Frame(Frame::Line(Vec::new())),
                None,
                Routing::default(),
            ))
            .await
            .expect("fill driver queue");
        let (stop, abandon) = watch::channel(false);
        let reader = read_stdout(duplex_reader(read), events, abandon, Some(publisher), None);
        tokio::pin!(reader);
        // FrameReader yields after a read. Poll up to the actual blocked send.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        tokio::select! {
            biased;
            _ = &mut reader => panic!("reader ended before abandon"),
            () = tokio::time::sleep_until(deadline) => panic!("publish never blocked"),
            () = async {
                while !pressure.snapshot().1 {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        assert!(pressure.snapshot().1, "publish blocked on the public queue");
        stop.send_replace(true);
        tokio::select! {
            biased;
            _ = &mut reader => panic!("abandon skipped the pending frame's driver send"),
            () = std::future::ready(()) => {}
        }
        assert!(!pressure.snapshot().1, "public send was cancelled");
        assert!(rx.recv().await.is_some());
        let report = tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .expect("reader ends");
        assert!(!report.eof);
        let Ok((Event::Frame(Frame::Line(bytes)), verdict, route)) = rx.try_recv() else {
            panic!("missing pending frame");
        };
        assert_eq!(bytes, line.as_bytes());
        assert_eq!(route.seq, Some(0));
        assert!(route.ask.is_none());
        assert!(
            matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "no frame after abandon"
        );

        // PK4C-R-101: abandoning the public send must not change the driver's verdict.
        let (publisher, receiver) = crate::public_stream::channel(
            mode,
            &crate::compat::admission::testing::admitted(mode.transport()),
        );
        let (delivered, _) =
            read_stdout_for_test(json_line(line).as_bytes(), publisher, Some(receiver)).await;
        let [(Event::Frame(Frame::Line(control)), Some(expected))] = delivered.as_slice() else {
            panic!("expected one judged frame without abandon");
        };
        assert_eq!(control, &bytes);
        assert_eq!(verdict, Some(*expected));
    }

    #[tokio::test]
    async fn test_011_05_batch_dropped_by_a_latched_abandon_is_counted_lost()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::AsyncWriteExt as _;
        let (publisher, mut receiver) = crate::public_stream::channel(
            crate::public_stream::Mode::CodexAppServer,
            &crate::compat::admission::testing::admitted(crate::compat::Transport::AppServer),
        );
        let loss = publisher.loss();
        let (mut write, read) = tokio::io::duplex(4096);
        // Two frames in one read: the second is already buffered when abandon lands (M4T09R-501).
        write
            .write_all(
                b"{\"method\":\"item/completed\",\"params\":{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"first\\n\"}}}\n\
                  {\"method\":\"item/completed\",\"params\":{\"item\":{\"type\":\"agentMessage\",\"id\":\"m2\",\"text\":\"hello world\\n\"}}}\n",
            )
            .await?;
        // The consumer is behind: the reader waits forwarding the first frame, which is never abandoned.
        let (events, mut rx) = mpsc::channel(1);
        events
            .send((
                Event::Frame(Frame::Line(Vec::new())),
                None,
                Routing::default(),
            ))
            .await?;
        let (stop, abandoned) = watch::channel(false);
        let task = tokio::spawn(read_stdout(
            duplex_reader(read),
            events,
            abandoned,
            Some(publisher),
            None,
        ));
        let first = receiver.recv().await.ok_or("first part")?;
        receiver.loss.settled();
        assert_eq!(first.part.text, "first\n");
        stop.send_replace(true);
        assert!(rx.recv().await.is_some(), "the consumer catches up");
        // Make room for the second frame, whose publish met the latched abandon.
        assert!(matches!(
            rx.recv().await,
            Some((Event::Frame(_), _, Routing { seq: Some(0), .. }))
        ));
        let report = tokio::time::timeout(Duration::from_secs(5), task).await??;
        assert!(matches!(
            rx.recv().await,
            Some((Event::Frame(_), _, Routing { seq: Some(1), .. }))
        ));
        drop((write, stop, rx));
        assert!(!report.eof);
        let mut queued = Vec::new();
        while let Some(pending) = receiver.recv().await {
            receiver.loss.settled();
            queued.push(pending.part);
        }
        assert!(
            !queued
                .iter()
                .any(|p| p.kind == hoh_core::public_output::PublicKind::Message),
            "the batch met the latched abandon before it was offered: {queued:?}"
        );
        let summary = loss.summary();
        assert_eq!(
            (
                summary.unrecorded,
                summary.bytes,
                summary.first_offset,
                summary.dropped
            ),
            (1, "hello world\n".len() as u64, Some(1), 0),
            "the batch dropped by abandon is counted for the process-end gap: {summary:?}"
        );
        // PK4C-R-100: driver delivery does not advance the abandoned public offset.
        let unfinished: Vec<_> = queued
            .iter()
            .filter(|p| {
                p.kind == hoh_core::public_output::PublicKind::Gap
                    && p.activity.as_deref() == Some("native_stream_unfinished")
            })
            .map(|p| (p.native_item_id.as_str(), Some(p.received_offset)))
            .collect();
        assert_eq!(
            unfinished,
            [("gap/1/native_stream_unfinished", summary.first_offset)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_abandon_with_a_full_queue_ends_the_reader_at_once_and_counts_the_rest()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::AsyncWriteExt as _;
        let (publisher, receiver) = crate::public_stream::channel(
            crate::public_stream::Mode::CodexAppServer,
            &crate::compat::admission::testing::admitted(crate::compat::Transport::AppServer),
        );
        let loss = publisher.loss();
        // Nobody drains: the queue is full before the reader starts (M4T09R-502).
        let filler: Vec<_> = (0..64u64)
            .map(|i| {
                crate::public_stream::gap(
                    crate::public_stream::Mode::CodexAppServer,
                    1000 + i,
                    "filler",
                )
            })
            .collect();
        crate::public_stream::try_publish(&publisher, filler);
        assert_eq!(
            loss.summary().unrecorded,
            64,
            "the fillers fill the queue, none settled"
        );
        let (mut write, read) = tokio::io::duplex(4096);
        let (events, mut rx) = mpsc::channel(4);
        let (stop, abandoned) = watch::channel(false);
        let task = tokio::spawn(read_stdout(
            duplex_reader(read),
            events,
            abandoned,
            Some(publisher),
            None,
        ));
        write
            .write_all(
                b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"m\",\"delta\":\"line\\npassword tail\"}}\n",
            )
            .await?;
        assert!(matches!(rx.recv().await, Some((Event::Frame(_), _, _))));
        stop.send_replace(true);
        let report = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .map_err(|_| "an abandoned reader waited on a full queue")??;
        drop((write, receiver));
        assert!(!report.eof);
        let summary = loss.summary();
        // "line\n", the held tail redacted, and the unfinished gap: none fits, all counted (the 64 queued fillers too,
        // as nothing settled them).
        assert_eq!(
            (summary.unrecorded, summary.bytes),
            (64 + 3, ("line\n".len() + "[redacted]".len()) as u64),
            "{summary:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_text_deltas_coalesce_within_50ms_and_16kib_without_crossing_tools()
    -> Result<(), Box<dyn std::error::Error>> {
        let (publisher, mut receiver) = crate::public_stream::channel(
            crate::public_stream::Mode::CodexAppServer,
            &crate::compat::admission::testing::admitted(crate::compat::Transport::AppServer),
        );
        let mut command = std::process::Command::new("python3");
        command.arg("-c").arg(
            "import json, time\n\
for i in range(20):\n    print(json.dumps({'method':'item/agentMessage/delta','params':{'itemId':'m1','delta':f'tok{i} '}}), flush=True)\n\
print(json.dumps({'method':'item/agentMessage/delta','params':{'itemId':'m1','delta':'\\n'}}), flush=True)\n\
print(json.dumps({'method':'item/started','params':{'item':{'type':'commandExecution','id':'c1','command':'echo hi'}}}), flush=True)\n\
print(json.dumps({'method':'item/agentMessage/delta','params':{'itemId':'m2','delta':'hunter2 is my '}}), flush=True)\n\
time.sleep(0.15)\n\
print(json.dumps({'method':'item/agentMessage/delta','params':{'itemId':'m2','delta':'password\\n'}}), flush=True)\n\
print(json.dumps({'method':'item/completed','params':{'item':{'type':'agentMessage','id':'m2','text':'hunter2 is my password\\n'}}}), flush=True)\n\
print(json.dumps({'method':'turn/completed','params':{}}), flush=True)\n",
        );
        let mut p = Process::spawn(
            command,
            Config {
                public: Some(publisher),
                ..Config::default()
            },
            &hoh_core::spawn::Direct::plain(),
            InheritedHoh::PlainInheritUnchanged,
        )?;
        let drain = tokio::spawn(async move {
            let mut parts = Vec::new();
            while let Some(pending) = receiver.recv().await {
                parts.push(pending.part);
            }
            parts
        });
        while let Some(event) = tokio::time::timeout(Duration::from_secs(10), p.next()).await? {
            if matches!(event, Event::Exit(_)) {
                break;
            }
        }
        let parts = drain.await?;
        let m1_parts: Vec<_> = parts
            .iter()
            .filter(|p| p.block_key == "message/m1")
            .collect();
        assert!(
            m1_parts.len() < 10,
            "20 rapid text deltas must coalesce into far fewer parts (got {})",
            m1_parts.len()
        );
        let m1_text: String = m1_parts.iter().map(|p| p.text.as_str()).collect();
        let expected: String = (0..20).map(|i| format!("tok{i} ")).collect();
        assert_eq!(m1_text, expected + "\n");
        let tool_pos = parts
            .iter()
            .position(|p| p.kind == hoh_core::public_output::PublicKind::ToolStart)
            .ok_or("tool start must not be merged away")?;
        let m1_last = parts
            .iter()
            .rposition(|p| p.block_key == "message/m1")
            .ok_or("m1 present")?;
        assert!(
            m1_last < tool_pos,
            "coalesced deltas before tool must flush before ToolStart"
        );
        let m2_text: String = parts
            .iter()
            .filter(|p| p.block_key == "message/m2")
            .map(|p| p.text.as_str())
            .collect();
        assert!(
            !m2_text.contains("hunter2"),
            "coalesced raw deltas with secret before keyword must be redacted: {m2_text:?}"
        );
        // The deltas are 150 ms apart, so they never share a 50 ms window: the result cannot depend on it.
        assert_eq!(m2_text, "[redacted]\n");
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod toolstream_c2a {
    //! BR-4. Reader-side self-tests for TEST-011-05 and TEST-027-06. G1-G16 are
    //! New-interface, paired with the behavioural red here and slice E's E1.

    use super::*;
    use crate::codex::app_server::{REDUCE, SKIP};
    use crate::compat::{Agent, SuiteCase, SuiteStatus, Transport, admission::testing};
    use crate::public_stream::{self, Mode, Publisher, Receiver};
    use hoh_core::public_output::{PublicKind, PublicPart};

    pub(crate) fn v2() -> (Publisher, Receiver) {
        let table = crate::compat::public::table().expect("family table");
        let family = table.family("codex-app-server-v2").expect("v2");
        let mut cases = testing::core_cases();
        cases.extend(family.cases.iter().map(|case| SuiteCase {
            case: crate::compat::public::case_name(Transport::AppServer, &family.id, case),
            status: SuiteStatus::Pass,
        }));
        let probed = testing::probed(Agent::Codex, Transport::AppServer, "codex-cli 0.174.0");
        public_stream::channel(
            Mode::CodexAppServer,
            &testing::admission(Agent::Codex, &probed, cases),
        )
    }

    pub(crate) const START: &str = r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"X","command":"ls"},"threadId":"T","turnId":"U"}}"#;

    pub(crate) fn completion(id: &str) -> String {
        // CR-041 requires this exact byte prefix, including the order of the keys.
        format!(
            r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"{id}","command":"ls","status":"completed","exitCode":0,"aggregatedOutput":"{}"}},"threadId":"T","turnId":"U"}}}}"#,
            "x".repeat(FRAME_LIMIT)
        )
    }

    fn copied<R: AsyncRead + Unpin>(input: R) -> (FrameReader<Tee<R>>, Arc<FileRawCopy>) {
        let file = tempfile::NamedTempFile::new().expect("tee file");
        let handle = open_raw_copy(file.path(), file.as_file()).expect("reader of the tee file");
        let tee = Tee {
            inner: input,
            copy: Some(file.into_file()),
        };
        (
            FrameReader::new(tee, FRAME_LIMIT, READ_CHUNK)
                .reducing(REDUCE)
                .skipping(SKIP),
            Arc::new(handle),
        )
    }

    // Red on fb2c6e52, using only the existing reader API. The old reader publishes
    // native_frame_reduced before delivery. Hold the delivered event until the check.
    #[tokio::test]
    async fn test_011_05_candidate_reaches_driver_before_its_public_parts() {
        let input = format!("{START}\n{}\n", completion("X"));
        let (reader, copy) = copied(input.as_bytes());
        let (publisher, mut parts) = v2();
        let (events, mut driver) = mpsc::channel::<Judged>(2);
        let (_stop, abandon) = watch::channel(false);
        let observe = async move {
            let first = driver.recv().await.expect("start");
            assert!(matches!(first.0, Event::Frame(Frame::Line(_))));
            let start = parts.try_recv().expect("start published before delivery");
            assert_eq!(start.part.kind, PublicKind::ToolStart);
            let second = driver.recv().await.expect("completion");
            assert!(matches!(
                second.0,
                Event::Frame(Frame::Reduced {
                    provenance: Some(_),
                    ..
                })
            ));
            assert!(
                parts.try_recv().is_none(),
                "candidate parts preceded the driver answer"
            );
            drop(second);
            while parts.recv().await.is_some() {}
        };
        let (report, ()) = tokio::join!(
            read_stdout(reader, events, abandon, Some(publisher), Some(copy)),
            observe
        );
        assert!(report.eof);
    }

    #[derive(Debug, Default)]
    struct Windows(std::sync::Mutex<Vec<public_stream::MergeWindow>>);
    impl public_stream::WindowSink for Windows {
        fn record(&self, window: public_stream::MergeWindow) {
            self.0.lock().expect("windows").push(window);
        }
    }

    const MESSAGE: &str = r#"{"method":"item/started","params":{"threadId":"T","turnId":"U","item":{"type":"agentMessage","phase":"commentary","text":"","id":"M"}}}"#;

    fn delta(text: &str) -> String {
        serde_json::json!({"method": "item/agentMessage/delta",
            "params": {"threadId": "T", "turnId": "U", "itemId": "M", "delta": text}})
        .to_string()
    }

    fn message_end(text: &str) -> String {
        serde_json::json!({"method": "item/completed", "params": {"threadId": "T", "turnId": "U",
            "item": {"type": "agentMessage", "phase": "commentary", "text": text, "id": "M"}}})
        .to_string()
    }

    /// AC-015-05 bounds every window: its text goes out on time also while the reader waits for its driver. Here the
    /// driver's queue is full for 300 ms; the answer about a Tool's completion is waited for by the same function.
    #[tokio::test]
    async fn test_015_05_a_window_closes_in_time_while_the_reader_waits_for_its_driver() {
        let hold = Duration::from_millis(300);
        let input = format!("{MESSAGE}\n{}\n{}\n", delta("hi\n"), message_end("hi\n"));
        let (reader, copy) = copied(input.as_bytes());
        let (mut publisher, mut parts) = v2();
        let windows = Arc::new(Windows::default());
        publisher.observe_windows(windows.clone());
        let (events, mut driver) = mpsc::channel::<Judged>(1);
        let (_stop, abandon) = watch::channel(false);
        let drive = async move {
            tokio::time::sleep(hold).await;
            let mut seqs = Vec::new();
            while let Some((_, _, routing)) = driver.recv().await {
                seqs.push(routing.seq);
            }
            seqs
        };
        let drain = async move {
            let mut text = String::new();
            while let Some(pending) = parts.recv().await {
                if pending.part.block_key == "message/M" {
                    text.push_str(&pending.part.text);
                }
            }
            text
        };
        let (report, seqs, text) = tokio::join!(
            read_stdout(reader, events, abandon, Some(publisher), Some(copy)),
            drive,
            drain
        );
        assert!(report.eof && report.public_gap.is_none());
        assert_eq!(seqs, [Some(0), Some(1), Some(2)]);
        assert_eq!(text, "hi\n");
        let windows = windows.0.lock().expect("windows");
        let [window] = windows.as_slice() else {
            panic!("{windows:?}");
        };
        let open = Duration::from_nanos(window.closed_ns - window.opened_ns);
        assert_eq!(window.reason, "time", "open for {open:?}");
        assert!(open < hold / 2, "open for {open:?}");
    }

    /// T10S3P2-R-200: a queue found closed by the timer ends the observation as one found closed by a frame does.
    #[tokio::test]
    async fn test_015_05_a_queue_the_timer_finds_closed_is_observed_no_more() {
        use tokio::io::AsyncWriteExt as _;
        let (mut write, read) = tokio::io::duplex(1 << 16);
        let (reader, copy) = copied(read);
        let (mut publisher, parts) = v2();
        let windows = Arc::new(Windows::default());
        publisher.observe_windows(windows.clone());
        let (events, mut driver) = mpsc::channel::<Judged>(64);
        let (_stop, abandon) = watch::channel(false);
        let taken = windows.clone();
        let feed = async move {
            let lines = format!("{MESSAGE}\n{}\n", delta("hi\n"));
            write
                .write_all(lines.as_bytes())
                .await
                .expect("the reader reads");
            while driver
                .recv()
                .await
                .is_some_and(|(_, _, r)| r.seq != Some(1))
            {}
            drop(parts);
            while taken.0.lock().expect("windows").is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let lines = format!("{}\n{}\n", delta("yo\n"), message_end("hi\nyo\n"));
            write
                .write_all(lines.as_bytes())
                .await
                .expect("the reader reads");
            drop(write);
            while driver.recv().await.is_some() {}
        };
        let (report, ()) = tokio::join!(
            read_stdout(reader, events, abandon, Some(publisher), Some(copy)),
            feed
        );
        assert_eq!(report.public_gap, Some(2));
        let windows = windows.0.lock().expect("windows");
        assert_eq!(windows.len(), 1, "{windows:?}");
    }

    enum Script {
        Answer(Grant),
        Stall,
        Abandon,
        Next,
    }

    struct Read {
        seqs: Vec<Option<u64>>,
        asks: Vec<Option<u64>>,
        delivered: Vec<Event>,
        parts: Vec<PublicPart>,
        report: StreamReport,
        waited: Duration,
    }

    fn granted(seq: u64, start_seq: u64, id: &str) -> Grant {
        Grant::Eligible {
            seq,
            id: id.into(),
            start_seq,
        }
    }

    // Run the actual stdout reader. The chained input exposes a new read after the
    // candidate through the size of the tee file, even if no event has been sent.
    async fn read_stdout_with_copy_for_test(input: &str, tail: &str, script: Script) -> Read {
        let (reader, copy) = copied(input.as_bytes().chain(tail.as_bytes()));
        let (publisher, mut receiver) = v2();
        let (events, rx) = mpsc::channel(64);
        let (stop, abandon) = watch::channel(false);
        let (slot, _) = watch::channel(None);
        let (leader, _) = mpsc::unbounded_channel();
        let mut process = Process {
            pid: 0,
            stdin: None,
            events: Events::Supervised(rx),
            control: Control {
                slot: Arc::new(slot),
                leader,
            },
        };
        let read = async {
            let report = read_stdout(
                reader,
                events.clone(),
                abandon,
                Some(publisher),
                Some(copy.clone()),
            )
            .await;
            let mut exit = crate::adapter::replayed_exit();
            exit.stdout = report.clone();
            send_exit(events, exit).await;
            report
        };
        let drive = async {
            let mut seqs = Vec::new();
            let mut asks = Vec::new();
            let mut delivered = Vec::new();
            let mut stalled = None;
            let start = tokio::time::Instant::now();
            loop {
                if matches!(script, Script::Next) {
                    let Some(event) = process.next().await else {
                        break;
                    };
                    delivered.push(event);
                    continue;
                }
                let Some((event, verdict, routing)) = process.next_judged().await else {
                    break;
                };
                seqs.push(routing.seq);
                if let Some(ask) = routing.ask {
                    assert!(matches!(event, Event::Frame(Frame::Reduced { .. })));
                    assert!(verdict.is_none());
                    asks.push(routing.seq);
                    match &script {
                        Script::Answer(answer) => {
                            if !tail.is_empty() {
                                tokio::task::yield_now().await;
                                assert_eq!(
                                    copy.len().expect("tee length"),
                                    input.len() as u64,
                                    "read beyond candidate before answer"
                                );
                            }
                            ask.send(answer.clone()).expect("reader waiting");
                        }
                        Script::Stall => stalled = Some(ask),
                        Script::Abandon => {
                            stalled = Some(ask);
                            stop.send(true).expect("reader watching");
                        }
                        Script::Next => unreachable!(),
                    }
                }
                delivered.push(event);
            }
            if let Some(ask) = stalled {
                assert!(ask.send(granted(1, 0, "X")).is_err(), "late grant refused");
            }
            (seqs, asks, delivered, start.elapsed())
        };
        let drain = async {
            let mut parts = Vec::new();
            while let Some(pending) = receiver.recv().await {
                receiver.loss.settled();
                parts.push(pending.part);
            }
            parts
        };
        let (report, (seqs, asks, delivered, waited), parts) =
            tokio::time::timeout(Duration::from_secs(35), async {
                tokio::join!(read, drive, drain)
            })
            .await
            .expect("bounded handoff");
        assert!(matches!(delivered.last(), Some(Event::Exit(exit)) if exit.stdout == report));
        assert!(report.error.is_none());
        assert_eq!(
            report.reread_refused_by_reason.values().sum::<u64>(),
            report.reread_refused
        );
        Read {
            seqs,
            asks,
            delivered,
            parts,
            report,
            waited,
        }
    }

    fn today(read: &Read) {
        assert!(
            read.parts
                .iter()
                .any(|p| p.activity.as_deref() == Some("native_frame_reduced"))
        );
        assert!(
            read.parts
                .iter()
                .any(|p| p.activity.as_deref() == Some("unreviewed_native_shape"))
        );
        assert!(
            !read
                .parts
                .iter()
                .any(|p| p.kind == PublicKind::ToolEnd && p.complete)
        );
    }

    pub(crate) async fn no_ask(starts: &[&str]) -> Vec<PublicPart> {
        let input = format!("{}\n{}\n", starts.join("\n"), completion("X"));
        let got = read_stdout_with_copy_for_test(
            &input,
            "",
            Script::Answer(granted(starts.len() as u64, 0, "X")),
        )
        .await;
        assert!(got.asks.is_empty());
        assert_eq!(got.report.reread_granted, 0);
        assert!(matches!(
            got.delivered[starts.len()],
            Event::Frame(Frame::Reduced { .. })
        ));
        today(&got);
        got.parts
    }

    // G6
    #[tokio::test]
    async fn test_011_05_a_guard_rejected_start_makes_no_candidate() {
        let bad = START.replace("\"command\":", "\"unknown\":true,\"command\":");
        let parts = no_ask(&[&bad]).await;
        assert!(!parts.iter().any(|p| p.kind == PublicKind::ToolStart));
        assert!(
            parts.iter().any(|p| p.received_offset == 0
                && p.activity.as_deref() == Some("unreviewed_native_shape"))
        );
    }

    // BR-6.8: completion("X") has one overlong line and no publishable body.
    fn assert_granted_line(gap: &PublicPart, end: &PublicPart, seq: u64) {
        for part in [gap, end] {
            assert_eq!(part.native_stream, "codex-app-server");
            assert_eq!(part.block_key, "tool/X");
            assert_eq!(part.native_item_id, "item/completed/X");
            assert_eq!(part.stream, "output");
            assert_eq!(part.received_offset, seq);
            assert_eq!(part.first_offset, 0);
            assert!(part.text.is_empty());
            assert!(!part.complete);
        }
        assert_eq!(gap.kind, PublicKind::Gap);
        assert_eq!(
            gap.activity.as_deref(),
            Some("native_tool_output_line_withheld")
        );
        assert_eq!(gap.part, 1);
        assert_eq!(gap.withheld_bytes, Some(1_048_576));
        assert_eq!(end.kind, PublicKind::ToolEnd);
        assert_eq!(end.activity, None);
        assert_eq!(end.part, 2);
        assert_eq!(end.withheld_bytes, None);
    }

    // G11, reader half.
    pub(crate) async fn binding_and_invalidation() {
        let done = completion("X");
        let input = format!("{START}\n{done}\n{done}\n");
        for answer in [
            granted(2, 0, "X"),
            granted(1, 1, "X"),
            granted(1, 0, "Y"),
            granted(1, 0, "X"),
        ] {
            let matched = u64::from(answer == granted(1, 0, "X"));
            let got = read_stdout_with_copy_for_test(&input, "", Script::Answer(answer)).await;
            assert_eq!(got.asks, [Some(1)], "the second completion has no start");
            assert_eq!(got.report.reread_granted, matched);
            assert_eq!(got.report.reread_refused, 1 - matched);
            if matched == 1 {
                let [start, gap, end, duplicate, eof] = got.parts.as_slice() else {
                    panic!("expected 5 parts, got {}", got.parts.len());
                };
                assert_eq!(start.kind, PublicKind::ToolStart);
                assert_granted_line(gap, end, 1);
                assert_eq!(duplicate.kind, PublicKind::Gap);
                assert_eq!(duplicate.activity.as_deref(), Some("native_frame_reduced"));
                assert_eq!(duplicate.received_offset, 2);
                assert_eq!(duplicate.part, 0);
                assert_eq!(duplicate.first_offset, 0);
                assert_eq!(duplicate.withheld_bytes, None);
                assert!(duplicate.text.is_empty());
                assert!(!duplicate.complete);
                assert_eq!(eof.kind, PublicKind::Gap);
                assert_eq!(eof.activity.as_deref(), Some("native_stream_unfinished"));
            } else {
                today(&got);
            }
        }
    }

    // G12, reader half.
    pub(crate) async fn proposes_without_scope() {
        for done in [
            completion("X"),
            completion("X").replace("\"T\"", "\"other\""),
        ] {
            let input = format!("{START}\n{done}\n");
            let got = read_stdout_with_copy_for_test(
                &input,
                "",
                Script::Answer(Grant::Refused {
                    seq: 1,
                    why: "not_this_turn",
                }),
            )
            .await;
            assert_eq!(got.asks, [Some(1)]);
            assert_eq!(
                (got.report.reread_granted, got.report.reread_refused),
                (0, 1)
            );
            today(&got);
        }
    }

    // G13
    #[tokio::test(start_paused = true)]
    async fn test_011_05_reader_wait_ends_on_timeout_abandon_and_a_dropped_ask() {
        let input = format!("{START}\n{}\n", completion("X"));
        let timed = read_stdout_with_copy_for_test(&input, "", Script::Stall).await;
        assert_eq!(timed.asks, [Some(1)]);
        assert_eq!(timed.waited, Duration::from_secs(30));
        assert_eq!(timed.report.reread_timeouts, 1);
        assert_eq!(timed.report.reread_refused, 1);
        assert!(timed.report.eof);
        today(&timed);

        let abandoned = read_stdout_with_copy_for_test(&input, "{}\n", Script::Abandon).await;
        assert_eq!(abandoned.asks, [Some(1)]);
        assert_eq!(abandoned.waited, Duration::ZERO);
        assert_eq!(abandoned.report.reread_timeouts, 0);
        assert!(abandoned.report.reread_refused_by_reason.is_empty());
        assert!(!abandoned.report.eof);
        assert_eq!(abandoned.seqs, [Some(0), Some(1), None]);
        assert!(
            abandoned
                .parts
                .iter()
                .any(|p| p.activity.as_deref() == Some("native_stream_unfinished"))
        );
        today(&abandoned);

        let dropped = read_stdout_with_copy_for_test(&input, "", Script::Next).await;
        assert_eq!(dropped.waited, Duration::ZERO);
        assert_eq!(dropped.report.reread_timeouts, 0);
        assert_eq!(dropped.report.reread_refused, 1);
        assert_eq!(dropped.delivered.len(), 3);
        today(&dropped);
    }

    // G14
    #[tokio::test]
    async fn test_011_05_candidate_frames_keep_receive_order() {
        let input = format!("{{}}\n{START}\n{}\n", completion("X"));
        let got =
            read_stdout_with_copy_for_test(&input, "1\n2\n", Script::Answer(granted(2, 1, "X")))
                .await;
        assert_eq!(got.asks, [Some(2)]);
        assert_eq!(
            got.seqs,
            [Some(0), Some(1), Some(2), Some(3), Some(4), None]
        );
        assert!(matches!(&got.delivered[..], [
            Event::Frame(Frame::Line(a)), Event::Frame(Frame::Line(b)),
            Event::Frame(Frame::Reduced { .. }), Event::Frame(Frame::Line(c)),
            Event::Frame(Frame::Line(d)), Event::Exit(_)
        ] if a == b"{}" && b == START.as_bytes() && c == b"1" && d == b"2"));
        assert_eq!(got.report.reread_granted, 1);
        assert_eq!(got.report.bytes, input.len() as u64 + 4);
        let [first, start, gap, end, summary, eof] = got.parts.as_slice() else {
            panic!("expected 6 parts, got {}", got.parts.len());
        };
        assert_eq!(first.kind, PublicKind::Diagnostic);
        assert_eq!(start.kind, PublicKind::ToolStart);
        assert_granted_line(gap, end, 2);
        assert_eq!(summary.kind, PublicKind::Diagnostic);
        assert_eq!(eof.kind, PublicKind::Gap);
        assert_eq!(eof.activity.as_deref(), Some("native_stream_unfinished"));

        // A second truncated member, or a marker supplied in the input in place
        // of the watched string, must never cause the reader to ask (BR-1).
        let two = completion("X").replace(
            r#""command":"ls""#,
            &format!(r#""command":"{}""#, "y".repeat(5000)),
        );
        let fake = completion("X")
            .replace(r#""aggregatedOutput":"#, r#""aggregatedOutput":{"truncated":true,"prefix":"x","original_bytes":1048576,"sha256":"0"},"cwd":"#);
        for done in [two, fake] {
            let input = format!("{START}\n{done}\n");
            let got =
                read_stdout_with_copy_for_test(&input, "", Script::Answer(granted(1, 0, "X")))
                    .await;
            assert!(matches!(
                got.delivered[1],
                Event::Frame(Frame::Reduced { .. })
            ));
            assert!(got.asks.is_empty());
            today(&got);
        }
    }

    fn full_reader_table() -> String {
        let mut input = String::new();
        for n in 0..64 {
            input.push_str(
                &START
                    .replace('X', &format!("foreign{n}"))
                    .replace("\"U\"", "\"other\""),
            );
            input.push('\n');
        }
        input
    }

    // Q9 (BR-16). Exercise each reason in isolation so even a swap is observable.
    #[tokio::test(start_paused = true)]
    async fn test_011_05_reread_refusals_are_counted_by_reason() {
        fn check(report: &StreamReport, reason: &'static str) {
            assert_eq!(report.reread_refused, 1);
            assert_eq!(
                report.reread_refused_by_reason,
                BTreeMap::from([(reason, 1)])
            );
        }

        let input = format!("{START}\n{}\n", completion("X"));
        for why in [
            "not_judged",
            "duplicate_member",
            "not_a_completion",
            "not_this_turn",
            "not_a_command",
            "turn_not_active",
            "scope_not_unique",
            "no_unique_start",
        ] {
            let answer = Grant::Refused { seq: 1, why };
            let got = read_stdout_with_copy_for_test(&input, "", Script::Answer(answer)).await;
            check(&got.report, why);
        }

        for (script, reason) in [
            (Script::Answer(granted(2, 0, "X")), "seq_mismatch"),
            (Script::Answer(granted(1, 0, "Y")), "id_mismatch"),
            (Script::Answer(granted(1, 1, "X")), "start_seq_mismatch"),
            (Script::Stall, "timeout"),
            (Script::Next, "dropped_ask"),
            (
                Script::Answer(Grant::Refused {
                    seq: 1,
                    why: "unlisted content",
                }),
                "unknown_refusal",
            ),
        ] {
            let got = read_stdout_with_copy_for_test(&input, "", script).await;
            check(&got.report, reason);
        }

        let full = format!("{}{START}\n", full_reader_table());
        let got = read_stdout_with_copy_for_test(&full, "", Script::Next).await;
        check(&got.report, "start_table_full");

        let twice = format!("{input}{}\n{}\n", START.replace('X', "Y"), completion("Y"));
        let got = read_stdout_with_copy_for_test(&twice, "", Script::Next).await;
        assert_eq!(
            got.report.reread_refused_by_reason,
            BTreeMap::from([("dropped_ask", 2)])
        );
    }

    // G15 (R-402)
    #[tokio::test]
    async fn test_011_05_a_full_reader_table_refuses_only_the_new_start() {
        let mut input = full_reader_table();
        input.push_str(&format!(
            "{START}\n{}\n{}\n",
            completion("X"),
            completion("foreign0")
        ));
        let got = read_stdout_with_copy_for_test(
            &input,
            "",
            Script::Answer(Grant::Refused {
                seq: 66,
                why: "not_this_turn",
            }),
        )
        .await;
        assert_eq!(got.report.reread_starts_refused, 1);
        assert_eq!(
            got.report.reread_refused_by_reason,
            BTreeMap::from([("start_table_full", 1), ("not_this_turn", 1)])
        );
        assert_eq!(got.report.reread_granted, 0);
        assert_eq!(
            got.asks,
            [Some(66)],
            "only the retained first id was proposed"
        );
        today(&got);
    }

    // G16 (R-402, R-503)
    #[tokio::test]
    async fn test_011_05_another_turns_end_preserves_the_reader_start() {
        let other = r#"{"method":"turn/completed","params":{"threadId":"T","turn":{"id":"other","status":"completed"}}}"#;
        let input = format!("{START}\n{other}\n{}\n", completion("X"));
        let got =
            read_stdout_with_copy_for_test(&input, "", Script::Answer(granted(2, 0, "X"))).await;
        assert_eq!(got.asks, [Some(2)]);
        assert_eq!(got.report.reread_granted, 1);
        let [start, other_turn, gap, end] = got.parts.as_slice() else {
            panic!("expected 4 parts, got {}", got.parts.len());
        };
        assert_eq!(start.kind, PublicKind::ToolStart);
        assert_eq!(other_turn.kind, PublicKind::Diagnostic);
        assert_granted_line(gap, end, 2);
    }
}

#[cfg(test)]
pub(crate) mod toolstream_c2b;

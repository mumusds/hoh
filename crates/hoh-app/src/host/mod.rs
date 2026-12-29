//! The Engine host of one project (REQ-022, REQ-036, REQ-041, REQ-062; docs/adr/ADR-016.md).
//!
//! Start, in order: the database location is checked read-only; `.hoh/` is made with its `.gitignore` holding `*`
//! when it has none (docs/adr/ADR-027.md decision 3); the project lock (a `flock` on the `.hoh` directory,
//! the holder's pid in `.hoh/host.lock`) is taken; the store is opened (the location checked again, the WAL self-test,
//! settings, migrations) and the lock handed to its writer; the host epoch moves on after an integrity check; the
//! readers are checked; only then are the loopback port and the Unix socket `.hoh/host.sock` bound and
//! `.hoh/host.json` written.
//! Any failure before that ends the start with nothing served, and no database file is made when the location or the
//! WAL self-test refuses.

pub mod agents;
pub mod arenas;
mod artifact_search;
mod artifacts;
pub(crate) mod begun;
mod cgroup;
mod completion;
mod discovery;
mod drafting;
mod get_run_port;
mod object_gc;
pub mod requests;
mod verifying;
#[cfg(test)]
pub(crate) use completion::inputs as completion_inputs;
pub(crate) mod control;
mod http;
mod index_worker;
mod input_transport;
mod inputs;
pub mod log;
mod origin;
mod processes;
pub mod product;
mod public_stream;
mod query;
mod reaper;
mod reconcile;
mod runner;
pub(crate) mod spec;
mod suites;
// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the source guards' one classifier of test code, the
// same bytes as hoh-core's `src/source_tree.rs`.
#[cfg(test)]
mod source_tree;
#[cfg(test)]
mod tests;
mod watchdog;
pub use http::{SseMetrics, command_event_payload, start_run_details};
pub use input_transport::prompt_line as input_prompt_line;
pub use processes::ATTEMPT_ENV;
#[cfg(debug_assertions)]
pub use processes::ToolScan;
pub use query::cursor_expired_body;
pub use reconcile::ReconcileSettings;
pub use runner::{Executor, Gate, Outcome, Refusal, RunnerConfig, RunnerPoint, Started, Work};
pub use watchdog::Watchdog;

pub use crate::layout::{UNSCOPED_ENV, UNSUPERVISED_ENV};

use hoh_core::persistence::{self, Options, PersistError, Reader, Store, location};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How the writer queue and the readers are sized (REQ-018 `writer_queue_capacity`, REQ-062).
const WRITER_QUEUE: usize = 256;
const READERS: usize = 4;
/// Unix socket paths longer than this do not fit `sockaddr_un`.
const SOCKET_PATH_MAX: usize = 107;

/// What a host serves and how.
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// The project directory; the host's files are in its `.hoh/`.
    pub project: PathBuf,
    /// The loopback port; 0 takes a free one (written to `host.json`).
    pub port: u16,
    /// The store's settings (writer queue, busy timeout, WAL probe, fault seams).
    pub store: Options,
    /// The mount table to check the location against; `None` reads `/proc/self/mountinfo`. Set only by tests.
    #[doc(hidden)]
    pub mountinfo: Option<String>,
    /// Fault injection points; the product's [`NoHostFaults`] does nothing (CR-006).
    pub hooks: Arc<dyn HostHooks>,
    /// How the reconcile at the start stops old processes and looks for effects (ADR-019 decision 5).
    pub reconcile: ReconcileSettings,
    /// The runner, where dispatched work runs; `None` (the product until agents are bound to roles, M2-T07): no
    /// runner, nothing is dispatched by the host (ADR-019 decision 8).
    pub runner: Option<RunnerConfig>,
    /// The time leases are renewed, expired and granted and retries come due at: in the product the system time at
    /// the start moved on monotonically, its wall clock for absolute deadlines (ADR-020 decision 4); tests pass their
    /// own (CR-006 F2).
    pub clock: HostClock,
    /// The seed of the retries' jitter (REQ-042, ADR-020 decision 2): `None` in the product, drawn from the system at
    /// the start; tests fix it so their delays replay.
    pub jitter_seed: Option<u64>,
    /// The cancel ladder's graces (REQ-043 decision 1: the native cancel's and SIGTERM's are
    /// `execution.cancel_native_grace_seconds` and `cancel_term_grace_seconds`, M2T07R-254).
    pub cancel: hoh_core::cancel::Graces,
    /// The effective configuration at the start (docs/adr/ADR-022.md decisions 1 and 6): its process settings are
    /// this host's ([`HostConfig::product`]); a new run reads the file again for its team, budget and scheduler.
    pub config: hoh_core::config::Config,
    /// How long [`Host::shutdown`] waits for what the host started to end after aborting what it can (docs/adr/
    /// ADR-031.md, implementation review round 4, correction 4): past it the stop says so and is not clean.
    pub stop_bound: std::time::Duration,
    /// The inactivity watchdog of the attempts its runner runs (docs/adr/ADR-022.md decision 19): a host constant,
    /// not a configuration key; tests shorten it.
    pub watchdog: Watchdog,
    /// The product host's startup choice for merge-window diagnostics.
    pub log_merge_windows: bool,
    /// When the backfill may write its first `ui.backfill.*` line (docs/adr/ADR-042.md decision 3): [`run_ready`] sets it
    /// and opens it once its ready callback has run, so the lines go to where that callback moved stderr (host.log);
    /// `None`, a host [`Host::start`] alone started, writes them at once.
    #[doc(hidden)]
    pub backfill_after: Option<tokio::sync::watch::Receiver<bool>>,
    /// Whether the host makes itself a subreaper and reaps the orphans it adopts (DC-FLAKE35, docs/adr/ADR-021.md
    /// decision 8d): false from every constructor; only the product's `main` sets it, the one path the product takes.
    /// An in-process host (a test's) never is one: its process's own children are started outside the spawn ledger.
    pub subreaper: bool,
}

/// The stop's bound unless another is configured: what is left to wait for is bounded work (file system, git with its
/// limit, a check's cancel ladder of 5 s and 5 s, store commits).
pub const STOP_BOUND: std::time::Duration = std::time::Duration::from_secs(30);

/// The host's TCP port unless another is configured (docs/11-deployment.md: `ssh -L 8787`).
pub const DEFAULT_PORT: u16 = 8787;

/// The host's clock (a port, [`hoh_core::delivery::Clock`]).
#[derive(Clone)]
pub struct HostClock(pub Arc<dyn hoh_core::delivery::Clock>);

impl std::fmt::Debug for HostClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostClock")
    }
}

impl HostConfig {
    /// The product's settings for `project`.
    pub fn new(project: &Path) -> HostConfig {
        HostConfig {
            project: project.to_path_buf(),
            port: DEFAULT_PORT,
            store: Options {
                queue: WRITER_QUEUE,
                ..Options::new(hoh_core::spawn::Direct::shared())
            },
            mountinfo: None,
            hooks: Arc::new(NoHostFaults),
            reconcile: ReconcileSettings::default(),
            runner: None,
            clock: HostClock(Arc::new(hoh_core::delivery::MonotonicClock::new())),
            jitter_seed: None,
            cancel: hoh_core::cancel::GRACES,
            config: hoh_core::config::Config::default(),
            stop_bound: STOP_BOUND,
            watchdog: Watchdog::default(),
            log_merge_windows: false,
            backfill_after: None,
            subreaper: false,
        }
    }

    /// The product's host for `project` with its effective configuration `config` (docs/adr/ADR-022.md decision 17):
    /// its runner runs the roles' agents with the product executor, found on `path` and started through the gate
    /// `gate` (`hoh` itself); the configuration's process settings apply (the writer queue, the cancel graces, the
    /// reader slots, the port).
    pub fn product(
        project: &Path,
        config: hoh_core::config::Config,
        gate: std::path::PathBuf,
        path: std::ffi::OsString,
    ) -> HostConfig {
        HostConfig::product_with(
            project,
            config,
            gate,
            Arc::new(agents::Registry::new(path)),
            hoh_core::prompt_files::global_root(),
        )
    }

    /// The product's host as [`HostConfig::product`], its agents those of `registry` (tests give one whose pi settings
    /// are their own, M2T17R-59). `global_root` is explicit for embedded hosts and tests; None disables it.
    #[doc(hidden)]
    pub fn product_with(
        project: &Path,
        config: hoh_core::config::Config,
        gate: std::path::PathBuf,
        registry: Arc<agents::Registry>,
        global_root: Option<std::path::PathBuf>,
    ) -> HostConfig {
        let mut host = HostConfig::new(project);
        let execution = &config.execution;
        let graces = (
            std::time::Duration::from_secs(u64::from(execution.cancel_native_grace_seconds)),
            std::time::Duration::from_secs(u64::from(execution.cancel_term_grace_seconds)),
        );
        host.port = config.web.port;
        host.store.queue =
            usize::try_from(config.persistence.writer_queue_capacity).unwrap_or(WRITER_QUEUE);
        host.store.min_free_bytes = config.observability.min_free_bytes;
        host.reconcile.native_grace = graces.0;
        host.reconcile.term_grace = graces.1;
        host.cancel = hoh_core::cancel::Graces {
            native: graces.0,
            term: graces.1,
            ..hoh_core::cancel::GRACES
        };
        let resources = (*host.store.resource_bundle).clone();
        host.log_merge_windows =
            log::Windows::enabled(std::env::var_os("HOH_LOG_MERGE_WINDOWS").as_deref());
        let mut executor =
            product::ProductExecutor::new(registry, project.to_path_buf(), gate, graces)
                .with_global_root(global_root)
                .with_resources(resources)
                .with_min_free_bytes(config.observability.min_free_bytes);
        executor.log_merge_windows = host.log_merge_windows;
        host.runner = Some(RunnerConfig {
            executor: Arc::new(executor),
            context: hoh_core::decision::Context {
                reader_slots: Some(execution.reader_slots),
                // The supervisor's own slot, or a reader slot (docs/adr/ADR-025.md decision 3).
                reserve_supervisor_slot: Some(execution.reserve_supervisor_slot),
                commander_dir: commander_base(),
                ..hoh_core::decision::Context::default()
            },
        });
        host.config = config;
        host
    }
}

/// Where Commander sessions get their own working directories (docs/adr/ADR-025.md decision 3): the user's state
/// directory (`$XDG_STATE_HOME`, else `~/.local/state`), `hoh/commander`, outside every project; none without either.
fn commander_base() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|home| home.join(".local/state"))
        })?;
    Some(state.join("hoh/commander"))
}

/// What one look of an attempt's inactivity watchdog read ([`HostHooks::watchdog_look`]).
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy)]
pub struct WatchdogLook {
    pub at: std::time::Instant,
    /// The size of its output (`None`: cannot tell).
    pub bytes: Option<u64>,
    /// How long local storage has blocked its public channel in all, and whether it does now.
    pub blocked: (std::time::Duration, bool),
    /// Whether a tool process was found (`None` inside: cannot tell); `None` when the look did not ask.
    pub tool: Option<Option<bool>>,
    /// What the scan of the processes behind that answer met.
    pub scan: Option<ToolScan>,
}

/// The host's fault injection points (REQ-036, CR-006, approved by the project owner): the product's
/// implementation, [`NoHostFaults`], does nothing; implementations that make faults are test code, passed in process
/// through [`HostConfig::hooks`].
pub trait HostHooks: Send + Sync + std::fmt::Debug {
    /// Before an attempt's public drain receives anything. Tests can hold only that drain while the native
    /// process and its end transaction continue; the product does not install a gate.
    fn public_drain_gate(&self, _attempt_id: &str) -> Option<Arc<tokio::sync::Notify>> {
        None
    }

    /// The queue account of an attempt's public channel and the record of its blocks, before its drain receives
    /// anything (AC-011-05: a test's implementation reads the queue's peaks and each block's instants from them).
    #[cfg(debug_assertions)]
    fn public_queue(
        &self,
        _attempt_id: &str,
        _loss: &hoh_agents::public_stream::Loss,
        _pressure: &hoh_agents::public_stream::Backpressure,
    ) {
    }

    /// A look of an attempt's inactivity watchdog, after it judged and before what it found is recorded (AC-011-05: a
    /// test's implementation works out from the looks which one could first find the quiet time over).
    #[cfg(debug_assertions)]
    fn watchdog_look(&self, _attempt_id: &str, _look: &WatchdogLook) {}

    /// After a command committed, before its response is sent (AC-041-04: a test's implementation drops the
    /// connection here).
    fn after_commit(&self) {}

    /// A scheduled object collection finished (CR-006 test observation only).
    fn object_gc_finished(&self) {}

    /// Read-only drafting discovery finished; T07 supplies the full baseline and leave guard at this seam.
    fn draft_discovered(&self, _project: &Path, _run: &str) -> Result<(), String> {
        Ok(())
    }

    /// Input consumed durably, before its outbox ACK (CR-006 recovery barrier).
    fn input_delivered(&self, _message_id: &str) {}

    /// At `point` of the runner (AC-041-01: a test's implementation ends the process here): the tick's own points
    /// (AfterStaffing), and every point of an attempt through [`HostHooks::runner_of`]'s default.
    fn runner(&self, _point: RunnerPoint) {}

    /// At `point` of attempt `attempt_id`, one of the points of an attempt the runner runs (BeforeSend, AfterSend,
    /// AfterAck, AfterSpawn, Settling, AfterEffectStarted, AfterEffectObserved, AfterEffectCommitted, RetryingBusy):
    /// [`HostHooks::runner`], unless a test's implementation selects the attempt (a fault at one attempt's point,
    /// whatever other attempt reaches the point first, such as the Commander's turn a run's adoption of its
    /// specification wakes, docs/adr/ADR-031.md decision 1).
    fn runner_of(&self, point: RunnerPoint, _attempt_id: &str) {
        self.runner(point);
    }

    /// Just after the host announced itself (host.json written), before it returns from its start.
    fn announced(&self) {}

    /// A compat suite's run on `agent` ended and its result is not yet published, on the suite's own thread
    /// (docs/adr/ADR-030.md decision 10): a test's implementation holds the suite open here.
    fn suite_ran(&self, _agent: &str) {}

    /// Between reading the team's revision and submitting the configuration file's revision over it (a test's
    /// implementation moves the team on here, M2T07R-454).
    fn before_file_revision(&self) {}

    /// In a writer attempt's completion on its blocking thread, before its outcome (its freeze) is decided (a test's
    /// implementation holds the step here while the host stops).
    fn completing(&self, _attempt_id: &str) {}

    /// After a writer's completion call returned, including an error (CR-006 test observation boundary).
    fn writer_completion_returned(&self, _attempt_id: &str) {}

    /// Attempt `attempt_id`'s turn failed BLOCKED_AUTH and the registry has judged it (latched or not), before the
    /// attempt's end is committed (FLK-09: a test's hook holds here while the runner's ticks go on).
    fn turn_auth_latched(&self, _attempt_id: &str) {}

    /// The native attempt record the host built for specification review attempt `attempt_id`, before it is kept and
    /// taken in (REQ-031 behaviour 4): what is kept instead (none: no record). A test's implementation replaces it,
    /// so a tampered record goes through the one intake entry (AC-031-04).
    fn spec_review_native(
        &self,
        _attempt_id: &str,
        native: serde_json::Value,
    ) -> Option<serde_json::Value> {
        Some(native)
    }

    /// In the commit of a candidate's pending check records before a verifier's check runs (check::reconcile's own
    /// task), on a blocking thread before it reads them (a test's implementation holds it here while the host stops).
    fn reconciling(&self, _candidate_id: &str) {}

    /// Where the runner lists processes for the termination proof of an attempt whose agent ended, instead of `/proc`
    /// (a test's tree makes the proof fail, M2T06R-251).
    fn proc_root(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Whether the host may use a delegated cgroup it is in (a test of the /proc mode says no, so it does not change
    /// mode with the cgroup it happens to run in, M2T06R-452).
    fn cgroups_allowed(&self) -> bool {
        true
    }

    /// Before the blocking read of specification sources for `ApproveSpec` or `ProposeSpecChange` (M3LE-02). A test
    /// returns true so that read panics and the join fails; the product returns false and the read runs.
    fn fail_spec_source_read(&self) -> bool {
        false
    }
}

/// The product's host hooks: none.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHostFaults;

impl HostHooks for NoHostFaults {}

/// Why a host did not start, and the exit code for it.
#[derive(Debug)]
pub struct StartError {
    pub exit_code: u8,
    pub message: String,
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StartError {}

impl StartError {
    /// The location or the database refuses (DB_ON_NETWORK_FS, DB_WAL_UNSUPPORTED, settings, schema): 78, the
    /// environment is not usable as configured.
    fn store(e: PersistError) -> StartError {
        let exit_code = match e {
            PersistError::OnNetworkFs { .. }
            | PersistError::WalUnsupported { .. }
            | PersistError::NotWritable { .. }
            | PersistError::Pragma { .. }
            | PersistError::SchemaTooNew { .. } => 78,
            _ => 1,
        };
        StartError {
            exit_code,
            message: e.to_string(),
        }
    }

    fn other(message: impl Into<String>) -> StartError {
        StartError {
            exit_code: 1,
            message: message.into(),
        }
    }
}

/// A running host.
pub struct Host {
    pub project_id: String,
    pub host_epoch: i64,
    pub port: u16,
    pub socket: PathBuf,
    pub token: String,
    shared: Arc<http::Shared>,
    /// What the host started and still runs (super::begun), keeping `shared` (the store, the lock) while it does.
    begun: Arc<begun::Begun>,
    stop: tokio::sync::watch::Sender<bool>,
    served: Vec<tokio::task::JoinHandle<()>>,
    /// host.json and the socket, removed at the stop or when the Host is dropped.
    host_files: HostFiles,
    /// How long the stop waits for what the host started (HostConfig::stop_bound).
    stop_bound: std::time::Duration,
    /// The product host's reaper (super::reaper), stopped after what the host started.
    reaper: Option<reaper::Reaper>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("project_id", &self.project_id)
            .field("host_epoch", &self.host_epoch)
            .field("port", &self.port)
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}

/// The connection settings a host checked at start, for diagnostics (REQ-062).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostics {
    pub writer: persistence::Pragmas,
    pub readers: Vec<persistence::Pragmas>,
    /// Every reader refused a write.
    pub readers_read_only: bool,
}

impl Host {
    /// Start the host of `config.project` (see the module text for the order).
    pub async fn start(config: HostConfig) -> Result<Host, StartError> {
        // The product host is a subreaper before it starts anything (the store's WAL probe included), or records why
        // not; then who it is, as the launcher of its attempts (DC-FLAKE35, docs/adr/ADR-021.md decision 8d).
        let reaper = if config.subreaper {
            reaper::start(reaper::TICK)
                .map_err(|why| {
                    use std::io::Write as _;
                    let _ = writeln!(
                        std::io::stderr(),
                        "hoh host: it does not reap the orphans it would adopt: {why}"
                    );
                })
                .ok()
        } else {
            None
        };
        let me = processes::Me::now(reaper.is_some());
        let files = config.project.join(".hoh");
        let mountinfo = match &config.mountinfo {
            Some(text) => text.clone(),
            None => std::fs::read_to_string("/proc/self/mountinfo")
                .map_err(|e| StartError::other(format!("cannot read /proc/self/mountinfo: {e}")))?,
        };
        // Read-only first: nothing is made on a location that will be refused.
        let existing =
            location::existing_ancestor(&files).map_err(|e| StartError::other(e.to_string()))?;
        location::check(&existing, &mountinfo).map_err(|fstype| {
            StartError::store(PersistError::OnNetworkFs {
                path: existing.clone(),
                fstype,
            })
        })?;
        // HoH's own state, kept out of git (docs/adr/ADR-027.md decision 3).
        if let Some(diagnostic) = hoh_core::state_dir::ensure(&files)
            .map_err(|e| StartError::other(format!("cannot make {}: {e}", files.display())))?
        {
            use std::io::Write as _;
            let _ = writeln!(std::io::stderr(), "hoh host: {diagnostic}; continuing");
        }
        let lock = take_lock(&files)?;
        let store = Store::open_with_mountinfo(
            &files.join("state.db"),
            // Commits stamped by the host's clock, the one its supervisor steps by (docs/adr/ADR-025.md decision 2).
            hoh_core::persistence::Options {
                clock: Some(hoh_core::persistence::StoreClock(config.clock.0.clone())),
                ..config.store.clone()
            },
            &mountinfo,
        )
        .map_err(StartError::store)?;
        // The writer holds the lock from here on: it lets the project go only after its last write (ADR-016
        // decision 12). A start that fails from here waits for that before it returns.
        let ended = store.writer_ended();
        if let Err(e) = store.keep_until_closed(Box::new(lock)).await {
            drop(store);
            ended.await;
            return Err(StartError::store(e));
        }
        match Self::serve_store(config, files, store, me).await {
            Ok(host) => Ok(Host { reaper, ..host }),
            Err(e) => {
                ended.await;
                Err(e)
            }
        }
    }

    /// The rest of the start, with the store open and holding the lock; on an error the store is gone when it
    /// returns.
    async fn serve_store(
        config: HostConfig,
        files: PathBuf,
        store: Store,
        me: Option<processes::Me>,
    ) -> Result<Host, StartError> {
        let repo =
            std::fs::canonicalize(&config.project).map_err(|e| StartError::other(e.to_string()))?;
        let started = store
            .begin_host(&new_id(), &repo.to_string_lossy())
            .await
            .map_err(StartError::store)?;
        let mut readers = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let reader = store.reader().map_err(StartError::store)?;
            if !reader.refuses_writes() {
                return Err(StartError::other(
                    "a read-only connection accepted a write; the host refuses to start",
                ));
            }
            readers.push(reader);
        }
        let jitter = Arc::new(runner::Jitter::new(match config.jitter_seed {
            Some(seed) => seed,
            None => {
                let mut bytes = [0u8; 8];
                fill_random(&mut bytes)
                    .map_err(|e| StartError::other(format!("cannot seed the retry jitter: {e}")))?;
                u64::from_le_bytes(bytes)
            }
        }));
        // What holds each attempt's termination proof, from the reconcile's scans on (DC-FLAKE35).
        let held = Arc::new(processes::HeldBook::default());
        // Every unfinished attempt is settled before anything is served (REQ-041 b1: no write command before it).
        reconcile::run(
            &store,
            &started.project_id,
            &config.project,
            started.host_epoch,
            &config.reconcile,
            config.clock.0.as_ref(),
            &jitter,
            (me.as_ref(), &held),
        )
        .await
        .map_err(StartError::store)?;
        let socket = files.join("host.sock");
        let length = socket.as_os_str().len();
        if length > SOCKET_PATH_MAX {
            return Err(StartError::other(format!(
                "the socket path {} is {length} bytes, longer than {SOCKET_PATH_MAX} bytes",
                socket.display()
            )));
        }
        // The port and the token first: nothing that can fail comes between binding the socket and the guard that
        // removes it (M2T12R-08, -153).
        // The default port taken (another project's host, a test) is no reason to fail: a free one is taken and
        // host.json names it; clients use the socket (docs/adr/ADR-021.md decision 3).
        let tcp = match tokio::net::TcpListener::bind(("127.0.0.1", config.port)).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && config.port == DEFAULT_PORT => {
                tokio::net::TcpListener::bind(("127.0.0.1", 0)).await
            }
            bound => bound,
        }
        .map_err(|e| StartError::other(format!("cannot bind 127.0.0.1:{}: {e}", config.port)))?;
        let port = tcp
            .local_addr()
            .map_err(|e| StartError::other(e.to_string()))?
            .port();
        let token = token()?;
        remove_stale_socket(&socket)?;
        let unix = bind_socket(&socket)
            .map_err(|e| StartError::other(format!("cannot bind {}: {e}", socket.display())))?;
        let mut host_files = HostFiles {
            files: files.clone(),
            socket: socket.clone(),
            socket_id: file_id(&socket),
            token: token.clone(),
            armed: true,
        };
        if host_files.socket_id.is_none() {
            return Err(StartError::other(format!(
                "cannot tell the socket {} it bound",
                socket.display()
            )));
        }
        set_mode(&socket, 0o600)?;
        listen_socket(&unix).map_err(|e| StartError::other(e.to_string()))?;
        let unix = std::os::unix::net::UnixListener::from(unix);
        unix.set_nonblocking(true)
            .map_err(|e| StartError::other(e.to_string()))?;
        let unix = tokio::net::UnixListener::from_std(unix)
            .map_err(|e| StartError::other(e.to_string()))?;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        // Whether its attempts get cgroups of their own, or why not (decision 8d, M2T06R-557).
        let delegated = if config.hooks.cgroups_allowed() {
            cgroup::Delegated::detect()
        } else {
            Err("its hooks do not allow cgroups (a test's hook, CR-006)".to_owned())
        };
        let shared = Arc::new(http::Shared {
            store,
            readers: Mutex::new(readers),
            project_id: started.project_id.clone(),
            token: token.clone(),
            port,
            hooks: config.hooks.clone(),
            stop: stopped.clone(),
            subscribers: std::sync::atomic::AtomicUsize::new(0),
            opened: std::sync::atomic::AtomicUsize::new(0),
            commands_posted: std::sync::atomic::AtomicUsize::new(0),
            artifact_cache: artifacts::Cache::default(),
            cgroups: delegated.as_ref().ok().cloned(),
            root: config.project.clone(),
            me,
            held,
            search_cache: artifact_search::SearchValidationCache::new(),
            sse_stats: http::SseHostStats::default(),
            #[cfg(debug_assertions)]
            collect_in_artifact_search: Mutex::new(None),
            #[cfg(debug_assertions)]
            before_artifact_search_file_open: Mutex::new(None),
            #[cfg(debug_assertions)]
            input_file_before_verify: Mutex::new(None),
        });
        // What the host starts (super::begun) keeps its shared state, and with it the store whose writer holds the
        // project's lock (ADR-016 decision 12): the lock goes only once every counted task and step has ended
        // (docs/adr/ADR-031.md, implementation review round 4, correction 4).
        let begun = Arc::new(begun::Begun::keeping(Box::new(shared.clone())));
        // The project's configuration file as a team revision, once at the start (docs/adr/ADR-022.md decision 6).
        if let Err(e) = http::sync_config(&shared).await {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "hoh host: the project's configuration is invalid, its team is not used: {e}"
            );
        }
        // The served tasks run in the host's Begun scope: what they start is counted, and the stop accounts for it.
        let mut served = vec![
            tokio::spawn(begun.clone().scope(http::serve(
                http::Listener::Tcp(tcp),
                shared.clone(),
                stopped.clone(),
            ))),
            tokio::spawn(begun.clone().scope(http::serve(
                http::Listener::Unix(unix),
                shared.clone(),
                stopped.clone(),
            ))),
        ];
        let supervisor = std::fs::read_to_string("/proc/self/cgroup")
            .ok()
            .and_then(|text| crate::unit::supervisor_of(&text));
        let written = write_host_json(
            &files,
            &serde_json::json!({
                "pid": std::process::id(),
                "project_id": started.project_id,
                "host_epoch": started.host_epoch,
                "port": port,
                "socket": socket,
                "token": token,
                // How its attempts' processes are tracked, as decided at its start (docs/adr/ADR-021.md decision 8d,
                // M2T06R-402): `hoh doctor` reports this, not a guess.
                "process_tracking": if shared.cgroups.is_some() { "cgroup" } else { "proc" },
                "process_tracking_reason": match (&delegated, std::env::var(UNSCOPED_ENV)) {
                    (Ok(_), _) => "its own cgroup is delegated: each attempt gets a cgroup of its own".to_owned(),
                    (Err(_), Ok(why)) if !why.is_empty() => format!(
                        "its own cgroup is not delegated: the client started it directly because {why}"
                    ),
                    // Its own finding (M2T06R-557): a scope or unit that did not delegate, an old kernel, a test's hook.
                    (Err(why), _) => why.clone(),
                },
                // Whether systemd restarts it after a crash (docs/adr/ADR-023.md decision 7): its unit, or why not.
                "supervisor": supervisor,
                "supervision_reason": match (&supervisor, std::env::var(UNSUPERVISED_ENV)) {
                    (Some(_), _) => None,
                    (None, Ok(why)) if !why.is_empty() => Some(why),
                    (None, _) => Some("not started by its systemd unit".to_owned()),
                },
            }),
        );
        if let Err(e) = written {
            // Stop serving; the files go with their guard and the store (and the lock with it) when this returns
            // (M2T12R-08).
            let _ = stop.send(true);
            for task in served.iter_mut() {
                let _ = task.await;
            }
            let _ = begun.stop(config.stop_bound).await;
            host_files.remove();
            return Err(e);
        }
        // The runner after the reconcile (every dispatch it makes or takes comes after reconcile.completed), stopped
        // with the listeners and before the store closes (ADR-019 decision 8). It and the pause and cancel loop start
        // only once host.json announced the host: a host that has not announced itself does no work, and one whose
        // announcement failed did none (docs/adr/ADR-016.md decision 1, step 8).
        let inflight: control::Inflight = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
        if let Some(runner) = config.runner.clone() {
            served.push(tokio::spawn(begun.clone().scope(runner::run(
                shared.clone(),
                runner,
                runner::Setup {
                    clock: config.clock.0.clone(),
                    settings: config.reconcile.clone(),
                    host_epoch: started.host_epoch,
                    jitter: jitter.clone(),
                    inflight: inflight.clone(),
                    watchdog: config.watchdog,
                },
                stopped.clone(),
            ))));
        }
        begun
            .clone()
            .scope(async {
                served.push(begun::spawn(inputs::run(
                    shared.clone(),
                    config.clock.0.clone(),
                    config.runner.as_ref().map(|r| r.executor.clone()),
                    inflight.clone(),
                    stopped.clone(),
                    i64::from(config.config.delivery.max_delivery_attempts),
                )));
            })
            .await;
        // Derived identities are built only after reconcile, one bounded writer request per turn.
        let indexing = shared.clone();
        let mut index_stop = stopped.clone();
        let mut backfill_after = config.backfill_after.clone();
        let backfill_log = BackfillLog::new();
        begun.clone().scope(async {
            served.push(begun::spawn(async move {
                // Its first line only once stderr is where the ready callback put it (docs/adr/ADR-042.md decision 3).
                if let Some(after) = backfill_after.as_mut() {
                    while !*after.borrow_and_update() {
                        tokio::select! {
                            result=after.changed()=>{ if result.is_err() { break; } },
                            result=index_stop.changed()=>{ if result.is_err() { return; } },
                        }
                        if *index_stop.borrow() { return; }
                    }
                }
                if *index_stop.borrow() { return; }
                let mut changed = indexing.store.ui_index_changes();
                // The durable breakpoint this process starts from, before it commits any batch of its own.
                let mut logged = changed.borrow().clone().ok();
                if let Some(start) = &logged { backfill_log.write("begin", start); }
                let mut committed = indexing.store.watermark();
                let mut first = true;
                // Backfill errors back off and each distinct error is logged once (M4-T09); the decisions live in
                // `index_worker` so a test can drive them.
                let mut worker = index_worker::IndexWorker::default();
                loop {
                    if *index_stop.borrow() { break; }
                    // Subscribe first, then read/mark the notification. A change during the
                    // writer request remains pending, including the request's own final Ready.
                    let observed = changed.borrow_and_update().clone();
                    committed.borrow_and_update();
                    let needs_work = first || observed.as_ref().map_or(true, |s| !s.index_ready);
                    first = false;
                    let mut wake = index_worker::Wake::Wait;
                    let mut diagnostic = None;
                    if needs_work {
                        let result = indexing.store.ui_backfill().await;
                        if let Ok(s) = &result && logged.as_ref() != Some(s) {
                            backfill_log.write("progress", s);
                            logged = Some(s.clone());
                        }
                        let (w, d) = worker.after(result);
                        wake = w;
                        diagnostic = d;
                    }
                    if let Some(error) = diagnostic { eprintln!("public identity backfill: {error}"); }
                    match wake {
                        index_worker::Wake::Progress => {
                            // Yield the single writer between batches for urgent control requests.
                            tokio::select! { result=index_stop.changed()=>{ if result.is_err() { break; } }, _=tokio::time::sleep(std::time::Duration::from_millis(10))=>{} }
                        }
                        index_worker::Wake::Retry(delay) => {
                            tokio::select! { result=index_stop.changed()=>{ if result.is_err() { break; } }, _=tokio::time::sleep(delay)=>{} }
                        }
                        index_worker::Wake::Wait => {
                            // Ready is a supervised wait, not the end of the worker. The registered
                            // receiver also covers rebuilds with no new authoritative event seq.
                            tokio::select! {
                                result=index_stop.changed()=>{ if result.is_err() { break; } },
                                result=changed.changed()=>{ if result.is_err() { break; } },
                                result=committed.changed()=>{ if result.is_err() { break; } },
                            }
                        }
                    }
                }
            }));
        }).await;
        served.push(tokio::spawn(begun.clone().scope(object_gc::run(
            shared.clone(),
            std::time::Duration::from_secs(config.config.observability.orphan_grace_seconds),
            config.clock.0.clone(),
            config.hooks.clone(),
            stopped.clone(),
        ))));
        // Pause and cancel move on with or without an executor (docs/adr/ADR-021.md decision 7).
        served.push(tokio::spawn(begun.clone().scope(control::run(
            shared.clone(),
            config.clock.0.clone(),
            config.runner.as_ref().map(|r| r.executor.clone()),
            inflight,
            repo.clone(),
            config.cancel,
            stopped,
        ))));
        config.hooks.announced();
        Ok(Host {
            project_id: started.project_id,
            host_epoch: started.host_epoch,
            port,
            socket,
            token,
            shared,
            begun,
            stop,
            served,
            host_files,
            stop_bound: config.stop_bound,
            reaper: None,
        })
    }

    /// The host's store: the loops of the host write through it (the Commander's decisions, M2-T08), and so do tests
    /// of a host built in the test target (CR-006 F3).
    pub fn store(&self) -> &Store {
        &self.shared.store
    }

    /// Debug builds only (M4T03INT2-R1): the next `searchArtifact` request collects unreferenced objects older than
    /// `grace` after its tombstone lookup and before its read pin, so the GC race is driven deterministically.
    #[cfg(debug_assertions)]
    pub fn debug_collect_objects_before_artifact_search_open(&self, grace: std::time::Duration) {
        *self
            .shared
            .collect_in_artifact_search
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some((artifact_search::SearchGcSeam::BeforePin, grace));
    }

    /// Debug builds only (M4LOW4-002): the next `searchArtifact` request collects unreferenced objects older than
    /// `grace` after its read pin and its tombstone re-read, before it opens the file; the pin must keep the object.
    #[cfg(debug_assertions)]
    pub fn debug_collect_objects_after_artifact_search_reread(&self, grace: std::time::Duration) {
        *self
            .shared
            .collect_in_artifact_search
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some((artifact_search::SearchGcSeam::AfterReread, grace));
    }

    /// Debug builds only (M4LOW4-004): the next `searchArtifact` request calls `hook` with the file's path on its
    /// search thread after every path check and right before it opens the file, so a test can swap the file there.
    #[cfg(debug_assertions)]
    pub fn debug_before_artifact_search_file_open(
        &self,
        hook: impl FnOnce(&std::path::Path) + Send + 'static,
    ) {
        *self
            .shared
            .before_artifact_search_file_open
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }

    /// Debug builds only (M4LOW4-102): the next `searchArtifact` request runs `hook` after acquiring the read pin
    /// and right before the post-pin `artifact_record` re-read.
    #[cfg(debug_assertions)]
    pub fn debug_before_artifact_search_reread(&self, hook: impl FnOnce() + Send + 'static) {
        self.shared.search_cache.set_before_reread(hook);
    }

    /// Debug builds only (DCF35-INT-1): getRun's `projection.proof_held` lists attempt `attempt_id` of run `run_id` as
    /// held by an incomplete scan that named no process, until a scan completes its proof or getRun finds the attempt
    /// no longer starting or running: a test of getRun on attempts this host never ran, which no scan can hold.
    #[cfg(debug_assertions)]
    pub fn debug_hold_proof(&self, run_id: &str, attempt_id: &str) {
        self.shared.held.debug_hold(run_id, attempt_id);
    }

    /// Debug builds only (M4-T07 S5h, AC-015-03): the next input file's last check (after its reservation, right
    /// before its reference is sent to the attempt) calls `hook` with the file's path before it reads the file back,
    /// so a test can make the file unreadable or change its bytes there.
    #[cfg(debug_assertions)]
    pub fn debug_before_input_file_verify(
        &self,
        hook: impl FnOnce(&std::path::Path) + Send + 'static,
    ) {
        *self
            .shared
            .input_file_before_verify
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }

    /// How many event streams are open now (docs/adr/ADR-021.md decision 6: an attach that does not pick a run
    /// subscribes to none).
    pub fn subscribers(&self) -> usize {
        self.shared
            .subscribers
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How many event streams were opened since the host started.
    pub fn streams_opened(&self) -> usize {
        self.shared.opened.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Snapshot of closed SSE stream gauges recorded at stream end (CR-028 Q8).
    pub fn sse_metrics(&self) -> SseMetrics {
        self.shared.sse_stats.snapshot()
    }

    /// How many `POST /v1/commands` requests the host has received since it started.
    pub fn commands_posted(&self) -> usize {
        self.shared
            .commands_posted
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the database writer still runs (it ends only at the stop, or on a panic, M2T12R-150).
    pub fn writer_alive(&self) -> bool {
        self.shared.store.writer_alive()
    }

    /// Resolves once the database writer has ended: before the stop only by a panic (false), which a caller treats
    /// as fatal the way [`run`] does (M2T12R-185).
    pub fn writer_ended(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        self.shared.store.writer_ended()
    }

    /// The settings of the writer and of every reader, and whether the readers refuse writes.
    pub async fn diagnostics(&self) -> Result<Diagnostics, PersistError> {
        let writer = self.shared.store.writer_pragmas().await?;
        let (readers, readers_read_only) = {
            let pool = self
                .shared
                .readers
                .lock()
                .map_err(|_| PersistError::Storage("the reader pool is poisoned".to_owned()))?;
            let mut settings = Vec::with_capacity(pool.len());
            for reader in pool.iter() {
                settings.push(reader.pragmas()?);
            }
            (settings, pool.iter().all(Reader::refuses_writes))
        };
        Ok(Diagnostics {
            writer,
            readers,
            readers_read_only,
        })
    }

    /// Stop (ADR-016 decision 12): no new connections, event streams end, every connection finishes or is ended
    /// after the grace; then what the served tasks started is accounted for (docs/adr/ADR-031.md, implementation review
    /// round 4, corrections 3 and 4: every counted task aborted, the finishing ones finished, the counted work waited
    /// for, [`HostConfig::stop_bound`] at most); `host.json` and the socket go. When nothing counted runs any more, the
    /// store goes and the writer ends after its last write and lets the project lock go; this returns after that: true
    /// when the writer finished, false when it had ended by a panic (the lock is then still held until the process
    /// ends). When something counted still runs past the bound, the stop is incomplete: it says so on stderr and
    /// returns false at once, and the store and the lock stay held by what still runs, until the last of it has ended
    /// or the process exits; never a normal stop. The database stays. A Host dropped without this stops the same way,
    /// without waiting (and without the abort).
    pub async fn shutdown(self) -> bool {
        let Host {
            shared,
            begun,
            stop,
            served,
            mut host_files,
            stop_bound,
            reaper,
            ..
        } = self;
        let _ = stop.send(true);
        for task in served {
            let _ = task.await;
        }
        let left = begun.stop(stop_bound).await;
        // The reaper outlives the stop's last group waits; with the stop incomplete it runs until the runtime ends.
        if left == 0
            && let Some(reaper) = reaper
        {
            reaper.stop().await;
        }
        host_files.remove();
        let ended = shared.store.writer_ended();
        drop(shared);
        drop(begun);
        drop(stop);
        if left > 0 {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "hoh host: the stop is incomplete: {left} task(s) or step(s) it started still run {stop_bound:?} into \
                 it and may still write the project, which stays locked until they end or this process exits"
            );
            return false;
        }
        ended.await
    }
}

/// Run the host of `project` until SIGTERM or SIGINT; the process exit code.
pub async fn run(config: HostConfig) -> u8 {
    run_ready(config, || {}).await
}

/// [`run`], calling `ready` once the host serves (its `host.json` written). A hang-up (SIGHUP) is logged and changes
/// nothing: a host outlives the terminal and the shell it was started from (REQ-005 behaviour 2, docs/adr/ADR-021.md
/// decision 1).
pub async fn run_ready(config: HostConfig, ready: impl FnOnce()) -> u8 {
    // The stop signals are taken before the host announces itself (host.json): a SIGTERM that comes as soon as the file
    // is there stops the host as any other does, not by the default action (ADR-019 decision 10).
    use tokio::signal::unix::{SignalKind, signal};
    let stops = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    );
    if let Ok(mut hangups) = signal(SignalKind::hangup()) {
        tokio::spawn(async move {
            while hangups.recv().await.is_some() {
                use std::io::Write as _;
                let _ = writeln!(
                    std::io::stderr(),
                    "hoh host: a hang-up (SIGHUP) changes nothing"
                );
            }
        });
    }
    let (announce, announced) = tokio::sync::watch::channel(false);
    let config = HostConfig {
        backfill_after: Some(announced),
        ..config
    };
    let log_merge_windows = config.log_merge_windows;
    let host = match Host::start(config).await {
        Ok(host) => host,
        // On one line: a client that started it reads its reason from its last line (docs/09 fault matrix item 7).
        Err(e) => {
            use std::io::Write as _;
            let reason = e.to_string().lines().collect::<Vec<_>>().join(" ");
            let _ = writeln!(std::io::stderr(), "hoh host: {reason}");
            return e.exit_code;
        }
    };
    ready();
    if log_merge_windows {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "ui.normalizer merge window logging enabled"
        );
    }
    // The backfill's lines may start now: stderr is where the callback put it (docs/adr/ADR-042.md decision 3).
    let _ = announce.send(true);
    let signals = async {
        match stops {
            (Ok(mut term), Ok(mut int)) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = int.recv() => {}
                }
            }
            _ => std::future::pending::<()>().await,
        }
    };
    // A writer that ended while the host was not stopping (a panic) is fatal: the host stops and the process exits
    // non-zero, so its supervisor sees the failure and starts a new host once the process has let the project go
    // (M2T12R-150). So is a panic of the writer during the stop (M2T12R-185).
    let writer_ended = host.writer_ended();
    let ended_first = tokio::select! {
        () = signals => false,
        _ = writer_ended => true,
    };
    let finished = host.shutdown().await;
    if ended_first || !finished {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            if ended_first {
                "hoh host: the database writer ended; the host stopped"
            } else {
                "hoh host: the stop is incomplete: its database writer ended by a panic, or what it started still \
                 runs (above)"
            }
        );
        return 1;
    }
    0
}

/// The `ui.backfill.begin` and `ui.backfill.progress` lines of a host (docs/adr/ADR-042.md decision 3, M4T03R-502): each
/// carries the identity prefix read once at its start, its pid, its start time (field 22 of /proc/self/stat, clock ticks
/// since boot) and the boot, then the UI build's generation, indexed_through, target_watermark and index_ready.
struct BackfillLog {
    prefix: String,
}

impl BackfillLog {
    fn new() -> BackfillLog {
        let pid = std::process::id();
        let start = hoh_agents::identity::start_id(pid)
            .ok()
            .flatten()
            .unwrap_or_else(|| "unknown".to_owned());
        let boot = hoh_agents::identity::boot_id().unwrap_or_else(|_| "unknown".to_owned());
        BackfillLog {
            prefix: format!("host_pid={pid} host_start_time={start} boot_id={boot}"),
        }
    }

    /// One line, formatted into one buffer and written to fd 2 by one `write_all`: far below PIPE_BUF, so on the
    /// diagnostic pipe no other writer's bytes come inside it.
    fn write(&self, kind: &str, status: &persistence::UiIndexStatus) {
        use std::io::Write as _;
        let line = format!(
            "ui.backfill.{kind} {} generation={} indexed_through={} target_watermark={} index_ready={}\n",
            self.prefix,
            status.generation,
            status.indexed_through,
            status.target_watermark,
            status.index_ready
        );
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }
}

/// The device and inode of `path`, not following a link.
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

/// A host's `host.json` and socket, removed once: at the stop, on a failed start, or when the Host is dropped.
/// `host.json` goes only if it is this host's (its token) and the socket only if it is the one this host bound (its
/// inode); a later host's files are never touched (M2T12R-120, -153).
struct HostFiles {
    files: PathBuf,
    socket: PathBuf,
    socket_id: Option<(u64, u64)>,
    token: String,
    armed: bool,
}

impl HostFiles {
    fn remove(&mut self) {
        if !std::mem::take(&mut self.armed) {
            return;
        }
        let host_json = self.files.join("host.json");
        let ours = std::fs::read(&host_json)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|info| info["token"].as_str() == Some(self.token.as_str()));
        if ours {
            let _ = std::fs::remove_file(&host_json);
        }
        if self.socket_id.is_some() && file_id(&self.socket) == self.socket_id {
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

impl Drop for HostFiles {
    fn drop(&mut self) {
        self.remove();
    }
}

/// The project lock: an exclusive `flock` on the `.hoh` directory itself (a lock on a file in it could be deleted and
/// taken again by a second host, M2T12R-152); `host.lock` only names the holder's pid. A database file moved into a
/// new `.hoh` while a host runs is not covered: the host-epoch fencing of writes is (M2-T05, ADR-016 decision 1).
struct ProjectLock {
    _directory: DirLock,
    _pid: std::fs::File,
}

/// An exclusive `flock` on a project's `.hoh` directory, taken without waiting and released explicitly when dropped:
/// the lock belongs to the open file description, which a child another thread forked holds a copy of until it execs,
/// so closing this descriptor alone could leave the project locked meanwhile.
pub(crate) struct DirLock(std::fs::File);

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.0, rustix::fs::FlockOperation::Unlock);
    }
}

impl DirLock {
    /// The lock on `directory`, or `None` while another holds it.
    pub(crate) fn try_take(directory: &Path) -> std::io::Result<Option<DirLock>> {
        let file = std::fs::File::open(directory)?;
        Ok(
            rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                .is_ok()
                .then_some(DirLock(file)),
        )
    }
}

/// Take the project lock without waiting; a held lock names its holder. The directory is locked first: a start that is
/// refused only reads the pid file (it neither makes nor changes one), and a pid file that cannot be opened does not
/// hide a held project; only the holder (re)writes it (M2T12R-182).
fn take_lock(files: &Path) -> Result<ProjectLock, StartError> {
    use std::io::{Seek as _, Write as _};
    let directory = DirLock::try_take(files)
        .map_err(|e| StartError::other(format!("cannot open {}: {e}", files.display())))?;
    let pid_path = files.join("host.lock");
    let Some(directory) = directory else {
        let holder = std::fs::read_to_string(&pid_path)
            .ok()
            .map(|pid| pid.trim().to_owned())
            .filter(|pid| !pid.is_empty())
            .unwrap_or_else(|| "unknown".to_owned());
        return Err(StartError {
            exit_code: 69,
            message: format!(
                "another host holds {} (pid {holder}); do not remove its files while it runs",
                files.display()
            ),
        });
    };
    let mut pid = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&pid_path)
        .map_err(|e| StartError::other(format!("cannot open {}: {e}", pid_path.display())))?;
    let written = pid
        .set_len(0)
        .and_then(|()| pid.rewind())
        .and_then(|()| pid.write_all(std::process::id().to_string().as_bytes()));
    written.map_err(|e| StartError::other(format!("cannot write {}: {e}", pid_path.display())))?;
    Ok(ProjectLock {
        _directory: directory,
        _pid: pid,
    })
}

/// A socket left by a host that ended without cleaning up is removed (under the lock, so no host uses it); anything
/// else at that path is not touched.
fn remove_stale_socket(path: &Path) -> Result<(), StartError> {
    use std::os::unix::fs::FileTypeExt;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(path)
            .map_err(|e| StartError::other(format!("cannot remove {}: {e}", path.display()))),
        Ok(_) => Err(StartError::other(format!(
            "{} exists and is not a socket",
            path.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StartError::other(format!("{}: {e}", path.display()))),
    }
}

/// Keep the Linux platform default used by std/mio: the kernel caps -1 at somaxconn (CLN2-52).
fn listen_socket(socket: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    Ok(rustix::net::listen(socket, -1)?)
}

/// On Linux, bind takes its pathname's permissions from the socket inode, restricted further by umask. Set that
/// inode's mode before bind so the name is private from its first visibility (M2T12R-08); no process-wide umask change.
/// Listening happens only after the caller arms its file guard, so a later failure removes the bound name too.
fn bind_socket(path: &Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    let socket = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    rustix::fs::fchmod(&socket, rustix::fs::Mode::from_raw_mode(0o600))?;
    rustix::net::bind(&socket, &SocketAddrUnix::new(path)?)?;
    Ok(socket)
}

fn set_mode(path: &Path, mode: u32) -> Result<(), StartError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| StartError::other(format!("cannot set the mode of {}: {e}", path.display())))
}

/// `host.json` written whole (a temporary file, synced, renamed), readable by the owner only.
fn write_host_json(files: &Path, value: &serde_json::Value) -> Result<(), StartError> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;
    let final_path = files.join("host.json");
    let temporary = files.join(format!("host.json.{}", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(value.to_string().as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, &final_path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        StartError::other(format!("cannot write {}: {e}", final_path.display()))
    })
}

/// 32 random bytes in hex: the per-host token (openapi `localToken`).
fn token() -> Result<String, StartError> {
    random_hex::<32>().map_err(|e| StartError::other(format!("no random bytes for the token: {e}")))
}

/// A random UUID (version 4) for ids the host makes.
pub(crate) fn new_id() -> String {
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes).unwrap_or_else(|_| {
        // Without the kernel's random source, the time and pid still make a unique id in this database.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes = (nanos ^ (u128::from(std::process::id()) << 96)).to_be_bytes();
    });
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn random_hex<const N: usize>() -> std::io::Result<String> {
    let mut bytes = [0u8; N];
    fill_random(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn fill_random(bytes: &mut [u8]) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < bytes.len() {
        filled +=
            rustix::rand::getrandom(&mut bytes[filled..], rustix::rand::GetRandomFlags::empty())?;
    }
    Ok(())
}

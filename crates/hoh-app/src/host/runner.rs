//! The host runner (docs/adr/ADR-019.md decision 8), the minimal loop that turns dispatches into work: it starts
//! after the reconcile, so every dispatch it makes or takes comes after `reconcile.completed`. Each tick it settles
//! attempts whose lease expired, renews the leases of its attempts, runs scheduling rounds for the working runs (a
//! round that selects nothing writes nothing), takes the run.started notices, and hands every dispatch notice whose
//! attempt is still PREPARED to the [`Executor`]:
//!
//! deliver (the executor's answer is the ACK) → receipt, attempt STARTING, work effect PREPARED → the process starts
//! held at its start gate → attempt RUNNING with its identity and work effect STARTED, in one transaction → the gate
//! opens → the process ends → work effect OBSERVED with the outcome, then COMMITTED → attempt SETTLED and task
//! IMPLEMENTED (or FAILED and READY).
//!
//! A crash anywhere leaves what the reconcile needs: a dispatch not yet received stays PENDING with its attempt
//! PREPARED (delivered again); no recorded identity means the gate never opened and the agent never ran; a STARTED
//! effect is looked for, never done again. The product has no executor yet (agents are bound to roles with M2-T07),
//! so the product host runs no runner.

use super::cgroup::{AttemptGroup, Tracking};
use super::processes::{HostSource, Launcher, Outside, Proof};
use super::watchdog::{Change, Watch};
use super::{HostHooks, ReconcileSettings, http::Shared, reconcile};
use hoh_agents::identity;
use hoh_core::decision::Context;
use hoh_core::delivery::Clock;
use hoh_core::persistence::{
    AttemptFacts, Commit, DispatchNotice, Ending, Intent, NewEvent, PersistError, SessionStart,
    UnfinishedRow,
};
use hoh_core::reconcile::{Disposition, Effect, EffectState, Process, Unfinished, work_key};
use hoh_core::retry::{FailureClass, SplitMix64};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

/// What an executor is given for one attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    /// The project's id (unique: made once, at its first host's start).
    pub project_id: String,
    pub run_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub role: String,
    /// The key of the attempt's own work effect: the run marker its process leaves (ADR-019 decision 6).
    pub effect_key: String,
    /// What it runs as: its binding's agent, model and session, the role's prompt, the run's goal and the task's title
    /// (docs/adr/ADR-022.md decisions 9 to 12; test executors need none of it).
    pub assignment: hoh_core::persistence::Assignment,
    /// A verifier's run directory, its working directory: the candidate's checkout outside the project
    /// (docs/adr/ADR-028.md decision 6); none for any other work.
    pub run_dir: Option<std::path::PathBuf>,
    /// Working attempts' request helpers. `run-check` is accepted only for frozen verification work.
    pub helpers: Option<super::requests::Helpers>,
}

impl Work {
    /// The value of [`super::ATTEMPT_ENV`] for this attempt: its project's id and its own, so no other project's
    /// attempt of the same id shares it.
    pub fn marker(&self) -> String {
        marker(&self.project_id, &self.attempt_id)
    }
}

/// The marker of attempt `attempt_id` of project `project_id` (see [`Work::marker`]).
pub(super) fn marker(project_id: &str, attempt_id: &str) -> String {
    format!("{project_id}/{attempt_id}")
}

/// How an attempt's process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub success: bool,
    pub detail: String,
    /// Whether the executor saw the leader's process group empty: it sent the group a SIGKILL while the leader was an
    /// unreaped zombie (which holds the group's number, so the signal reaches only this group), reaped the leader,
    /// then waited until no process was left in the group (`kill(-pgid, 0)` gives ESRCH; the members hold the number
    /// meanwhile). The attempt ends, and its slot goes, only if so (M2T05R-101, -303).
    pub group_gone: bool,
    /// How it failed, when it did (ADR-020 decision 1): a 429/503 with its Retry-After, other transient failures,
    /// missing authentication or an incompatible CLI. Unused on success.
    pub class: FailureClass,
    /// What the agent's turn showed beyond its verdict (docs/adr/ADR-022.md decision 12); test executors give none.
    pub observed: hoh_core::persistence::Observed,
    /// The turn's verdict was UNKNOWN_EFFECT (it ended after starting an effect whose outcome it never reported): the
    /// attempt ends UNKNOWN_EFFECT, its task untouched and nothing run again, as a reconcile ends one (ADR-019 decision
    /// 5, M2T07R-200); its work effect is left STARTED, never recorded as a result.
    pub unknown_effect: bool,
    /// When the limit the turn failed on lifts, as its agent's provider said it (`Facts.retry_at`; M2T07R-256): the
    /// runner makes it the failure's Retry-After at the time it records the end, by its own clock. Test executors give
    /// none.
    pub retry_at: Option<std::time::SystemTime>,
}

/// The host's source of the retries' jitter draws (ADR-020 decision 2): one SplitMix64 for the reconcile and the
/// runner, seeded once at the start.
pub(super) struct Jitter(Mutex<SplitMix64>);

impl Jitter {
    pub(super) fn new(seed: u64) -> Jitter {
        Jitter(Mutex::new(SplitMix64::new(seed)))
    }

    /// The next uniform 32-bit draw.
    pub(super) fn draw(&self) -> u32 {
        self.0.lock().map_or(0, |mut g| g.next_u32())
    }
}

/// A started process's start gate: until it is opened the process runs nothing of the agent; dropped unopened, the
/// process ends without running it (M2T05R-01, -52). It carries the receiver of the turn's public stream, if the turn
/// has one, which the runner hands to the attempt's drain before it opens the gate: the stream travels with the start
/// itself, so an executor that wraps another and returns its start passes it on with nothing to forward, and one that
/// does not run that start drops it with the gate (S2D-RCA-003). A receiver nobody took is dropped when the gate
/// opens: the queue closes and the stdout reader records the gap rather than waiting on it.
///
/// Only the host can attach a turn's public stream (S2D0-R-101).
/// ```compile_fail,E0624
/// let _ = hoh_app::host::Gate::with_public_stream;
/// ```
pub struct Gate {
    open: Box<dyn FnOnce() -> Result<(), String> + Send>,
    public: Option<hoh_agents::public_stream::Receiver>,
}

impl Gate {
    pub fn new(open: impl FnOnce() -> Result<(), String> + Send + 'static) -> Gate {
        Gate {
            open: Box::new(open),
            public: None,
        }
    }

    /// This gate with the receiver of its turn's public stream (the product's executor's, docs/adr/ADR-043.md).
    pub(super) fn with_public_stream(
        mut self,
        receiver: hoh_agents::public_stream::Receiver,
    ) -> Gate {
        self.public = Some(receiver);
        self
    }

    /// The watchdog follows the receiver's own counter even through an executor wrapper.
    pub(super) fn public_backpressure(&self) -> Option<hoh_agents::public_stream::Backpressure> {
        self.public.as_ref().map(|r| r.backpressure.clone())
    }

    /// The receiver of its turn's public stream, for the attempt's drain (taken once).
    fn take_public_stream(&mut self) -> Option<hoh_agents::public_stream::Receiver> {
        self.public.take()
    }

    fn open(self) -> Result<(), String> {
        (self.open)()
    }
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gate")
    }
}

/// A process an executor started: its pid (the leader of its own process group), held at its start gate, and how it
/// ended (a dropped sender means the executor lost it: its end is not known).
#[derive(Debug)]
pub struct Started {
    pub pid: u32,
    pub gate: Gate,
    pub ended: oneshot::Receiver<Outcome>,
    /// The prompt it is about to be sent, recorded with its identity before its gate opens (docs/adr/ADR-026.md
    /// decision 7); none from an executor that sends none of its own (a test's).
    pub prompt: Option<hoh_core::persistence::PromptRecord>,
    /// What its turn runs as, taken at its prepare (docs/adr/ADR-030.md decision 2, M2T15D-07): a BLOCKED_AUTH of it is
    /// the agent's fact only by this; none from an executor without a registry (a test's).
    pub ran: Option<super::agents::Ran>,
}

/// Why an executor started no process for a work (docs/adr/ADR-022.md decision 12): the attempt's failure reason (a
/// reason code for the product's, such as PROMPT_UNAVAILABLE or BLOCKED_CAPABILITY), how it failed, and what was found,
/// kept in an `attempt.start_refused` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: String,
    pub class: FailureClass,
    pub detail: Option<String>,
    /// What the refusal measured, structured (docs/05 `details`; CONTEXT_BUDGET_TOO_SMALL's required and available,
    /// docs/adr/ADR-026.md decision 9).
    pub details: Option<Value>,
}

/// A refusal nothing classified (a test executor's text): transient.
impl From<String> for Refusal {
    fn from(detail: String) -> Refusal {
        Refusal {
            reason: format!("the process did not start: {detail}"),
            class: FailureClass::Transient { retry_after: None },
            detail: None,
            details: None,
        }
    }
}

/// Where the runner's work runs (a port: the agents of the roles come with M2-T07; tests pass their own).
pub trait Executor: Send + Sync + std::fmt::Debug {
    /// The product's agent registry, when this executor runs the product's agents: the runner then binds sessions,
    /// holds back changes to unavailable agents and asks of each role what its contract needs (docs/adr/ADR-022.md
    /// decisions 8 to 10). Test executors have none.
    fn registry(&self) -> Option<Arc<super::agents::Registry>> {
        None
    }

    /// The start gate program (`hoh`) a verifier attempt's check command is held at until it has joined the attempt's
    /// cgroup (`hoh __check-gate`, docs/adr/ADR-028.md decision 7, M3B-201): the product's, the program its agents start
    /// through. None (a test's executor): the command starts directly and joins right after its start.
    fn check_gate(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Hand `work` over; the answer says the executor has it (the ACK).
    fn deliver(&self, work: &Work) -> oneshot::Receiver<Result<(), String>>;
    /// Start `work`'s process held at its start gate: nothing of the agent may run before [`Started::gate`] opens.
    /// The leader's environment has [`super::ATTEMPT_ENV`] set to [`Work::marker`], which its descendants inherit: a
    /// cancel finds by it the attempt's processes that left its group (docs/adr/ADR-021.md decision 8d).
    /// When the leader ends, the executor SIGKILLs its process group while the leader is an unreaped zombie, reaps
    /// it, waits for the group to be empty and reports that in [`Outcome::group_gone`] (the hoh-agents substrate's
    /// order: group SIGKILL, reap, `group_gone`).
    fn start(&self, work: &Work) -> Result<Started, Refusal>;
    /// Give a role's new holder its first input, the checkpoint package of `start` (docs/adr/ADR-024.md decision 4),
    /// for `start`'s session: the answer says the executor has it. It may be asked again for the same notice (the
    /// answer lost in a crash) and takes it again without harm. The default takes none, so the notice waits.
    fn open_session(&self, _start: &SessionStart) -> oneshot::Receiver<Result<(), String>> {
        let (sent, answer) = oneshot::channel();
        let _ = sent.send(Err("this executor opens no sessions".to_owned()));
        answer
    }

    /// Steer only this exact attempt. Unsupported or ended turns leave the input for the next attempt.
    fn steer(
        &self,
        _work: &Work,
        _input: &hoh_core::persistence::InputRow,
    ) -> oneshot::Receiver<hoh_agents::codex::SteerReceipt> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(hoh_agents::codex::SteerReceipt::CapabilityUnsupported);
        rx
    }

    /// Ask `work`'s process to stop the agent's own way (its native cancel), before any signal: the first step when its
    /// lease expired (AC-041-02). It only asks and returns at once: the settle looks at the group around it
    /// (M2T05R-452). Whether it asked a turn it still holds: only then does the settle wait the native grace, and its
    /// step says the cancel was sent (docs/adr/ADR-022.md decision 17, M2T07R-453).
    fn cancel(&self, _work: &Work) -> bool {
        false
    }

    /// The attempt's public drain has ended. An executor may release its own resources here.
    fn release_public_stream(&self, _work: &Work) {}
    /// Cumulative local delay and whether blocked, for starts without a public receiver in their gate.
    fn local_backpressure(&self, _work: &Work) -> (Duration, bool) {
        (Duration::ZERO, false)
    }

    /// How many bytes `work`'s turn has output so far, its stdout and stderr as kept raw, read on a blocking thread
    /// for the inactivity watchdog (docs/adr/ADR-022.md decision 19 item 3). The default cannot tell (`None`): its
    /// attempts are never found inactive.
    fn output_bytes(&self, _work: &Work) -> Option<u64> {
        None
    }
    /// The host stops (called once, last in the runner's stop, after its attempts' tasks): end what this executor runs
    /// inside the host for the turns it started, waiting for a write it has begun; once this has returned, nothing of
    /// it writes the project. The turns' processes run on (an agent outlives its host); the next host's reconcile
    /// settles them. The default has nothing to end.
    fn stop(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::ready(()))
    }
}

/// The runner's fault injection points (CR-006): the product's hooks do nothing. In order, for one attempt: before
/// its dispatch is handed over, handed over but not answered, answered but its receipt not written, its process
/// started at its gate but its identity not recorded, its work effect STARTED and the process running (not yet
/// OBSERVED), its work effect OBSERVED but not COMMITTED, its work effect COMMITTED but its task not yet moved. And once
/// per tick, [`RunnerPoint::AfterStaffing`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerPoint {
    /// A tick's staffing has written its judgments, against the tick's snapshot of the registry; the first inputs, the
    /// paces and the rounds that read them come after (docs/adr/ADR-030.md decision 1; its test plan's -100: what
    /// changes here is seen by the dispatch's prepare, not by the tick's snapshot).
    AfterStaffing,
    BeforeSend,
    AfterSend,
    AfterAck,
    AfterSpawn,
    /// A settle of an attempt this host runs begins (before its task is stopped).
    Settling,
    AfterEffectStarted,
    /// Its work effect OBSERVED with the outcome and its class, before its end is settled (docs/adr/ADR-030.md
    /// decision 6's recovery after OBSERVED).
    AfterEffectObserved,
    AfterEffectCommitted,
    /// A write that records what its attempt's process already did met a retryable `DB_BUSY` and is submitted again
    /// (DC-FLK14b addendum, reports/reviews/M3-cleanup.md).
    RetryingBusy,
}

/// A host's runner: where its work runs and what its rounds judge by (the roles' required capabilities, the reader
/// slots; the team configuration sets them with M2-T07).
#[derive(Clone, Debug)]
pub struct RunnerConfig {
    pub executor: Arc<dyn Executor>,
    pub context: Context,
}

/// How often the runner looks again when nothing woke it.
const TICK: Duration = Duration::from_millis(200);

// A running turn's agent files are re-checked every tick (docs/adr/ADR-030.md decision 9, "turn 中的再核对").
const _: () = assert!(TICK.as_nanos() == hoh_agents::adapter::RECHECK_EVERY.as_nanos());

/// How long a tick waits for the executor to take a new holder's first input; past it the notice waits for the next.
const OPEN_SESSION: Duration = Duration::from_secs(10);

/// How long the host's stop waits for a probe running to end: its command's polling (10 ms) and its leader's reaping
/// (1 s at most).
const PROBE_STOP: Duration = Duration::from_secs(5);

/// How often the leases of the attempts it runs are renewed (REQ-041: every 30 s, for 120 s).
const RENEW: Duration = Duration::from_secs(30);

/// An attempt the runner runs: what it was given and its task.
pub(super) struct Entry {
    pub(super) work: Work,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
}

/// What the attempts' tasks and the loop share.
struct Common {
    shared: Arc<Shared>,
    executor: Arc<dyn Executor>,
    settings: ReconcileSettings,
    clock: Arc<dyn Clock>,
    host_epoch: i64,
    /// The number of the next settle pass (event ids of this host: `<cause>/<host epoch>/<pass>/…`).
    passes: AtomicU64,
    jitter: Arc<Jitter>,
    inflight: super::control::Inflight,
    /// The session.start notices whose delivery failure was already said (once each).
    undelivered: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// Each run's supervisor step failure already said, by its text (docs/adr/ADR-025.md v13 decision 5).
    unsupervised: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// Where verifiers' run directories go (docs/adr/ADR-028.md decision 6).
    runs: std::path::PathBuf,
    /// The inactivity watchdog of its attempts (docs/adr/ADR-022.md decision 19).
    watchdog: super::Watchdog,
    /// Held by a tick from its registry snapshot to the end of its staffing writes, and by an attempt's end from the
    /// registry's latch of its turn's BLOCKED_AUTH to the commit of that end (FLK-09): staffing never judges a latched
    /// fact whose turn's end is not committed yet, which would block the binding first (cause staffing) and leave the
    /// end's `team.binding_blocked{cause: "turn"}` unwritten (docs/adr/ADR-030.md decision 6).
    latching: tokio::sync::Mutex<()>,
}

impl Common {
    /// A failure nothing classified (a process that did not start, an identity that could not be read): transient,
    /// at the runner's clock (ADR-020 decision 1).
    fn failed(&self, detail: String) -> Ending {
        Ending {
            success: false,
            detail,
            class: FailureClass::Transient { retry_after: None },
            at: self.clock.now(),
            draw: self.jitter.draw(),
            observed: hoh_core::persistence::Observed::default(),
            unknown_effect: false,
        }
    }
}

/// What the host gives its runner besides its project and configuration.
pub(super) struct Setup {
    pub(super) clock: Arc<dyn Clock>,
    pub(super) settings: ReconcileSettings,
    pub(super) host_epoch: i64,
    pub(super) jitter: Arc<Jitter>,
    /// Shared with the pause and cancel loop, which stops a cancelled run's attempts first.
    pub(super) inflight: super::control::Inflight,
    pub(super) watchdog: super::Watchdog,
}

/// The runner of `shared`'s project until `stop`.
pub(super) async fn run(
    shared: Arc<Shared>,
    config: RunnerConfig,
    setup: Setup,
    mut stop: watch::Receiver<bool>,
) {
    let Setup {
        clock,
        settings,
        host_epoch,
        jitter,
        inflight,
        watchdog,
    } = setup;
    let mut watermark = shared.store.watermark();
    let common = Arc::new(Common {
        shared,
        executor: config.executor.clone(),
        settings,
        clock,
        host_epoch,
        passes: AtomicU64::new(0),
        jitter,
        inflight,
        undelivered: std::sync::Mutex::default(),
        unsupervised: std::sync::Mutex::default(),
        runs: crate::verify::rundir::root(config.context.commander_dir.as_deref()),
        watchdog,
        latching: tokio::sync::Mutex::new(()),
    });
    let registry = config.executor.registry();
    // The project's compat manifest into the registry, the leftovers of a publication that crashed deleted, before the
    // registry's first look (docs/adr/ADR-030.md decision 10, "清单只由 host 写，放在注册表里").
    if let Some(registry) = &registry {
        open_manifest(&common, registry).await;
    }
    let watch = registry.clone().map(|registry| {
        let suites = super::suites::Suites::new(common.shared.clone(), common.clock.clone());
        super::begun::spawn(registry_watch(registry, suites, stop.clone()))
    });
    let mut renewed = Instant::now();
    let mut held_back: BTreeMap<String, (Instant, String)> = BTreeMap::new();
    // Before the first tick: the candidates' records recovered, what no live attempt uses removed, one round sweep
    // (docs/adr/ADR-028.md decision 16); none of it stops the host.
    if let Err(e) = verification_start(&common).await {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "hoh host: the verification start: {e}");
    }
    loop {
        if *stop.borrow() {
            break;
        }
        if let Err(e) = tick(&common, &config.context, &mut renewed, &mut held_back).await {
            use std::io::Write as _;
            let _ = writeln!(std::io::stderr(), "hoh host: the runner: {e}");
        }
        tokio::select! {
            _ = watermark.changed() => {}
            () = tokio::time::sleep(TICK) => {}
            _ = stop.changed() => break,
        }
    }
    // The registry's probes are stopped: their commands are killed by the stop or by their own looks at it, so none
    // outlives the host but what a probing thread that is not run leaves (docs/adr/ADR-022.md decision 10 v6,
    // M2T07R-202, -853); its loop is waited for, within a bound.
    if let Some(registry) = &registry {
        registry.stop();
    }
    if let Some(mut watch) = watch
        && tokio::time::timeout(PROBE_STOP, &mut watch).await.is_err()
    {
        watch.abort();
    }
    // The host stops: the attempts in flight are left as they are (their processes run on); the next host's reconcile
    // settles them.
    let tasks: Vec<_> = common
        .inflight
        .lock()
        .map(|mut f| f.values_mut().filter_map(|e| e.task.take()).collect())
        .unwrap_or_default();
    for task in tasks {
        task.abort();
        let _ = task.await;
    }
    // Then what the executor runs in the host for its turns. What they all began is the host's stop's to account for
    // (super::begun: every counted task aborted, the counted work waited for).
    common.executor.stop().await;
}

/// A recovery's outcome as decision 11 records it: what trying again cannot make good (damaged facts, a record that
/// is not the candidate's) is permanent. None when its run has stopped (Held, docs/adr/ADR-031.md correction D rule 2
/// (c)): no failure, nothing to record; its records stay pending for when the run leaves its stop.
fn recovery_outcome(
    recovered: Result<usize, crate::verify::check::CheckError>,
) -> Option<hoh_core::persistence::RecoveryOutcome> {
    use crate::verify::check::CheckError;
    match recovered {
        Ok(recorded) => Some(Ok(recorded)),
        Err(CheckError::Store(PersistError::Held { .. })) => None,
        Err(e) => {
            let permanent = matches!(e, CheckError::Damaged(_) | CheckError::Refused(_));
            Some(Err((permanent, crate::verify::check::described(&e))))
        }
    }
}

/// What ends a tick, or the host's start for verification (docs/adr/ADR-031.md correction D, rule 2 (b); M2T13R-01): a
/// store's failure, which is never a stopped run's Held, or a blocking step whose task ended without its answer. It has
/// no `From<PersistError>`: every store call in the tick says what a stopped run's Held means there — one item of
/// that run skipped ([`Held::item`]) or a call that writes no run's event ([`no_run`]) — so a `?` on a store call
/// does not compile, and a Held never ends the tick.
#[derive(Debug)]
pub(super) enum TickError {
    Store(hoh_core::persistence::hold::Failure),
    /// A call that writes no run's event answered a stopped run's Held: the store's fault, said as one.
    HeldWithoutRun(String),
    /// A blocking step's task ended without its answer.
    Lost(String),
}

impl From<hoh_core::persistence::hold::Failure> for TickError {
    fn from(failure: hoh_core::persistence::hold::Failure) -> TickError {
        TickError::Store(failure)
    }
}

impl std::fmt::Display for TickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TickError::Store(failure) => failure.fmt(f),
            TickError::HeldWithoutRun(said) => {
                write!(f, "a call that writes no run's event answered {said}")
            }
            TickError::Lost(said) => f.write_str(said),
        }
    }
}

impl TickError {
    /// A store that cannot write any more (stopped, busy, full): the tick ends, whatever its item (v13 decision 5,
    /// M2T08R-51).
    fn ends_the_tick(&self) -> bool {
        matches!(
            self,
            TickError::Store(failure) if matches!(
                failure.error(),
                PersistError::WriterStopped | PersistError::Busy(_) | PersistError::Full(_)
            )
        )
    }

    /// A store's error that is not a stopped run's Held (the caller has matched those).
    fn failed(error: PersistError) -> TickError {
        match hoh_core::persistence::hold::Failure::try_from(error) {
            Ok(failure) => TickError::Store(failure),
            Err(held) => TickError::HeldWithoutRun(held.to_string()),
        }
    }
}

/// The runs a store call of this tick found stopped (Held, docs/adr/ADR-031.md correction D rule 2 (b)): their later
/// steps of this tick are skipped.
#[derive(Debug, Default)]
pub(super) struct Held(std::collections::BTreeSet<String>);

impl Held {
    pub(super) fn contains(&self, run: &str) -> bool {
        self.0.contains(run)
    }

    /// The answer of a store call that is one item of the tick and writes for one run at most (a Store method: one
    /// writer transaction, or a run's batches of one step; or [`settle`], one attempt): a stopped run's Held is that
    /// item skipped and its run noted, so the tick's later steps of it skip it too; nothing is said and the tick goes
    /// on with the other items. Any other error ends the tick.
    pub(super) fn item<T>(
        &mut self,
        result: Result<T, PersistError>,
    ) -> Result<Option<T>, TickError> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(PersistError::Held { run, .. } | PersistError::RunStopped { run, .. }) => {
                self.0.insert(run);
                Ok(None)
            }
            Err(e) => Err(TickError::failed(e)),
        }
    }
}

/// The answer of a store call that writes no run's event (a read, a lease's renewal): a stopped run's Held from it
/// would be the store's fault, and ends the tick as one.
pub(super) fn no_run<T>(result: Result<T, PersistError>) -> Result<T, TickError> {
    result.map_err(TickError::failed)
}

/// A blocking step's answer: its task's end, then the store's.
fn joined<T>(
    answer: Result<Result<T, PersistError>, tokio::task::JoinError>,
    what: &str,
) -> Result<T, TickError> {
    no_run(answer.map_err(|e| TickError::Lost(format!("{what} ended: {e}")))?)
}

/// The host's start for verification (docs/adr/ADR-028.md decision 16), before the first tick: every candidate with a
/// record directory, frozen here and not judged unrecoverable, recovered once and recorded (a failure wakes the
/// Commander unless the candidate was superseded, and holds its verifiers); the run directories and request
/// directories of no live attempt removed; then one round sweep.
async fn verification_start(common: &Common) -> Result<(), TickError> {
    let store = &common.shared.store;
    let state = common.shared.root.join(".hoh");
    let evidence = state.join("evidence");
    let recorded: Vec<String> = super::begun::spawn_blocking(move || {
        std::fs::read_dir(evidence)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    })
    .await
    .unwrap_or_default();
    let handle = store.evidence_handle();
    let mut held = Held::default();
    for candidate in &recorded {
        let reader = no_run(store.reader())?;
        let id = candidate.clone();
        let wanted = joined(
            super::begun::spawn_blocking(move || reader.start_recovery_wanted(&id)).await,
            "the start's look-up",
        )?;
        if !wanted {
            continue;
        }
        let Some(outcome) =
            recovery_outcome(crate::verify::check::reconcile(&handle, &state, candidate).await)
        else {
            continue;
        };
        held.item(
            store
                .record_start_recovery(candidate, outcome, common.clock.now())
                .await,
        )?;
    }
    remove_unused(common).await?;
    let waiting = no_run(store.runner_waiting(&common.shared.project_id).await)?;
    let state = common.shared.root.join(".hoh");
    let pending =
        super::begun::spawn_blocking(move || crate::verify::check::pending_candidates(&state))
            .await
            .unwrap_or_default();
    for run in verified_runs(common, &waiting).await? {
        if held.contains(&run) {
            continue;
        }
        held.item(store.reconcile_verification(&run, pending.clone()).await)?;
    }
    // After host.json: a restart can observe this epoch's round sweep before comparing closures (M3B-151).
    use std::io::Write as _;
    let _ = writeln!(
        std::io::stderr(),
        "hoh host: verification reconciled host_epoch={}",
        common.host_epoch
    );
    Ok(())
}

/// The run directories and request directories of no live attempt removed (docs/adr/ADR-028.md decisions 6 and 16).
async fn remove_unused(common: &Common) -> Result<(), TickError> {
    let reader = no_run(common.shared.store.reader())?;
    let live = joined(
        super::begun::spawn_blocking(move || reader.live_attempts()).await,
        "the attempts' look-up",
    )?;
    let (root, runs, project_id) = (
        common.shared.root.clone(),
        common.runs.clone(),
        common.shared.project_id.clone(),
    );
    let _ = super::begun::spawn_blocking(move || {
        super::verifying::remove_unused(&root, &runs, &project_id, &live);
    })
    .await;
    Ok(())
}

/// Run `run`'s due specification review opened at its revision's commit, or recorded waiting for one (once per
/// revision and HEAD; a HEAD already recorded is not looked through again). `None`: the run stopped meanwhile.
async fn open_review(common: &Common, held: &mut Held, run: &str) -> Result<Option<()>, TickError> {
    let store = &common.shared.store;
    let reader = no_run(store.reader())?;
    let wanted = run.to_owned();
    let due = joined(
        super::begun::spawn_blocking(move || reader.spec_review_due(&wanted)).await,
        "the review's look-up",
    )?;
    let Some(due) = due else {
        return Ok(Some(()));
    };
    let reader = no_run(store.reader())?;
    let (root, spec, sha) = (
        common.shared.root.clone(),
        due.spec_id.clone(),
        due.spec_sha256.clone(),
    );
    let found = super::begun::spawn_blocking(move || {
        let head = super::control::git(
            &root,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        )
        .map_or_else(
            |_| "none".to_owned(),
            |h| String::from_utf8_lossy(&h).trim().to_owned(),
        );
        if reader
            .spec_review_waited(&spec, &head)
            .map_err(|e| e.to_string())?
        {
            return Ok(None);
        }
        super::spec::review_commit(&root, &sha).map(Some)
    })
    .await
    .map_err(|e| TickError::Lost(format!("the review's commit look-up ended: {e}")))?;
    let written = match found {
        Ok(None) => Some(false),
        Ok(Some(Ok(commit))) => {
            held.item(store.open_spec_review(run, &due.spec_id, &commit).await)?
        }
        Ok(Some(Err(head))) => {
            held.item(store.spec_review_waiting(run, &due.spec_id, &head).await)?
        }
        Err(e) => {
            // Git could not be read: looked at again next tick.
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "hoh host: run {run}'s review commit: {e}"
            );
            Some(false)
        }
    };
    Ok(written.map(drop))
}

/// The runs whose verification is reconciled (docs/adr/ADR-028.md decision 11): those the runner paces, those pausing
/// or being cancelled, and the cancelled ones whose rounds are still open (M2T16R-53).
async fn verified_runs(
    common: &Common,
    waiting: &hoh_core::persistence::Waiting,
) -> Result<Vec<String>, TickError> {
    let reader = no_run(common.shared.store.reader())?;
    let project = common.shared.project_id.clone();
    let cancelled = joined(
        super::begun::spawn_blocking(move || reader.cancelled_with_open_rounds(&project)).await,
        "the runs' look-up",
    )?;
    let mut runs: Vec<String> = Vec::new();
    for run in waiting
        .runs
        .iter()
        .chain(&waiting.pausing)
        .chain(&waiting.cancelling)
        .chain(&cancelled)
    {
        if !runs.contains(run) {
            runs.push(run.clone());
        }
    }
    Ok(runs)
}

/// Read the project's compat manifest into `registry` (deleting what a publication that crashed left beside it); one
/// that cannot be read or is not schema-valid is held as empty and recorded as a `compat.manifest_unreadable` event of
/// this host epoch (docs/adr/ADR-030.md decision 10).
async fn open_manifest(common: &Common, registry: &Arc<super::agents::Registry>) {
    let (opening, root) = (registry.clone(), common.shared.root.clone());
    let said = super::begun::spawn_blocking(move || opening.open_manifest(&root))
        .await
        .ok()
        .flatten();
    let Some(said) = said else {
        return;
    };
    let project_id = &common.shared.project_id;
    let recorded = common
        .shared
        .store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: project_id.clone(),
                event_id: hoh_core::ids::child_id(
                    project_id,
                    &format!("compat-manifest-unreadable/{}", common.host_epoch),
                ),
                run_id: None,
                kind: said.kind,
                payload: json!({"host_epoch": common.host_epoch, "detail": said.detail}),
            }],
            ..Commit::default()
        })
        .await;
    if let Err(e) = recorded {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "hoh host: the compat manifest is not used ({}): {e}",
            said.detail
        );
    }
}

/// The registry's own loop (docs/adr/ADR-022.md decision 10): every tick it looks at the agents the runner wants, off
/// the async workers; a probe may take its while, but neither a tick nor the host's stop waits for it. After each look
/// it drives the compat suites (docs/adr/ADR-030.md decision 10), one at a time; at the stop the one open is abandoned.
async fn registry_watch(
    registry: Arc<super::agents::Registry>,
    mut suites: super::suites::Suites,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        let looking = registry.clone();
        // Not left behind on a stop: the registry's stop ends the probe, and the host waits for it (M2T07R-202).
        let _ = super::begun::spawn_blocking(move || looking.refresh()).await;
        if *stop.borrow() {
            break;
        }
        suites.step(&registry).await;
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            () = tokio::time::sleep(TICK) => {}
            _ = stop.changed() => break,
        }
    }
    suites.abandon().await;
}

async fn tick(
    common: &Arc<Common>,
    context: &Context,
    renewed: &mut Instant,
    held_back: &mut BTreeMap<String, (Instant, String)>,
) -> Result<(), TickError> {
    let store = &common.shared.store;
    let project_id = common.shared.project_id.clone();
    let now = common.clock.now();
    // The runs a store call of this tick found stopped (Held): their later steps of this tick are skipped.
    let mut held = Held::default();
    // Expired leases first, so the rounds below can grant their slots again (ADR-019 decision 7).
    for row in no_run(store.reconcile_scan(&project_id, now).await)? {
        let waiting = held_back
            .get(&row.attempt_id)
            .is_some_and(|(at, _)| at.elapsed() < common.settings.retry);
        // An attempt being cancelled is the cancel's to end (docs/adr/ADR-021.md decision 8c).
        if !row.lease_expired || waiting || row.cancel_requested {
            continue;
        }
        let id = row.attempt_id.clone();
        let entry = common.inflight.lock().ok().and_then(|mut f| f.remove(&id));
        let last = held_back.get(&id).map(|(_, seen)| seen.clone());
        match held
            .item(settle(common, &id, entry, "lease_expired", last.as_deref(), None).await)?
            .flatten()
        {
            Some((Disposition::Unreaped, seen)) => {
                held_back.insert(id, (Instant::now(), seen));
            }
            _ => {
                held_back.remove(&id);
            }
        }
    }
    if renewed.elapsed() >= RENEW {
        // Only attempts whose task still runs: one that ended (or failed) keeps no lease alive (M2T05R-102, -150).
        let running: Vec<String> = common
            .inflight
            .lock()
            .map(|f| {
                f.iter()
                    .filter(|(_, e)| e.task.as_ref().is_some_and(|t| !t.is_finished()))
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        no_run(store.renew_leases(running, now).await)?;
        *renewed = Instant::now();
    }
    let waiting = no_run(store.runner_waiting(&project_id).await)?;
    // The product's agents as the registry last saw them: it looks at the ones the team, the bindings and their
    // fallbacks name in its own task (registry_watch), so no probe holds up a tick (docs/adr/ADR-022.md decision 10).
    let registry = common.executor.registry();
    let availability = match &registry {
        Some(registry) => {
            let named: std::collections::BTreeSet<String> = waiting
                .agents
                .iter()
                .cloned()
                .chain(waiting.staffing.iter().map(|s| s.agent.clone()))
                .collect();
            registry.want(&named);
            registry.availability()
        }
        None => hoh_core::persistence::Availability::default(),
    };
    // Team changes behind the project's revision (decision 8), and resource upgrades with an idle role (CR-026 C14),
    // before any pace or round. Busy resource-only changes pause dispatch without a checkpoint transaction each tick;
    // a team change to an unavailable agent is refused, one to an agent not looked at yet waits.
    for run in &waiting.team_behind {
        held.item(store.team_checkpoint(run, availability.clone()).await)?;
    }
    // Staffing (docs/adr/ADR-030.md decision 1), where the binder was: after the checkpoints, before the first inputs,
    // the reconcile, the paces and the rounds, so they read the bindings it wrote; every binding judged against one
    // snapshot of the registry, taken now, and the same snapshot is this tick's for the paces (whether a vacant role is
    // dispatchable again, decision 7), the supervisor and the allocation (its observations, decisions 1 and 11). And
    // what each role of the team needs (ADR-022 decisions 9 and 10). A host without a registry has none of them.
    let mut context = context.clone();
    let mut staffed = false;
    if let Some(registry) = &registry {
        // No attempt's end between its latch and its commit (`Common::latching`).
        let _latching = common.latching.lock().await;
        let snapshot = registry.snapshot(common.host_epoch);
        context.observations = Some(snapshot.observations.clone());
        context.staffing = Some(snapshot.clone());
        staffed = super::agents::staff(
            store,
            &common.shared.root,
            &snapshot,
            waiting.staffing.clone(),
            &mut held,
        )
        .await?;
        context.required_capabilities = waiting
            .roles
            .iter()
            .map(|(role, contract)| {
                (
                    role.clone(),
                    super::agents::required(role, contract.as_deref()),
                )
            })
            .collect();
    }
    common.shared.hooks.runner(RunnerPoint::AfterStaffing);
    // The new holders' first inputs (docs/adr/ADR-024.md decision 4): a notice its binding has passed is superseded,
    // never delivered; one of the binding's own epoch goes to its session once staffing granted it, and is settled
    // when the executor has it (at least once: a crash before the settle gives it again). Seen as the bindings are
    // after this tick's checkpoints and staffing, the writers of a run's bindings once it is started: a notice taken
    // from the look before them could be one a checkpoint or a switch just passed (M2T17R-01); with no checkpoint due
    // and no staffing write this tick, the look before them is the bindings as they are.
    let session_starts = if waiting.team_behind.is_empty() && !staffed {
        waiting.session_starts.clone()
    } else {
        no_run(store.session_starts(&project_id).await)?
    };
    for start in &session_starts {
        if start.current_epoch > start.role_epoch {
            held.item(store.supersede_session_start(&start.message_id).await)?;
            continue;
        }
        let Some(session) = &start.session_id else {
            continue;
        };
        let answer = tokio::time::timeout(OPEN_SESSION, common.executor.open_session(start)).await;
        let failure = match answer {
            Ok(Ok(Ok(()))) => {
                held.item(
                    store
                        .deliver_session_start(&start.message_id, session)
                        .await,
                )?;
                continue;
            }
            Ok(Ok(Err(e))) => e,
            Ok(Err(_)) => "the executor dropped the request".to_owned(),
            Err(_) => format!("no answer within {OPEN_SESSION:?}"),
        };
        // Seen in the run's events, once, not only on stderr: the role waits for its first input (M2T17R-150).
        if held
            .item(
                store
                    .session_start_undelivered(&start.message_id, &failure)
                    .await,
            )?
            .is_none()
        {
            continue;
        }
        if common
            .undelivered
            .lock()
            .is_ok_and(|mut said| said.insert(start.message_id.clone()))
        {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "hoh host: the {} session {session} did not take its first input ({}): {failure}",
                start.role,
                start.message_id
            );
        }
    }
    // The time taken afresh for each pace and each round, never one from before an awaited step (a settle, the
    // writer's queue): a round after the deadline dispatches nothing (M2T19R-04); with the team's capabilities.
    let at = || Context {
        now: Some(common.clock.now()),
        wall: Some(common.clock.wall()),
        ..context.clone()
    };
    // Each run's verification first (docs/adr/ADR-028.md decision 11): rounds closed, failures taken by their owners,
    // source tasks moved on, before the pace and the rounds see them; rounds wait for their candidates' pending
    // records.
    let state = common.shared.root.join(".hoh");
    let pending =
        super::begun::spawn_blocking(move || crate::verify::check::pending_candidates(&state))
            .await
            .unwrap_or_default();
    // The pending records of a candidate still under a round are recovered first, and a candidate held by a failed
    // recovery is tried again even with none left; each failure is recorded and judged (a permanent one at once,
    // transient ones after 3 over 10 minutes, decisions 11 and 16).
    let handle = store.evidence_handle();
    let reader = no_run(store.reader())?;
    let unrecovered = joined(
        super::begun::spawn_blocking(move || reader.unrecovered_candidates()).await,
        "the recovery's look-up",
    )?;
    for candidate in pending.union(&unrecovered) {
        let reader = no_run(store.reader())?;
        let id = candidate.clone();
        // Due, and past its last failure's backoff (decision 11, M2T16D-1251).
        let (due, not_before) = joined(
            super::begun::spawn_blocking(move || {
                Ok::<_, PersistError>((reader.recovery_due(&id)?, reader.recovery_not_before(&id)?))
            })
            .await,
            "the recovery's look-up",
        )?;
        if !due || not_before.is_some_and(|t| common.clock.now() < t) {
            continue;
        }
        let Some(outcome) = recovery_outcome(
            crate::verify::check::reconcile(&handle, &common.shared.root.join(".hoh"), candidate)
                .await,
        ) else {
            continue;
        };
        held.item(
            store
                .record_recovery(candidate, outcome, common.clock.now())
                .await,
        )?;
    }
    for run in verified_runs(common, &waiting).await? {
        if held.contains(&run) {
            continue;
        }
        held.item(store.reconcile_verification(&run, pending.clone()).await)?;
    }
    // Run directories and request directories no live attempt uses, whichever path ended theirs (a cancel's included,
    // M2T16R-54): removed, off the async threads.
    remove_unused(common).await?;
    for run in &waiting.paced {
        // The run as a whole first: woken when a retry is due, parked, blocked or stopped (ADR-020 decisions 4, 5, 7);
        // in the Commander's stages, its budget only (docs/adr/ADR-031.md correction C).
        if held.contains(run) || held.item(store.pace_run(run, at()).await)?.is_none() {
            continue;
        }
        // SetMode's safe point, only for a run whose mode change is pending (M3F-03): any other run's step would be a
        // writer transaction that changes nothing. A change made pending after `waiting` was read is the next tick's;
        // until then the dispatch admission reads the pending change in its own transaction (admission.rs).
        if waiting.mode_changes.contains(run) && held.item(store.mode_step(run).await)?.is_none() {
            continue;
        }
        if held.item(store.draft_step(run, false).await)?.is_none() {
            continue;
        }
        let reader = no_run(store.reader())?;
        let wanted = run.clone();
        let discovering = joined(
            super::begun::spawn_blocking(move || reader.draft_discovery_due(&wanted)).await,
            "draft discovery snapshot",
        )?;
        if discovering {
            let root = common.shared.root.clone();
            let hooks = common.shared.hooks.clone();
            let wanted = run.clone();
            let discovered = super::begun::spawn_blocking(move || {
                super::drafting::discover(&root, &wanted, hooks.as_ref())
            })
            .await
            .map_err(|e| TickError::failed(PersistError::Storage(e.to_string())))?;
            if let Err(why) = discovered {
                return Err(TickError::failed(PersistError::Storage(why)));
            }
            if held.item(store.draft_step(run, true).await)?.is_none() {
                continue;
            }
        }
        if held.item(store.dispatch_draft(run, at()).await)?.is_none() {
            continue;
        }
        // Its readiness before its rounds (REQ-031 behaviour 5 and 7, docs/adr/ADR-035.md decisions 4 and 8): a
        // planned task that is not ready is BLOCKED before a round could take it; a SPECIFYING run that is ready
        // moves to READY.
        if held.item(store.settle_readiness(run).await)?.is_none() {
            continue;
        }
        // Its revision's specification review when one is due (REQ-031 behaviour 3): opened at the revision's commit
        // before the rounds dispatch it, or recorded waiting for one (docs/adr/ADR-035.md decision 5).
        if open_review(common, &mut held, run).await?.is_none() {
            continue;
        }
        while let Some(round) = held.item(store.schedule_round(run, at()).await)?
            && round.dispatched.is_some()
        {}
    }
    // The supervisor (docs/adr/ADR-025.md decisions 2, 3, 5 and 8): each run's step (its triggers, its Commander's
    // availability, its turns' outputs), a Commander turn for an owed wake, then the turns to stop now. The registry's
    // looks, by their identity, judge whether a Commander's agent is there (decision 5): the tick's snapshot's
    // (docs/adr/ADR-030.md decision 1), whose `verified` holds only while the registry still has the snapshot's fact
    // as each step begins (decision 11, the note of 2026-11-17): a Commander's agent that changed since the snapshot,
    // the steps between them taking their while, has its owed wakes deferred and given no turn its start would refuse.
    let supervising = || {
        let mut now = at();
        if let (Some(registry), Some(snapshot)) = (&registry, &context.staffing) {
            now.observations = Some(registry.still_verified(snapshot));
        }
        now
    };
    for run in &waiting.supervised {
        if held.contains(run) {
            continue;
        }
        // A run's failing step is its own: said once, and the tick goes on with the other runs, the allocation and
        // the dispatches; a store that cannot write ends the tick (v13 decision 5, M2T08R-51). A stopped run's step is
        // no failure (Held, docs/adr/ADR-031.md correction D): not recorded, not said.
        match held.item(store.supervise(run, supervising()).await) {
            Ok(_) => {}
            Err(e) if e.ends_the_tick() => return Err(e),
            Err(e) => {
                // Seen in the run's events too, once per error (v15, M2T08R-152); its own failure only said; a run
                // that stopped meanwhile records nothing (Held).
                if let Err(failed) = held.item(store.supervision_failed(run, &e.to_string()).await)
                {
                    use std::io::Write as _;
                    let _ = writeln!(
                        std::io::stderr(),
                        "hoh host: recording the failed supervisor step of run {run}: {failed}"
                    );
                }
                let said = format!("{run}: {e}");
                if common
                    .unsupervised
                    .lock()
                    .is_ok_and(|mut seen| seen.insert(said.clone()))
                {
                    use std::io::Write as _;
                    let _ = writeln!(
                        std::io::stderr(),
                        "hoh host: the supervisor step of run {said}"
                    );
                }
            }
        }
    }
    // The allocation judges by the same looks (docs/adr/ADR-025.md v14 decision 5).
    held.item(store.allocate_supervision(&project_id, supervising()).await)?;
    // The turns to stop: one transaction, which writes the stopped turns' events (a run that stopped meanwhile is
    // Held, the others' stops come at the next tick).
    let stops = held
        .item(store.supervision_stops(&project_id, supervising()).await)?
        .unwrap_or_default();
    for stop in stops {
        if stop.state == "PREPARED" {
            held.item(
                store
                    .withdraw_turn(&stop.attempt_id, common.clock.now())
                    .await,
            )?;
            continue;
        }
        let waiting_out = held_back
            .get(&stop.attempt_id)
            .is_some_and(|(at, _)| at.elapsed() < common.settings.retry);
        if waiting_out {
            continue;
        }
        let entry = common
            .inflight
            .lock()
            .ok()
            .and_then(|mut f| f.remove(&stop.attempt_id));
        let last = held_back
            .get(&stop.attempt_id)
            .map(|(_, seen)| seen.clone());
        let settled = held.item(
            settle(
                common,
                &stop.attempt_id,
                entry,
                stop.reason,
                last.as_deref(),
                None,
            )
            .await,
        )?;
        match settled.flatten() {
            Some((Disposition::Unreaped, seen)) => {
                held_back.insert(stop.attempt_id.clone(), (Instant::now(), seen));
            }
            _ => {
                held_back.remove(&stop.attempt_id);
            }
        }
    }
    for (message_id, _) in &waiting.started {
        held.item(store.ack_notice(message_id).await)?;
    }
    // Dispatches made by these rounds are taken on the next tick (their commit wakes the loop).
    for notice in waiting.dispatches {
        let id = notice.attempt_id.clone();
        let work = Work {
            project_id: common.shared.project_id.clone(),
            run_id: notice.run_id.clone(),
            task_id: notice.task_id.clone(),
            attempt_id: id.clone(),
            role: notice.role.clone(),
            effect_key: work_key(&id),
            assignment: notice.assignment.clone(),
            run_dir: None,
            helpers: None,
        };
        let Ok(mut inflight) = common.inflight.lock() else {
            continue;
        };
        if inflight.contains_key(&id) {
            continue;
        }
        // Counted under the host's Begun with what it starts, and aborted at the host's stop if still running.
        let task = super::begun::spawn({
            let common = common.clone();
            let work = work.clone();
            let id = id.clone();
            async move {
                let result = attempt(&common, work.clone(), notice).await;
                // An error is settled at once, its entry still there so no tick takes it meanwhile (M2T05R-260);
                // however it ends, its entry then goes (no lease is renewed for it any more; a settle that failed is
                // left to its lease's expiry, M2T05R-102, -150).
                // A stopped run's write is no failure of the attempt (Held, docs/adr/ADR-031.md correction D): no
                // runner_error settle.
                if let Err(e) = result.or_else(|e| {
                    hoh_core::persistence::hold::Failure::try_from(e).map_or(Ok(()), Err)
                }) {
                    use std::io::Write as _;
                    let _ = writeln!(std::io::stderr(), "hoh host: an attempt of the runner: {e}");
                    let entry = Entry { work, task: None };
                    // Its run stopped meanwhile: nothing to settle and nothing to say (Held).
                    if let Err(e) = settle(&common, &id, Some(entry), "runner_error", None, None)
                        .await
                        .or_else(|e| {
                            hoh_core::persistence::hold::Failure::try_from(e).map_or(Ok(None), Err)
                        })
                    {
                        let _ = writeln!(std::io::stderr(), "hoh host: the settle of {id}: {e}");
                    }
                }
                if let Ok(mut f) = common.inflight.lock() {
                    f.remove(&id);
                }
            }
        });
        inflight.insert(
            id,
            Entry {
                work,
                task: Some(task),
            },
        );
    }
    // The stall detector last (docs/adr/ADR-031.md design correction C): each supervised run in a working state (as its
    // own transaction finds it, the pace may have put it back in one) looked at once, after the pace, the rounds, the
    // verification, the supervisor, the allocation, the stops and the dispatches of this tick, each in a writer job of
    // its own.
    for run in &waiting.stall {
        if held.contains(run) {
            continue;
        }
        held.item(store.detect_stall(run, pending.clone(), at()).await)?;
    }
    Ok(())
}

/// One look of `work`'s inactivity watchdog (docs/adr/ADR-022.md decision 19), its leader `leader` (pid and start
/// time): its output and, when it had none since the last look, its tool processes, read on a blocking thread; what
/// changed recorded as an event of its run, only while the attempt runs with no cancel begun (WD-01, WD-52). The watch
/// for the next look, or none once it no longer watches: the attempt no longer runs, a cancel began, its run stopped,
/// or the look was lost.
async fn inactivity(
    common: &Arc<Common>,
    work: &Work,
    watch: Option<Watch>,
    leader: (u32, Option<u64>),
    launcher: Option<Launcher>,
    pressure: Option<hoh_agents::public_stream::Backpressure>,
) -> Option<Watch> {
    let mut watch = watch?;
    let executor = common.executor.clone();
    let held = work.clone();
    // Each look judges afresh, by the launcher record the runner holds and the live source (DC-FLAKE35).
    let lineage = super::processes::lineage_for(
        common.shared.me.as_ref(),
        &work.project_id,
        &work.attempt_id,
        launcher,
        HostSource::of(&common.shared),
    );
    let root = common
        .shared
        .hooks
        .proc_root()
        .unwrap_or_else(|| std::path::PathBuf::from("/proc"));
    #[cfg(debug_assertions)]
    let hooks = common.shared.hooks.clone();
    let (mut watch, change, at) = super::begun::spawn_blocking(move || {
        #[cfg(debug_assertions)]
        let (tool, scan) = (std::cell::Cell::new(None), std::cell::Cell::new(None));
        let at = Instant::now();
        let bytes = executor.output_bytes(&held);
        let delay = pressure.map_or_else(|| executor.local_backpressure(&held), |p| p.snapshot());
        let change = watch.look_with_backpressure(at, bytes, delay, || {
            let tools = super::processes::tools(&root, leader, &held.marker(), lineage.as_ref());
            #[cfg(debug_assertions)]
            tool.set(Some(match tools {
                super::processes::Tools::Running => Some(true),
                super::processes::Tools::Absent => Some(false),
                super::processes::Tools::Unknown => None,
            }));
            #[cfg(debug_assertions)]
            scan.set(super::processes::scanned());
            tools
        });
        #[cfg(debug_assertions)]
        hooks.watchdog_look(
            &held.attempt_id,
            &super::WatchdogLook {
                at,
                bytes,
                blocked: delay,
                tool: tool.get(),
                scan: scan.get(),
            },
        );
        (watch, change, at)
    })
    .await
    .ok()?;
    let Some(change) = change else {
        return Some(watch);
    };
    let id = &work.attempt_id;
    let millis = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
    let (name, kind, payload) = match change {
        Change::Inactive { episode, since } => (
            format!("watchdog/{episode}/inactive"),
            hoh_core::kinds::ProducedEventKind::AttemptInactive,
            json!({"attempt_id": id, "episode": episode, "since_ms": millis(since),
                "quiet_ms": millis(common.watchdog.quiet), "tool_running": false}),
        ),
        Change::Cleared { episode, after } => (
            format!("watchdog/{episode}/cleared"),
            hoh_core::kinds::ProducedEventKind::AttemptInactiveCleared,
            json!({"attempt_id": id, "episode": episode, "inactive_ms": millis(after)}),
        ),
    };
    let written = common
        .shared
        .store
        .runner_watched(
            id,
            NewEvent {
                intent: Intent::Progress,
                project_id: common.shared.project_id.clone(),
                event_id: hoh_core::ids::child_id(id, &name),
                run_id: Some(work.run_id.clone()),
                kind,
                payload,
            },
        )
        .await;
    match written {
        Ok(true) => {
            watch.recorded(change, at);
            Some(watch)
        }
        // The attempt no longer runs, or a cancel began: nothing of it is recorded any more.
        Ok(false) => None,
        // Its run stopped: nothing of it is recorded any more.
        Err(PersistError::Held { .. } | PersistError::RunStopped { .. }) => None,
        Err(e) => {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "hoh host: the inactivity watchdog of {id}: {e}"
            );
            Some(watch)
        }
    }
}

/// Which texts [`carry_inputs`] sends as files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Texts {
    /// Those the prompt plan sends as files ([`super::input_transport::prompt_plan`]).
    Planned,
    /// Those, and every other one a file makes a shorter prompt line: the packer refused the planned prompt over its
    /// run's context budget.
    Shortest,
}

/// What became of an attempt's reserved inputs' texts (AC-015-03).
enum Carried {
    /// Ready for the prompt: each text inline, or replaced by the reference of its file; `shortenable` when a text
    /// went inline that a file would make shorter.
    Ready { shortenable: bool },
    /// The attempt must not start: `detail` is its transient end, and `rejected` names an input the attempt's
    /// reservation rejects by `reason` first (nothing of it was sent).
    Refused {
        detail: String,
        rejected: Option<(String, String)>,
    },
}

/// The texts of attempt `id`'s reserved `inputs` as its prompt carries them (AC-015-03; CR-028 §4): a text the
/// adapter's frame budget sends inline in its prompt line stays ([`super::input_transport::prompt_plan`]; with
/// [`Texts::Shortest`], only when a file would not make its line shorter); any other is written to a file in the
/// attempt's readable root and replaced by its reference. The store's low-space preflight runs before the file is
/// written: on low space the attempt ends as transient and the input is released back to QUEUED with its
/// STORAGE_LOW_SPACE diagnostic (never DELIVERED or APPLIED). A file that cannot be read back, or is not the text's,
/// rejects the input by name.
async fn carry_inputs(
    common: &Arc<Common>,
    id: &str,
    agent: Option<&str>,
    inputs: &mut [serde_json::Value],
    texts: Texts,
) -> Carried {
    use super::input_transport::{Refused, Sent};
    use hoh_agents::input_budget::Plan;
    let store = &common.shared.store;
    let project = &common.shared.root;
    let mut shortenable = false;
    for input in inputs.iter_mut() {
        let (Some(input_id), Some(text)) = (input["input_id"].as_str(), input["text"].as_str())
        else {
            continue;
        };
        let plan = match super::input_transport::prompt_plan(agent, input) {
            Plan::Inline if super::input_transport::shorter_as_file(project, id, input) => {
                shortenable = true;
                if texts == Texts::Shortest {
                    Plan::File
                } else {
                    Plan::Inline
                }
            }
            plan => plan,
        };
        let sent = super::input_transport::send(store, project, id, plan, input_id, text).await;
        let file = match sent {
            Ok(Sent::Inline) => None,
            Ok(Sent::Deferred) => {
                return Carried::Refused {
                    detail: format!(
                        "STORAGE_LOW_SPACE: the file of input {input_id} is not written yet; it stays QUEUED"
                    ),
                    rejected: None,
                };
            }
            Ok(Sent::File {
                reference,
                path,
                bytes,
                sha256,
            }) => Some(super::input_transport::InputFile {
                reference,
                path,
                bytes,
                sha256,
            }),
            Err(Refused::Store(e)) => {
                return Carried::Refused {
                    detail: format!("its input file's preflight: {e}"),
                    rejected: None,
                };
            }
            Err(Refused::Write { path, error }) => {
                return Carried::Refused {
                    detail: format!(
                        "its input file {} could not be written: {error}",
                        path.display()
                    ),
                    rejected: None,
                };
            }
            Err(refused) => {
                return Carried::Refused {
                    detail: format!("{}: {refused}", refused.reason()),
                    rejected: Some((input_id.to_owned(), refused.reason())),
                };
            }
        };
        let Some(file) = file else {
            continue;
        };
        // The file's last check before the prompt is packed for it.
        let carried = super::input_transport::carried_as_file(input, &file);
        // Debug builds only: the test seam the steer path has too (Host::debug_before_input_file_verify), before
        // the read-back.
        #[cfg(debug_assertions)]
        if let Some(hook) = common
            .shared
            .input_file_before_verify
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            hook(&file.path);
        }
        let checked =
            super::begun::spawn_blocking(move || super::input_transport::verify(&file)).await;
        match checked {
            Ok(Ok(())) => {
                *input = carried;
            }
            Ok(Err(refused)) => {
                return Carried::Refused {
                    detail: format!("{}: {refused}", refused.reason()),
                    rejected: Some((input_id.to_owned(), refused.reason())),
                };
            }
            Err(e) => {
                return Carried::Refused {
                    detail: format!("its input file could not be checked: {e}"),
                    rejected: None,
                };
            }
        }
    }
    Carried::Ready { shortenable }
}

/// One attempt from its dispatch to its end.
async fn attempt(
    common: &Arc<Common>,
    work: Work,
    notice: DispatchNotice,
) -> Result<(), PersistError> {
    let store = &common.shared.store;
    let hooks: &dyn HostHooks = common.shared.hooks.as_ref();
    let id = notice.attempt_id.clone();
    // Its lower bound, read before anything starts for it (its review's or verifier's checkout, its draft's git init),
    // with who launches it: its launcher record (DC-FLAKE35, docs/adr/ADR-021.md decision 8d).
    let launcher = common
        .shared
        .me
        .as_ref()
        .map(|me| me.launcher(super::processes::floor_now()));
    hooks.runner_of(RunnerPoint::BeforeSend, &id);
    let ack = common.executor.deliver(&work);
    hooks.runner_of(RunnerPoint::AfterSend, &id);
    if !matches!(ack.await, Ok(Ok(()))) {
        // Not taken: the notice stays PENDING and its attempt PREPARED, so it is delivered again.
        return Ok(());
    }
    hooks.runner_of(RunnerPoint::AfterAck, &id);
    if !store
        .runner_received(notice.clone(), common.clock.now())
        .await?
    {
        return Ok(());
    }
    let key = work.effect_key.clone();
    if work.assignment.spec_draft
        && let Err(why) = super::drafting::prepare(store, &common.shared.root, &work).await
    {
        let ending = common.failed(why);
        // Preparation may already have started git-init. Preserve the workspace with
        // its ending so an unknown effect can stop the writer without losing evidence.
        let id = id.as_str();
        finished(common, id, None, ending, |ending| {
            super::control::recorded_end(&common.shared.root, move |workspace| {
                let mut ending = ending.clone();
                ending.observed.workspace = workspace;
                store.runner_finished(id, ending)
            })
        })
        .await?;
        return Ok(());
    }

    // A verifier's handoff package kept as an object before its process starts: its RUNNING commit delivers it
    // (docs/adr/ADR-028.md decision 9). Not kept, nothing starts: the attempt fails for another.
    let handoff_package = match work.assignment.handoff.clone() {
        Some(handoff) => {
            let root = common.shared.root.clone();
            let (min_free, avail) = (
                common.shared.store.min_free_bytes(),
                common.shared.store.public_available_bytes(),
            );
            let kept = super::begun::spawn_blocking(move || {
                keep_handoff(&root, &handoff, min_free, avail)
            })
            .await
            .unwrap_or_else(|e| Err(format!("its keeping ended: {e}")));
            match kept {
                Ok(kept) => Some(Box::new(kept)),
                Err(why) => {
                    let ending = common.failed(format!(
                        "HANDOFF_UNAVAILABLE: its package could not be kept: {why}"
                    ));
                    finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
                    return Ok(());
                }
            }
        }
        None => None,
    };
    // A verifier's run directory: the candidate's checkout outside the project, prepared and checked before anything
    // starts; not prepared, nothing starts (docs/adr/ADR-028.md decision 6).
    let verifier = match &work.assignment.handoff {
        Some(handoff) => {
            let candidate = handoff.package.candidate.as_ref().map(|c| c.id.as_str());
            match super::verifying::prepare(
                store,
                &common.shared.root,
                &common.runs,
                (&work.project_id, &id, &work.role),
                candidate,
            )
            .await?
            {
                Ok(v) => Some(v),
                Err(why) => {
                    let ending = super::verifying::unprepared(common.failed(String::new()), why);
                    finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
                    return Ok(());
                }
            }
        }
        None => None,
    };
    // A specification review's run directory: its revision's commit checked out outside the project (REQ-031
    // behaviour 3, docs/adr/ADR-035.md decision 5); not prepared, nothing starts.
    let review = match (&verifier, work.role.as_str()) {
        (None, "reviewer") => {
            let reader = store.reader()?;
            let task = work.task_id.clone();
            super::begun::spawn_blocking(move || reader.spec_review_work(&task))
                .await
                .map_err(|e| PersistError::Storage(format!("the review's look-up ended: {e}")))??
        }
        _ => None,
    };
    let review_dir = match &review {
        Some(r) => {
            let dir = crate::verify::rundir::dir_of(&common.runs, &work.project_id, &id);
            let (project, held, commit, sha, marker) = (
                common.shared.root.clone(),
                dir.clone(),
                r.git_commit.clone(),
                r.spec_sha256.clone(),
                work.marker(),
            );
            // Its git carries the attempt's marker: one a killed host left in the checkout is stopped by the next
            // start's reconcile before the directory is removed.
            let prepared = super::begun::spawn_blocking(move || {
                super::control::as_attempt(&marker, || {
                    crate::verify::rundir::prepare_commit(&project, &held, &commit, &sha)
                })
            })
            .await
            .unwrap_or_else(|e| Err(crate::verify::rundir::Unprepared::Io(e.to_string())));
            match prepared {
                Ok(()) => Some(dir),
                Err(e) => {
                    crate::verify::rundir::remove_off_thread(dir).await;
                    let mut ending = common.failed(format!("RUN_DIR_REFUSED: {e}"));
                    if matches!(e, crate::verify::rundir::Unprepared::Refused(_)) {
                        ending.class = FailureClass::Decision;
                    }
                    finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
                    return Ok(());
                }
            }
        }
        None => None,
    };
    let remove_run_dir = || async {
        if let Some(v) = &verifier {
            crate::verify::rundir::remove_off_thread(v.dir.clone()).await;
        }
        if let Some(dir) = &review_dir {
            crate::verify::rundir::remove_off_thread(dir.clone()).await;
        }
    };
    // On a blocking thread: the product's executor writes the turn's packed objects before it starts the process
    // (docs/adr/ADR-026.md decision 6).
    let executor = common.executor.clone();
    let mut held = work.clone();
    held.run_dir = verifier
        .as_ref()
        .map(|v| v.dir.clone())
        .or_else(|| review_dir.clone());
    // The existing request helpers, provisioned before working attempts start (ADR-028, ADR-037).
    let helpers = match &verifier {
        Some(v) => {
            let (root, attempt) = (common.shared.root.clone(), id.clone());
            let plan_sha = v.sealed.manifest.test_plan.sha256.clone();
            let grace = common.settings.term_grace + common.settings.kill_grace;
            let written = super::begun::spawn_blocking(move || {
                // Its run-check waits for the frozen plan's longest check and the stop's grace (decision 7).
                let plan: serde_json::Value = hoh_core::objects::get(&root, &plan_sha)
                    .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))?;
                let wait = super::requests::check_wait(&plan, grace);
                super::requests::write_helpers(&root, &attempt, wait).map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match written {
                Ok(helpers) => Some(helpers),
                Err(why) => {
                    let ending =
                        common.failed(format!("HELPERS_UNAVAILABLE: its request helpers: {why}"));
                    finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
                    remove_run_dir().await;
                    return Ok(());
                }
            }
        }
        None => {
            let (root, attempt) = (common.shared.root.clone(), id.clone());
            let written = super::begun::spawn_blocking(move || {
                super::requests::write_helpers(&root, &attempt, 60)
            })
            .await;
            match written {
                Ok(Ok(helpers)) => Some(helpers),
                error => {
                    let ending = common.failed(format!("HELPERS_UNAVAILABLE: {error:?}"));
                    finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
                    return Ok(());
                }
            }
        }
    };
    held.helpers = helpers.clone();
    let reserved = store
        .route_input(hoh_core::persistence::InputRouting::Take {
            attempt: id.clone(),
        })
        .await?
        .inputs;
    // Each reserved input's text goes to the prompt inline or as the reference of a file in the attempt's readable
    // root (AC-015-03): [`carry_inputs`]. A prompt its packer refuses over the run's context budget is carried again
    // once with every text a file shortens as a file (T07S5H-200): an inline text never ends its attempt on the
    // budget while a file would have fitted.
    let agent = held.assignment.agent.clone();
    let mut texts = Texts::Planned;
    let start = loop {
        held.assignment.inputs = reserved.clone();
        let shortenable = match carry_inputs(
            common,
            &id,
            agent.as_deref(),
            &mut held.assignment.inputs,
            texts,
        )
        .await
        {
            Carried::Ready { shortenable } => shortenable,
            Carried::Refused { detail, rejected } => {
                if let Some((input_id, reason)) = rejected {
                    store
                        .route_input(hoh_core::persistence::InputRouting::Finish {
                            input_id,
                            attempt: id.clone(),
                            outcome: hoh_core::persistence::InputOutcome::Rejected(reason),
                        })
                        .await?;
                }
                let ending = common.failed(detail);
                finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
                remove_run_dir().await;
                return Ok(());
            }
        };
        let (executor, work) = (executor.clone(), held.clone());
        let start = super::begun::spawn_blocking(move || executor.start(&work))
            .await
            .unwrap_or_else(|e| Err(Refusal::from(format!("its start was lost: {e}"))));
        match start {
            // The product's packer: the prompt's mandatory items over its run's budget (docs/adr/ADR-026.md
            // decision 9); nothing was started or kept.
            Err(refusal)
                if refusal.reason == "CONTEXT_BUDGET_TOO_SMALL"
                    && texts == Texts::Planned
                    && shortenable =>
            {
                texts = Texts::Shortest;
            }
            start => break start,
        }
    };
    let mut started = match start {
        Ok(started) => started,
        Err(refusal) => {
            // Nothing ran: its work stays PREPARED, the attempt fails from STARTING by the refusal's class (its task
            // READY again for a transient one).
            let mut ending = common.failed(refusal.reason.clone());
            ending.class = refusal.class;
            if let Some(detail) = refusal.detail {
                ending.observed.events.push((
                    "start-refused".to_owned(),
                    hoh_core::kinds::ProducedEventKind::AttemptStartRefused,
                    serde_json::json!({"attempt_id": id, "reason": refusal.reason, "detail": detail,
                        "details": refusal.details}),
                ));
            }
            finished(common, &id, None, ending, |e| store.runner_finished(&id, e)).await?;
            remove_run_dir().await;
            return Ok(());
        }
    };
    let pressure = started.gate.public_backpressure();
    let public = super::public_stream::Drain::start(
        common.shared.clone(),
        common.executor.clone(),
        work.clone(),
        started.gate.take_public_stream(),
    );
    // What its turn runs as, kept while it is in flight, for its end (docs/adr/ADR-030.md decision 2).
    let ran = started.ran.clone();
    // Its whole identity: without it the gate stays shut (dropped below) and the agent never runs (M2T05R-100). Its
    // cgroup too, while it is held at the gate (nothing of the agent runs yet): what it starts stays in it unless it
    // moves itself out, which the marker scan covers (docs/adr/ADR-021.md decision 8d v5 to v7, CR-011, CR-012);
    // without a delegated cgroup it is tracked by the /proc scan.
    let pid = started.pid;
    let cgroups = common.shared.cgroups.clone();
    let marker = work.marker();
    // A writer's workspace at its start: its HEAD, the base of its changed files (docs/adr/ADR-028.md decisions 4, 14).
    let root = work.assignment.writer.then(|| common.shared.root.clone());
    // With the watermark of the context its prompt was packed from: failures attached after it were not seen
    // (decision 3's row, M2T16R-01).
    let context_seq = work.assignment.context_seq;
    let draft = work.assignment.spec_draft;
    let templates = if draft {
        store.reader()?.draft_templates(&id)?
    } else {
        None
    };
    let (who, tracking, start) = super::begun::spawn_blocking(move || {
        let start = root.map(|root| {
            if draft {
                let mut start = super::drafting::snapshot(&root);
                if let Err(error) =
                    super::drafting::attribute_templates(&mut start, templates.as_ref())
                {
                    start["draft_error"] = json!(error);
                }
                start["context_seq"] = json!(context_seq);
                return start;
            }
            let head = super::control::git(&root, &["rev-parse", "--verify", "HEAD"])
                .ok()
                .map(|out| String::from_utf8_lossy(&out).trim().to_owned());
            json!({ "head": head, "context_seq": context_seq })
        });
        let tracking = match cgroups {
            Some(delegated) => match AttemptGroup::adopt(&delegated.attempt(&marker), pid) {
                Ok(group) => Tracking::of_group(&group),
                Err(e) => Tracking::Proc(format!("its cgroup could not be made or joined: {e}")),
            },
            None => Tracking::Proc("the host has no delegated cgroup".to_owned()),
        };
        (identity::of(pid).ok().flatten(), tracking, start)
    })
    .await
    .map_err(|e| PersistError::Storage(format!("the identity of {id}'s process: {e}")))?;
    let Some(who) = who else {
        drop(started);
        let ending = common.failed("the identity of its process could not be read".to_owned());
        finished(common, &id, ran.as_ref(), ending, |e| {
            store.runner_finished(&id, e)
        })
        .await?;
        remove_run_dir().await;
        return Ok(());
    };
    hooks.runner_of(RunnerPoint::AfterSpawn, &id);
    // Its tracking is recorded with its identity, in the same commit.
    if !store
        .runner_running_with(
            &id,
            AttemptFacts {
                workspace_start: start,
                handoff_package,
                verification_start: verifier.as_ref().map(|v| Box::new(v.started())),
                ..identity::running(&who)
            },
            recorded(&tracking, launcher.as_ref(), &id),
            started.prompt.clone(),
        )
        .await?
    {
        // Disposed of meanwhile: the gate is dropped unopened, so the process ends without running anything.
        if work.assignment.spec_draft {
            drop(started.gate);
            refuse_draft_gate(common, &work, &who, &tracking, launcher.as_ref()).await?;
            // The executor reaps only its own child; the identity-bound proof above controls the write lease.
            drop(started.ended);
        }
        remove_run_dir().await;
        return Ok(());
    }
    if let Err(detail) = started.gate.open() {
        // The gate cannot be opened (the process is gone): what happened is the settle's to find out. The public drain
        // goes first, handing over what it could not store, so the settle's end writes it (S2BP-R-303).
        drop(public);
        let entry = common.inflight.lock().ok().and_then(|mut f| f.remove(&id));
        settle(
            common,
            &id,
            entry.map(|e| Entry { task: None, ..e }),
            "executor_lost",
            None,
            None,
        )
        .await?;
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "hoh host: the start gate of {id}: {detail}"
        );
        return Ok(());
    }
    hooks.runner_of(RunnerPoint::AfterEffectStarted, &id);
    // While a worker runs, its requests are taken in order, one at a time; once its process has ended none is taken
    // (a request is never cut off: its check and record end before the end is looked at; decision 7). Its inactivity
    // watchdog looks at it meanwhile, on its own clock, and only records (docs/adr/ADR-022.md decision 19): a look is
    // an operation of the attempt in flight beside its end and its requests, never in their way; one not done when
    // the attempt ends is dropped with it, and a record is written only while the attempt runs (WD-01).
    let mut ended = started.ended;
    let mut served = 0;
    // (An interval of zero would panic; the product's is 15 s.)
    let every = common.watchdog.every.max(Duration::from_millis(1));
    let mut looks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut watch = Some(Watch::new(common.watchdog.quiet, Instant::now()));
    let leader = (pid, who.start_id.parse::<u64>().ok());
    let mut look = None;
    let end = loop {
        let serving = helpers.as_ref();
        // The end is polled first. A finished sample is still an in-flight look until its record commits, and polling
        // it enqueues that record (WD-01): `select!` would otherwise start at a random branch and, when the end is
        // already ready, poll the look first about three times in four. A request already entered is not cut off; its
        // arm runs to the end before this select is reached again.
        tokio::select! {
            biased;
            outcome = &mut ended => break outcome,
            () = tokio::time::sleep(Duration::from_millis(200)), if serving.is_some() => {
                if let Some(helpers) = serving {
                    served += serve_request(common, &work, verifier.as_ref(), helpers, served + 1, &tracking).await?;
                }
            }
            _ = looks.tick(), if look.is_none() && watch.is_some() => {
                look = Some(Box::pin(inactivity(
                    common, &work, watch.take(), leader, launcher.clone(), pressure.clone(),
                )));
            }
            next = async {
                match look.as_mut() {
                    Some(look) => look.await,
                    None => std::future::pending().await,
                }
            }, if look.is_some() => {
                look = None;
                watch = next;
            }
        }
    };
    drop(look);
    let Ok(outcome) = end else {
        // The executor lost the process: its end is not known, so it is settled as an expired lease would be, never
        // taken as a failure to run again (M2T05R-04). The public drain is finished first (S2BP-R-303): it stores what
        // it can within its wait and hands over the held answers' registrations it could not store, so the settle's end
        // transaction writes each with its gap (CR-054 section 3.6), as a cancel's does.
        let public_end_gap = public.finish(Some(store)).await;
        let entry = common.inflight.lock().ok().and_then(|mut f| f.remove(&id));
        settle(
            common,
            &id,
            entry.map(|e| Entry { task: None, ..e }),
            "executor_lost",
            None,
            public_end_gap,
        )
        .await?;
        return Ok(());
    };
    // The class and the time it ended go with the outcome, so a host that crashes after OBSERVED retries it as it would
    // have, from the time it ended (ADR-020 decision 1, M2T19R-03).
    let ended = common.clock.now();
    // A failure whose provider said when its limit lifts waits for that as its Retry-After, counted by this clock from
    // the time it ended, so its task is due exactly then (REQ-042 behaviour 1, M2T07R-256).
    let mut outcome = outcome;
    outcome.observed.public_end_gap = public.finish(Some(store)).await;
    if !outcome.success {
        outcome.class = outcome.class.with_reset(outcome.retry_at, ended);
    }
    let unknown = outcome.unknown_effect;
    let observed = observed_detail(&outcome, ended);
    // An unknown effect has no result to record: its work effect stays STARTED, so a crash from here on settles it
    // UNKNOWN_EFFECT too.
    if !unknown
        && !lasting(store, hooks, &id, || {
            store.runner_effect_with_artifacts(
                &id,
                &key,
                EffectState::Started,
                EffectState::Observed,
                observed.clone(),
                outcome.observed.artifacts.clone(),
            )
        })
        .await?
    {
        return Ok(());
    }
    if !unknown {
        hooks.runner_of(RunnerPoint::AfterEffectObserved, &id);
    }
    // Its leader ended: the attempt ends, and its slot with it, only if the executor emptied its group first
    // (M2T05R-101, -202); else it stays RUNNING with its slot held, and a diagnostic says why.
    if !outcome.group_gone {
        lasting(store, hooks, &id, || {
            store.commit(Commit {
                events: vec![NewEvent {
                    intent: Intent::Record,
                    project_id: common.shared.project_id.clone(),
                    event_id: hoh_core::ids::child_id(&id, "runner/unreaped"),
                    run_id: Some(work.run_id.clone()),
                    kind: hoh_core::kinds::ProducedEventKind::RunnerUnreaped,
                    payload: json!({"attempt_id": id, "detail":
                        "its leader ended but its process group was not emptied; the attempt and its slot stay"}),
                }],
                ..Commit::default()
            })
        })
        .await?;
        return Ok(());
    }
    // Its group is empty: its processes outside the group are stopped too, and it ends, its slot with it, only with the
    // termination proof (docs/adr/ADR-021.md decision 8d, M2T06R-100); else it stays RUNNING like an unreaped group.
    let marker = work.marker();
    let born = who.start_id.clone();
    let (term, kill) = (common.settings.term_grace, common.settings.kill_grace);
    let root = common.shared.hooks.proc_root();
    let group = tracking.cgroup();
    // Whose an unreadable process is, by its launcher record as the runner holds it (DC-FLAKE35).
    let lineage = super::processes::lineage_for(
        common.shared.me.as_ref(),
        &work.project_id,
        &work.attempt_id,
        launcher.clone(),
        HostSource::of(&common.shared),
    );
    let (steps, proof, holders) = super::begun::spawn_blocking(move || {
        let mut outside = Outside::new(&marker)
            .born(Some(&born))
            .by_cgroup(group.is_some())
            .with_root(root)
            .lineage(lineage);
        let (steps, proof) = match group {
            // The cgroup, then what may have left it with its marker (decision 8d v6, M2T06R-400).
            Some(group) => {
                let (mut steps, in_cgroup) = group.stop(term, kill);
                let (left, outside) = outside.stop(term, kill);
                steps.extend(left);
                (steps, super::processes::both(in_cgroup, outside))
            }
            None => outside.stop(term, kill),
        };
        (steps, proof, outside.holders().clone())
    })
    .await
    .map_err(|e| PersistError::Storage(format!("the stop outside the group of {id} ended: {e}")))?;
    // What held its proof, kept for getRun (DC-FLAKE35).
    common.shared.held.saw(&work.run_id, &id, &holders);
    if !steps.is_empty() || proof != Proof::Done {
        let (name, detail) = if proof == Proof::Done {
            (
                "runner/outside",
                "processes of it outside its group were stopped",
            )
        } else {
            (
                "runner/unreaped",
                "its group was emptied but processes of it outside the group live on or could not be read; the \
                 attempt and its slot stay",
            )
        };
        lasting(store, hooks, &id, || {
            store.commit(Commit {
                events: vec![NewEvent {
                    intent: Intent::Record,
                    project_id: common.shared.project_id.clone(),
                    event_id: hoh_core::ids::child_id(&id, name),
                    run_id: Some(work.run_id.clone()),
                    kind: hoh_core::kinds::ProducedEventKind::from_runner_outside(
                        proof == Proof::Done,
                    ),
                    payload: if proof == Proof::Done {
                        json!({"attempt_id": id, "steps": steps, "detail": detail})
                    } else {
                        unreaped_payload(&id, &steps, detail, &holders)
                    },
                }],
                ..Commit::default()
            })
        })
        .await?;
        if proof != Proof::Done {
            return Ok(());
        }
    }
    if !unknown
        && !lasting(store, hooks, &id, || {
            store.runner_effect(
                &id,
                &key,
                EffectState::Observed,
                EffectState::Committed,
                json!({}),
            )
        })
        .await?
    {
        return Ok(());
    }
    hooks.runner_of(RunnerPoint::AfterEffectCommitted, &id);
    // A verifier's messages left in its bridge are answered as its requests are (decision 13), before its end.
    answer_bridge_messages(common, &work, verifier.as_ref(), &outcome.observed.messages).await?;
    // A verifier's run directory looked at again before its end (docs/adr/ADR-028.md decision 8).
    let tree_checked = match &verifier {
        Some(v) => Some(super::verifying::check(store, &common.shared.root, &id, v).await),
        None => None,
    };
    let mut ending = Ending {
        success: outcome.success,
        detail: outcome.detail.clone(),
        class: outcome.class,
        at: ended,
        draw: common.jitter.draw(),
        observed: outcome.observed.clone(),
        unknown_effect: unknown,
    };
    ending.observed.events.extend(tree_checked);
    ending.observed.events.extend(provider_reset(&id, &outcome));
    // A writer's success is its completion, still under its write lease and its processes proven gone above: frozen and
    // accepted, corrected or decided by its bridge, and settled, in one commit (docs/adr/ADR-028.md decisions 3, 4).
    if work.assignment.writer && ending.success && !unknown {
        let identity = identity_of(&work)?;
        let completed = finished(common, &id, ran.as_ref(), ending, |e| {
            super::completion::complete(
                store,
                &common.shared.root,
                identity,
                e,
                common.shared.hooks.clone(),
            )
        })
        .await;
        common.shared.hooks.writer_completion_returned(&id);
        completed?;
        return Ok(());
    }
    // A verifier's success is settled, corrected or verified again by the result in its bridge (decision 11).
    if let Some(v) = verifier.as_ref().filter(|_| ending.success && !unknown) {
        let reporting = super::completion::Reporting {
            project: common.shared.root.clone(),
            role: work.role.clone(),
            session_id: work.assignment.session_id.clone().unwrap_or_default(),
            candidate_id: v.candidate_id.clone(),
            spec_sha256: v.sealed.manifest.spec.sha256.clone(),
        };
        let identity = identity_of(&work)?;
        finished(common, &id, ran.as_ref(), ending, |e| {
            super::completion::complete_verifier(store, &identity, e, Some(reporting), hooks)
        })
        .await?;
        remove_run_dir().await;
        return Ok(());
    }
    // A specification review's end: its COMPLETED result's report and native record built and taken in with its end,
    // in one writer job; any other result fails it, nothing exported (docs/adr/ADR-035.md decision 7).
    if let Some(r) = review.clone().filter(|_| !unknown) {
        let identity = identity_of(&work)?;
        let (project, session, hooks) = (
            common.shared.root.clone(),
            work.assignment.session_id.clone().unwrap_or_default(),
            common.shared.hooks.clone(),
        );
        let ended = ending.clone();
        let (min_free, avail) = (store.min_free_bytes(), store.public_available_bytes());
        let (ending, intake) = super::begun::spawn_blocking(move || {
            super::completion::spec_review_end_with(
                &project,
                &identity,
                &session,
                &r,
                hooks.as_ref(),
                ending,
                min_free,
                avail,
            )
        })
        .await
        .unwrap_or_else(|e| {
            let mut ending = ended;
            ending.success = false;
            ending.detail = format!("SPEC_REVIEW_NOT_REPORTED: its end was lost: {e}");
            (ending, None)
        });
        let id = id.as_str();
        finished(common, id, ran.as_ref(), ending, |e| {
            lasting(store, common.shared.hooks.as_ref(), id, move || {
                store.finish_spec_review(id, e.clone(), intake.clone())
            })
        })
        .await?;
        remove_run_dir().await;
        return Ok(());
    }
    // An interrupted writer's end goes with its workspace's record (REQ-019 behaviour 6, docs/adr/ADR-024.md
    // decision 9), its processes proven gone above.
    let id = id.as_str();
    finished(common, id, ran.as_ref(), ending, |ending| {
        super::control::recorded_end(&common.shared.root, move |workspace| {
            let mut ending = ending.clone();
            ending.observed.workspace = workspace;
            lasting(store, hooks, id, move || {
                store.runner_finished(id, ending.clone())
            })
        })
    })
    .await?;
    // Settled: its run directory is no longer needed (decision 6).
    remove_run_dir().await;
    Ok(())
}

/// A refused gate still owns a real process. Prove its whole lifetime ended before releasing its slot.
/// An attempt's `attempt.tracking` payload: how it is tracked and, when known, its launcher record.
fn recorded(tracking: &Tracking, launcher: Option<&Launcher>, id: &str) -> Value {
    let mut recorded = tracking.json(id);
    if let (Some(launcher), Some(fields)) = (launcher, recorded.as_object_mut()) {
        fields.insert("launcher".to_owned(), launcher.json());
    }
    recorded
}

async fn refuse_draft_gate(
    common: &Common,
    work: &Work,
    who: &identity::Identity,
    tracking: &Tracking,
    launcher: Option<&Launcher>,
) -> Result<(), PersistError> {
    let store = &common.shared.store;
    let Some(row) = store
        .reconcile_scan(&work.project_id, common.clock.now())
        .await?
        .into_iter()
        .find(|r| r.attempt_id == work.attempt_id)
    else {
        return Ok(());
    };
    if row.pid != Some(i64::from(who.pid))
        || row.boot_id.as_deref() != Some(&who.boot_id)
        || row.process_start_id.as_deref() != Some(&who.start_id)
    {
        return Err(PersistError::IntegrityViolation(
            "refused draft process identity was not persisted".into(),
        ));
    }
    let seen = row.clone();
    let settings = common.settings.clone();
    let tracking = tracking.clone();
    // Its launcher record as the runner holds it (the commit that would have recorded it was refused).
    let lineage = super::processes::lineage_for(
        common.shared.me.as_ref(),
        &work.project_id,
        &work.attempt_id,
        launcher.cloned(),
        HostSource::of(&common.shared),
    );
    let (process, held) = super::begun::spawn_blocking(move || {
        super::reconcile::end(
            super::reconcile::inspect(&seen),
            &seen,
            &tracking,
            &settings,
            lineage,
            #[cfg(test)]
            None,
        )
    })
    .await
    .map_err(|e| PersistError::Storage(e.to_string()))?;
    // What held its proof, kept for getRun (DC-FLAKE35).
    if let Some(held) = &held {
        common.shared.held.saw(&work.run_id, &work.attempt_id, held);
    }
    let disposition = super::drafting::disposition(
        store,
        &Unfinished {
            attempt_id: row.attempt_id.clone(),
            state: row.state,
            task_state: row.task_state,
            process: process.clone(),
            effects: row
                .effects
                .iter()
                .map(|e| Effect {
                    key: e.key.clone(),
                    state: e.state,
                    observation: None,
                })
                .collect(),
            lease_expired: row.lease_expired,
            work_outcome: row.work_outcome,
            writer: row.writer,
            verifier: row.verifier,
        },
    )
    .await?;
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: work.project_id.clone(),
                run_id: Some(work.run_id.clone()),
                event_id: hoh_core::ids::child_id(&work.attempt_id, "draft/start-refused"),
                kind: hoh_core::kinds::ProducedEventKind::SpecDraftStartRefused,
                payload: json!({"attempt_id":work.attempt_id,"proof":format!("{process:?}")}),
            }],
            ..Commit::default()
        })
        .await?;
    let row = UnfinishedRow {
        held: held.filter(|h| !h.is_empty()).map(|h| h.payload()),
        ..row
    };
    super::reconcile::apply(
        store,
        &common.shared.root,
        row,
        (disposition, process, None),
        "draft_gate_refused",
        common.clock.now(),
        common.jitter.draw(),
    )
    .await?;
    Ok(())
}

/// Make `write`, which records what attempt `id`'s process did or does (a request it made, its end, its result),
/// through [`hoh_core::persistence::Store::lasting`]: made again while it meets `DB_BUSY`, for two more busy timeouts
/// after the first, each time a new request at the end of the writer's queue, [`RunnerPoint::RetryingBusy`] before
/// each (DC-FLK14b addendum, M3F-001: else one `DB_BUSY` ends the attempt `runner_error` and its result is lost).
pub(super) async fn lasting<T, F, Fut>(
    store: &hoh_core::persistence::Store,
    hooks: &dyn HostHooks,
    id: &str,
    write: F,
) -> Result<T, PersistError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, PersistError>>,
{
    store
        .lasting(write, || hooks.runner_of(RunnerPoint::RetryingBusy, id))
        .await
}

/// Hand attempt `id`'s `ending` to the store by `hand`: every runner path that ends an attempt goes through here
/// (docs/adr/ADR-030.md decision 2, M2T15D-07). A failure of the Auth class first goes to the registry as what the turn
/// that `ran` found: latched as its agent's fact only when it ran under the agent's current identity no earlier than
/// its latest recovery; otherwise the registry's diagnostic is recorded with the attempt's end. A reconcile's end
/// (crash recovery) does not come here: a new host's registry has nothing of the old one's turns.
async fn finished<T, F>(
    common: &Common,
    id: &str,
    ran: Option<&super::agents::Ran>,
    mut ending: Ending,
    hand: impl FnOnce(Ending) -> F,
) -> Result<T, PersistError>
where
    F: std::future::Future<Output = Result<T, PersistError>>,
{
    if !ending.success || ending.unknown_effect {
        ending.observed.draft_boundary =
            super::drafting::boundary(&common.shared.store, &common.shared.root, id).await;
    }
    // From the latch to the end's commit no tick's staffing judges the registry (`Common::latching`, FLK-09).
    let mut latching = None;
    if !ending.success
        && ending.class == FailureClass::Auth
        && let (Some(ran), Some(registry)) = (ran, common.executor.registry())
    {
        latching = Some(common.latching.lock().await);
        if let Some(said) = registry.turn_auth_failed(ran, id) {
            ending.observed.events.push((
                "registry/turn-auth".to_owned(),
                said.kind,
                json!({"attempt_id": id, "agent": ran.agent.as_str(), "detail": said.detail}),
            ));
        }
        common.shared.hooks.turn_auth_latched(id);
    }
    let handed = hand(ending).await;
    drop(latching);
    handed
}

/// Serve request `n` of `work` through the existing bridge (ADR-028, ADR-037): 1 when it was
/// answered, 0 when it is not there yet.
async fn serve_request(
    common: &Common,
    work: &Work,
    v: Option<&super::verifying::Verifier>,
    helpers: &super::requests::Helpers,
    n: u64,
    tracking: &Tracking,
) -> Result<u64, PersistError> {
    let store = &common.shared.store;
    let held = helpers.clone();
    let request = super::begun::spawn_blocking(move || super::requests::next(&held, n))
        .await
        .map_err(|e| PersistError::Storage(format!("the request's read ended: {e}")))?;
    let Some(request) = request else {
        return Ok(0);
    };
    let answer = match request {
        _ if n > super::requests::MAX_REQUESTS => {
            json!({"status": "refused", "reasons": [format!("at most {} requests", super::requests::MAX_REQUESTS)]})
        }
        Err(why) => json!({"status": "error", "detail": why}),
        Ok(request) => match request["kind"].as_str() {
            Some("check") => {
                let check_id = request["check_id"].as_str().unwrap_or_default().to_owned();
                match v {
                    Some(v) => run_check(common, work, v, n, &check_id, tracking).await?,
                    None => {
                        json!({"status":"refused","reasons":["checks require a frozen verification assignment"]})
                    }
                }
            }
            Some("message") => {
                let line = request["message"].to_string();
                let parsed = hoh_core::bridge::parse(&[line], &identity_of(work)?);
                match (parsed.messages.first(), parsed.refused.first()) {
                    (Some(message), _) => {
                        let round = work
                            .assignment
                            .handoff
                            .as_ref()
                            .map_or("", |h| h.round_id.as_str());
                        let hooks = common.shared.hooks.as_ref();
                        lasting(store, hooks, &work.attempt_id, || async {
                            match v {
                                Some(v) => {
                                    super::requests::answer_message(
                                        store,
                                        message,
                                        round,
                                        &v.candidate_id,
                                    )
                                    .await
                                }
                                None => super::requests::answer_work(store, message).await,
                            }
                        })
                        .await?
                    }
                    (None, refused) => json!({"status": "refused",
                        "reasons": [refused.map_or("not a message".to_owned(), |r| r.reason.clone())]}),
                }
            }
            _ => json!({"status": "refused", "reasons": ["a request is a check or a message"]}),
        },
    };
    let held = helpers.clone();
    super::begun::spawn_blocking(move || super::requests::respond(&held, n, &answer))
        .await
        .map_err(|e| PersistError::Storage(format!("the answer's write ended: {e}")))?
        .map_err(|e| PersistError::Storage(format!("the answer to request {n}: {e}")))?;
    Ok(1)
}

/// What joins a check's command to its attempt's cgroup (decision 7): the check follows its attempt's recorded
/// tracking. One tracked by its cgroup: the command joins that cgroup, and one that cannot is refused (M3LD-01). One
/// tracked by the /proc scan (no delegated cgroup, or its own could not be made or joined: CR-011 option A, degraded):
/// none, the command is found by the attempt's marker in its environment, as the attempt's processes are (M3LD-L1).
fn check_adopt(tracking: &Tracking) -> Option<crate::verify::check::Adopt> {
    let Tracking::Cgroup { path, .. } = tracking else {
        return None;
    };
    let path = path.clone();
    Some(Box::new(move |pid: u32| {
        AttemptGroup::adopt(&path, pid)
            .map(drop)
            .map_err(|e| format!("its attempt's cgroup could not be joined: {e}"))
    }))
}

/// Run check `check_id` of the candidate's frozen plan for verifier `work` in its run directory, the attempt its
/// producer, its command carrying the attempt's marker and following the attempt's `tracking` (its cgroup when it has
/// one; decision 7): the answer to give.
async fn run_check(
    common: &Common,
    work: &Work,
    v: &super::verifying::Verifier,
    n: u64,
    check_id: &str,
    tracking: &Tracking,
) -> Result<Value, PersistError> {
    use crate::verify::check::{CheckError, Launch, Request};
    let store = &common.shared.store;
    let root = common.shared.root.clone();
    let plan_sha = v.sealed.manifest.test_plan.sha256.clone();
    let id = check_id.to_owned();
    let argv: Option<Vec<String>> = super::begun::spawn_blocking(move || {
        let plan: Value = hoh_core::objects::get(&root, &plan_sha)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())?;
        plan["checks"][&id]["argv"].as_array().map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
    })
    .await
    .map_err(|e| PersistError::Storage(format!("the plan's read ended: {e}")))?;
    let refused = |reasons: Vec<String>| async move {
        lasting(store, common.shared.hooks.as_ref(), &work.attempt_id, || {
            store.commit(Commit {
                events: vec![NewEvent {
                    intent: Intent::Progress,
                    project_id: common.shared.project_id.clone(),
                    event_id: hoh_core::ids::child_id(&work.attempt_id, &format!("check_refused/{n}")),
                    run_id: Some(work.run_id.clone()),
                    kind: hoh_core::kinds::ProducedEventKind::VerificationCheckRefused,
                    payload: json!({"attempt_id": work.attempt_id, "check_id": check_id, "reasons": reasons}),
                }],
                ..Commit::default()
            })
        })
        .await
        .map(|_| json!({"status": "refused", "reasons": reasons}))
    };
    let Some(argv) = argv.filter(|a| !a.is_empty()) else {
        return refused(vec![format!(
            "{check_id} is not a check of the candidate's frozen plan"
        )])
        .await;
    };
    let marker = work.marker();
    let adopt = check_adopt(tracking);
    let ran = crate::verify::check::run_with(
        store,
        &v.dir,
        &common.shared.root.join(".hoh"),
        &Request {
            candidate_id: v.candidate_id.clone(),
            check_id: check_id.to_owned(),
            argv,
            producer_attempt_id: work.attempt_id.clone(),
        },
        Launch {
            env: vec![(super::ATTEMPT_ENV.to_owned(), marker)],
            adopt,
            gate: common.executor.check_gate(),
            reconciling: {
                let (hooks, candidate) = (common.shared.hooks.clone(), v.candidate_id.clone());
                Some(Box::new(move || hooks.reconciling(&candidate)))
            },
        },
    )
    .await;
    match ran {
        Ok(ran) => {
            let record = ran.record_dir.join("execution.json");
            let exit_code = super::begun::spawn_blocking(move || {
                std::fs::read(&record)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .and_then(|r| r["exit_code"].as_i64())
            })
            .await
            .ok()
            .flatten();
            Ok(
                json!({"status": "ran", "outcome": ran.outcome.status.code(), "reasons": ran.reasons,
                "record_dir": ran.record_dir.to_string_lossy(), "exit_code": exit_code}),
            )
        }
        Err(CheckError::Refused(reasons)) => refused(reasons).await,
        Err(e) => Ok(json!({"status": "error", "detail": crate::verify::check::described(&e)})),
    }
}

/// The query and steer messages verifier `work` left in its bridge, answered as its requests are (decision 13).
async fn answer_bridge_messages(
    common: &Common,
    work: &Work,
    v: Option<&super::verifying::Verifier>,
    lines: &[String],
) -> Result<(), PersistError> {
    let parsed = hoh_core::bridge::parse(lines, &identity_of(work)?);
    let round = work
        .assignment
        .handoff
        .as_ref()
        .map_or("", |h| h.round_id.as_str());
    let (store, hooks) = (&common.shared.store, common.shared.hooks.as_ref());
    for message in &parsed.messages {
        lasting(store, hooks, &work.attempt_id, || async {
            match v {
                Some(v) => {
                    super::requests::answer_message(store, message, round, &v.candidate_id).await
                }
                None => super::requests::answer_work(store, message).await,
            }
        })
        .await?;
    }
    Ok(())
}

/// Handoff `handoff`'s package kept as an object of the project at `root`: its message id and the object's row.
fn keep_handoff(
    root: &std::path::Path,
    handoff: &hoh_core::persistence::Handoff,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<(String, hoh_core::persistence::ArtifactRow), String> {
    let bytes = serde_json::to_vec(&handoff.package).map_err(|e| e.to_string())?;
    let sha256 = hoh_core::objects::put_checked(root, &bytes, min_free_bytes, available_override)
        .map_err(|e| e.to_string())?;
    Ok((
        handoff.message_id.clone(),
        hoh_core::persistence::ArtifactRow {
            path: hoh_core::objects::relative_path(&sha256),
            text_kind: sha256.text_classification().map(Into::into),
            sha256,
            bytes: bytes.len() as u64,
            mime: "application/json".to_owned(),
            kind: "handoff".to_owned(),
            name: handoff.message_id.clone(),
        },
    ))
}

/// The identity `work`'s prompt gave it, which every line of its bridge must name (docs/adr/ADR-028.md decision 2).
fn identity_of(work: &Work) -> Result<hoh_core::bridge::Identity, PersistError> {
    Ok(hoh_core::bridge::Identity {
        run_id: work.run_id.clone(),
        task_id: work.task_id.clone(),
        attempt_id: work.attempt_id.clone(),
        role: work.role.clone(),
        role_epoch: u64::try_from(work.assignment.role_epoch).map_err(|_| {
            PersistError::IntegrityViolation(format!(
                "attempt {}: role epoch {}",
                work.attempt_id, work.assignment.role_epoch
            ))
        })?,
    })
}

/// One step event of a settle. A pass's steps are committed together, in their order (AC-041-02), after its stop
/// (M2T05R-452): a pass whose commit fails leaves no record, and its id is the pass's own, so the next pass does not
/// collide with it (M2T05R-06).
fn step(
    row: &UnfinishedRow,
    lease_expired: bool,
    pass: &str,
    step: hoh_core::reconcile::SettleStep,
    payload: Value,
) -> NewEvent {
    let kind = hoh_core::kinds::ProducedEventKind::from_settle_step(lease_expired, step);
    NewEvent {
        intent: Intent::Progress,
        project_id: row.project_id.clone(),
        event_id: hoh_core::ids::child_id(&row.attempt_id, &format!("{pass}/{}", step.as_str())),
        run_id: Some(row.run_id.clone()),
        kind,
        payload,
    }
}

/// Settle `id`, which this host can no longer trust to end by itself: its lease expired (`lease_expired`), its
/// executor lost its process (`executor_lost`), or its task failed (`runner_error`). Never judged ended by that alone
/// (REQ-041 b4): its own task here is aborted and waited for first (so nothing else of this host writes for it,
/// M2T05R-03), its row read again, its process inspected by its record, its native cancel sent, SIGTERM and SIGKILL
/// to its group and its group seen empty (all in one go, the step events then committed together in their order);
/// then its disposition as at a reconcile,
/// which lets its lease go only once it is ended. A process that may still run (outlived its stop, or cannot be told
/// apart) moves nothing and keeps its slot; when that finding is `last`'s again, nothing is written again
/// (M2T05R-157). The disposition applied, if any, with the finding.
async fn settle(
    common: &Common,
    id: &str,
    entry: Option<Entry>,
    cause: &'static str,
    last: Option<&str>,
    public_end_gap: Option<hoh_core::public_output::PublicEndGap>,
) -> Result<Option<(Disposition, String)>, PersistError> {
    common.shared.hooks.runner_of(RunnerPoint::Settling, id);
    let (work, task) = match entry {
        Some(Entry { work, task }) => (Some(work), task),
        None => (None, None),
    };
    if let Some(task) = task {
        task.abort();
        let _ = task.await;
    }
    let store = &common.shared.store;
    // Read it again now that nothing of this host writes for it (this read queues behind any write its task sent).
    let Some(row) = store
        .reconcile_scan(&common.shared.project_id, common.clock.now())
        .await?
        .into_iter()
        .find(|r| r.attempt_id == id)
    else {
        return Ok(None);
    };
    // From the inspection to the end of the stop in one go, with no write in between, so its group is looked at
    // throughout (M2T05R-452); the steps are written after it, in their order.
    let scanned = row.clone();
    let settings = common.settings.clone();
    let attempt = id.to_owned();
    let event = super::http::read(&common.shared, move |reader| {
        reader.attempt_event("attempt.tracking", &attempt)
    })
    .await?;
    let tracking = Tracking::of(event.as_ref());
    // Whose an unreadable process is, by its launcher record (DC-FLAKE35).
    let lineage = super::processes::lineage_for(
        common.shared.me.as_ref(),
        &scanned.project_id,
        &scanned.attempt_id,
        Launcher::of(event.as_ref()),
        HostSource::of(&common.shared),
    );
    let executor = common.executor.clone();
    let repeated = last.map(str::to_owned);
    #[cfg(test)]
    let proc_root = common.shared.hooks.proc_root();
    let stop = super::begun::spawn_blocking(move || {
        // A record of another world is one finding, whatever it names here: written once, not at every retry
        // (M2T06R-1054); the end keeps it uncertain.
        let seen = if matches!(tracking, Tracking::Foreign(_)) {
            reconcile::Seen::Uncertain("recorded_in_another_world".to_owned())
        } else {
            reconcile::inspect(&scanned)
        };
        let found = seen.json();
        let finding = found.to_string();
        if matches!(seen, reconcile::Seen::Uncertain(_))
            && repeated.as_deref() == Some(finding.as_str())
        {
            return None;
        }
        let sent = work.as_ref().is_some_and(|work| executor.cancel(work));
        // The native cancel's grace first, when one reached a turn: a group that emptied by it gets no signal
        // (M2T07R-254, -353, -453).
        seen.grace(settings.first_wait(sent));
        Some((
            found,
            finding,
            sent,
            reconcile::end(
                seen,
                &scanned,
                &tracking,
                &settings,
                lineage,
                #[cfg(test)]
                proc_root,
            ),
        ))
    })
    .await
    .map_err(|e| PersistError::Storage(format!("the stop of {id} ended: {e}")))?;
    let Some((found, finding, cancelled, (process, held))) = stop else {
        return Ok(Some((
            Disposition::Unreaped,
            last.unwrap_or_default().to_owned(),
        )));
    };
    let lease_expired = cause == "lease_expired";
    let pass = format!(
        "{cause}/{}/{}",
        common.host_epoch,
        common.passes.fetch_add(1, Ordering::SeqCst)
    );
    let mut events = vec![
        step(
            &row,
            lease_expired,
            &pass,
            hoh_core::reconcile::SettleStep::Inspected,
            json!({"attempt_id": id, "cause": cause, "lease_epoch": row.lease_epoch, "found": found}),
        ),
        step(
            &row,
            lease_expired,
            &pass,
            hoh_core::reconcile::SettleStep::NativeCancel,
            json!({"attempt_id": id, "sent": cancelled}),
        ),
    ];
    if let Process::Stopped { steps, .. } = &process {
        for &settle_step in steps {
            events.push(step(
                &row,
                lease_expired,
                &pass,
                settle_step,
                json!({"attempt_id": id}),
            ));
        }
    }
    store
        .commit(Commit {
            events,
            ..Commit::default()
        })
        .await?;
    let observer = common.settings.observer.clone();
    let draft = store.reader()?.draft_start(id)?.is_some();
    let effects = row
        .effects
        .iter()
        .map(|e| Effect {
            key: e.key.clone(),
            state: e.state,
            observation: (e.state == EffectState::Started).then(|| {
                if draft
                    && let Some(found) =
                        super::drafting::observe_init(&common.shared.root, id, &e.key)
                {
                    return found;
                }
                observer.observe(id, &e.key)
            }),
        })
        .collect();
    let disposition = super::drafting::disposition(
        store,
        &Unfinished {
            attempt_id: id.to_owned(),
            state: row.state,
            task_state: row.task_state,
            process: process.clone(),
            effects,
            lease_expired: cause == "lease_expired" || row.lease_expired,
            work_outcome: row.work_outcome,
            writer: row.writer,
            verifier: row.verifier,
        },
    )
    .await?;
    // What held its proof, kept for getRun and carried by an unreaped disposition's event (DC-FLAKE35).
    if let Some(held) = &held {
        common.shared.held.saw(&row.run_id, id, held);
    }
    let row = UnfinishedRow {
        held: held.filter(|h| !h.is_empty()).map(|h| h.payload()),
        ..row
    };
    super::reconcile::apply(
        store,
        &common.shared.root,
        row,
        (disposition.clone(), process, public_end_gap),
        cause,
        common.clock.now(),
        common.jitter.draw(),
    )
    .await?;
    Ok(Some((disposition, finding)))
}

/// A work's OBSERVED detail from its outcome: its verdict and end, its class, a supervision turn's bridge lines, and
/// its raw logs kept as objects and those that could not be (docs/adr/ADR-025.md decision 8; docs/adr/ADR-026.md
/// decision 10): the store registers the logs with their producer in this OBSERVED's transaction.
/// The event of a failed turn whose provider said when its limit lifts (M2T07R-256): that instant and the Retry-After
/// it gave the failure (none when it was already past).
fn provider_reset(
    attempt_id: &str,
    outcome: &Outcome,
) -> Option<(String, hoh_core::kinds::ProducedEventKind, Value)> {
    let reset = outcome.retry_at.filter(|_| !outcome.success)?;
    Some((
        "provider-reset".to_owned(),
        hoh_core::kinds::ProducedEventKind::AttemptProviderReset,
        json!({"attempt_id": attempt_id, "retry_at": hoh_core::time::rfc3339_utc(reset),
               "retry_after_ms": outcome.class.to_json()["retry_after_ms"]}),
    ))
}

fn observed_detail(outcome: &Outcome, ended: std::time::SystemTime) -> Value {
    let mut observed = json!({
        "success": outcome.success,
        "detail": outcome.detail,
        "ended_at": hoh_core::time::rfc3339_utc(ended),
    });
    if !outcome.observed.messages.is_empty() {
        observed["messages"] = json!(outcome.observed.messages);
    }
    if outcome.observed.messages_truncated {
        observed["messages_truncated"] = json!(true);
    }
    if !outcome.observed.artifacts_failed.is_empty() {
        observed["artifacts_failed"] = json!(outcome.observed.artifacts_failed);
    }
    if !outcome.observed.artifacts.is_empty() {
        observed["artifacts"] = json!(
            outcome
                .observed
                .artifacts
                .iter()
                .map(hoh_core::persistence::ArtifactRow::json)
                .collect::<Vec<_>>()
        );
    }
    if let (Some(observed), Value::Object(class)) =
        (observed.as_object_mut(), outcome.class.to_json())
    {
        observed.extend(class);
    }
    if let Some(reset) = outcome.retry_at.filter(|_| !outcome.success) {
        observed["retry_at"] = json!(hoh_core::time::rfc3339_utc(reset));
    }
    observed
}

/// `runner.unreaped`'s payload, the stop outside its group having left the proof incomplete: the steps, why, and what
/// holds its proof (DC-FLAKE35): this user's processes by pid, name, start time and reason, never a command line or an
/// environment. `holders` and `more` only when a holder is named, as an unreaped `reconcile.attempt` (DCF35I-202): a
/// proof kept incomplete by its cgroup or by a process of its own that is alive names none, and an empty list would
/// read as nothing holding it any more.
fn unreaped_payload(
    id: &str,
    steps: &[hoh_core::reconcile::SettleStep],
    detail: &str,
    holders: &super::processes::Holders,
) -> Value {
    let mut payload = json!({"attempt_id": id, "steps": steps, "detail": detail});
    if !holders.is_empty() {
        payload["holders"] = holders.json();
        payload["more"] = json!(holders.more);
    }
    payload
}

#[cfg(test)]
mod observed_tests {
    use super::*;

    #[test]
    fn a_turns_kept_and_failed_logs_ride_its_observed_detail() {
        // M2T09R-151: the glue between the executor and the OBSERVED transaction carries both.
        let row = hoh_core::persistence::ArtifactRow {
            text_kind: None,
            sha256: "a".repeat(64).into(),
            path: ".hoh/attempts/A/stderr.log".to_owned(),
            bytes: 3,
            mime: "text/plain".to_owned(),
            kind: "raw_log_in_place".to_owned(),
            name: "stderr.log".to_owned(),
        };
        let outcome = Outcome {
            success: true,
            detail: "SETTLED".to_owned(),
            group_gone: true,
            class: FailureClass::Transient { retry_after: None },
            observed: hoh_core::persistence::Observed {
                artifacts: vec![row.clone()],
                artifacts_failed: vec![
                    json!({"name": "stdout.jsonl", "error": "Permission denied"}),
                ],
                ..Default::default()
            },
            unknown_effect: false,
            retry_at: None,
        };
        let detail = observed_detail(&outcome, std::time::UNIX_EPOCH);
        assert_eq!(detail["artifacts"], json!([row.json()]));
        assert_eq!(detail["artifacts_failed"][0]["name"], "stdout.jsonl");
        assert_eq!(detail["success"], true);
    }
}

#[cfg(test)]
mod check_adopt_tests {
    use super::*;

    #[test]
    fn a_check_of_a_proc_tracked_attempt_is_not_adopted_into_a_cgroup() {
        // M3LD-L1 (docs/adr/ADR-028.md decision 7, CR-011 option A): an attempt whose cgroup could not be made or
        // joined on a host with delegated cgroups is tracked by the /proc scan; its check follows it (the attempt's
        // marker in its environment), never into a cgroup the attempt does not have, which would refuse the check:
        // what the check joins is its attempt's recorded tracking, not the host's delegated cgroups.
        let proc =
            Tracking::Proc("its cgroup could not be made or joined: Permission denied".to_owned());
        assert!(check_adopt(&proc).is_none());
        // One tracked by its cgroup: the check joins that cgroup, the one recorded, and a failure is the check's refusal.
        // (Below /proc, where no directory can be made: the join fails without making anything.)
        let path = std::path::PathBuf::from("/proc/hoh-m3ld-l1/attempt-0");
        let group = Tracking::Cgroup {
            path,
            witness: None,
        };
        let joined = check_adopt(&group).map(|adopt| adopt(std::process::id()));
        assert!(matches!(joined, Some(Err(_))), "{joined:?}");
    }
}

#[cfg(test)]
mod held_tests {
    /// docs/adr/ADR-031.md correction D rule 2 (b), M2T13R-01: a stopped run's Held is one item skipped, so
    /// [`super::Held::item`] wraps only what is one run's item — a store call (one writer transaction, or a run's
    /// batches of one step) or [`super::settle`] (one attempt) — never a helper that goes over several runs' items,
    /// whose first Held would skip the others. (A `?` on a store call does not compile in the tick: [`super::TickError`]
    /// has no `From<PersistError>`.)
    #[test]
    fn a_held_item_is_a_store_call_or_one_attempts_settle() {
        let sources = [
            ("runner.rs", include_str!("runner.rs")),
            ("agents.rs", include_str!("agents.rs")),
            ("control.rs", include_str!("control.rs")),
        ];
        let mut items = 0;
        let mut wrong = Vec::new();
        for (name, source) in sources {
            let source = source.split("mod held_tests").next().unwrap_or(source);
            let mut rest = source;
            while let Some(at) = rest.find(".item(") {
                let (before, after) = rest.split_at(at);
                rest = &after[".item(".len()..];
                if !before.trim_end().ends_with("held") {
                    continue;
                }
                items += 1;
                let argument = rest.trim_start();
                if !(argument.starts_with("store") || argument.starts_with("settle(")) {
                    wrong.push(format!("{name}: {}", argument.lines().next().unwrap_or("")));
                }
            }
        }
        assert!(
            items >= 21,
            "only {items} Held items found: the scan lost them"
        );
        assert_eq!(wrong, Vec::<String>::new());
    }
}

#[cfg(test)]
mod unreaped_tests {
    use super::super::processes::{Holder, Holders};
    use super::*;

    #[test]
    fn an_unreaped_stop_names_what_holds_its_proof_only_when_a_holder_is_named() {
        // DCF35I-202: the proof can stay incomplete with no holder named (its cgroup still populated, or a process of
        // its own alive and readable); `runner.unreaped` then carries no `holders` and no `more`, as an unreaped
        // `reconcile.attempt` does, so it never reads as "nothing holds it any more".
        let none = unreaped_payload("T1/attempt-1", &[], "d", &Holders::default());
        assert_eq!(
            none,
            json!({"attempt_id": "T1/attempt-1", "steps": [], "detail": "d"})
        );
        let one = Holders {
            list: vec![Holder::ScanIncomplete],
            more: 0,
        };
        let named = unreaped_payload("T1/attempt-1", &[], "d", &one);
        assert_eq!(named["holders"], one.json());
        assert_eq!(named["more"], json!(0));
    }
}

#[cfg(debug_assertions)]
#[cfg(test)]
mod tests {
    use super::*;
    use hoh_agents::public_stream::{Mode, Receiver, channel};
    use hoh_core::persistence::{FaultHooks, Options, Store, debug_count_native_parts, selftest};
    use std::sync::mpsc;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// No drain progress, and no PublicHanded reply until finish has returned its upper bound.
    /// The real runner uses the same process proof on an empty or unreadable fixture process tree.
    #[derive(Debug)]
    struct Script {
        proc_root: std::path::PathBuf,
        stream: Mutex<Option<Receiver>>,
        release: mpsc::Sender<()>,
        released: Mutex<mpsc::Receiver<()>>,
        normal: bool,
    }

    impl HostHooks for Script {
        fn public_drain_gate(&self, _: &str) -> Option<Arc<tokio::sync::Notify>> {
            Some(Arc::new(tokio::sync::Notify::new()))
        }

        fn proc_root(&self) -> Option<std::path::PathBuf> {
            Some(self.proc_root.clone())
        }
    }

    impl FaultHooks for Script {
        fn before_job(&self, job: &'static str) {
            if job == "PublicHanded" {
                self.released
                    .lock()
                    .expect("gate")
                    .recv_timeout(Duration::from_secs(20))
                    .expect("drain dropped");
            }
        }
    }

    impl Executor for Script {
        fn deliver(&self, _: &Work) -> oneshot::Receiver<Result<(), String>> {
            let (ack, taken) = oneshot::channel();
            ack.send(Ok(())).expect("receipt");
            taken
        }

        fn start(&self, _: &Work) -> Result<Started, Refusal> {
            use std::os::unix::process::CommandExt as _;
            // Own a real leader until the runner records its identity. Reap it before losing the end.
            let mut child = std::process::Command::new("true")
                .process_group(0)
                .spawn()
                .expect("leader");
            let pid = child.id();
            let (send, ended) = oneshot::channel();
            let normal = self.normal;
            let mut gate = Gate::new(move || {
                assert!(child.wait().expect("reap").success());
                if normal {
                    send.send(Outcome {
                        success: false,
                        detail: "PROTOCOL_INCOMPLETE".into(),
                        class: FailureClass::Decision,
                        group_gone: true,
                        observed: Default::default(),
                        unknown_effect: false,
                        retry_at: None,
                    })
                    .expect("normal end");
                }
                Ok(())
            });
            if let Some(stream) = self.stream.lock().expect("stream").take() {
                gate = gate.with_public_stream(stream);
            }
            Ok(Started {
                pid,
                gate,
                ended,
                prompt: None,
                ran: None,
            })
        }

        fn release_public_stream(&self, _: &Work) {
            self.release.send(()).expect("release writer");
        }
    }

    async fn queued_body() -> Receiver {
        use hoh_agents::compat::{
            Agent, AgentEntry, Suite, SuiteStatus, Transport, admission::Admission,
        };
        use hoh_core::public_output::{PublicKind, PublicPart};
        let hash = "a".repeat(64);
        let entry = AgentEntry {
            cli_version: "fixture".into(),
            launcher_path: "launcher".into(),
            launcher_sha256: hash.clone(),
            implementation_path: "implementation".into(),
            implementation_sha256: hash.clone(),
            transport: Transport::StreamJson,
            help_sha256: hash.clone(),
            schema_sha256: None,
            capabilities: Default::default(),
            suite: Suite {
                status: SuiteStatus::NotRun,
                fixture_set_sha256: hash,
                run_at: None,
                cases: None,
            },
        };
        let admission = Admission::of(None, Agent::Claude, &entry, "suite", None);
        let (publisher, receiver) = channel(Mode::Claude, &admission);
        publisher
            .send(PublicPart {
                native_stream: "claude".into(),
                native_item_id: "body".into(),
                block_key: "body".into(),
                stream: "text".into(),
                part: 0,
                received_offset: 37,
                first_offset: 0,
                kind: PublicKind::Message,
                text: "body".into(),
                speaker: Some("assistant".into()),
                name: None,
                activity: None,
                model: None,
                usage: None,
                redacted: false,
                complete: false,
                frame_kind: None,
                count: None,
                input_id: None,
                withheld_bytes: None,
            })
            .await
            .expect("queued before start");
        receiver
    }

    async fn run_turn(stream: Option<Receiver>, normal: bool, proof: bool) -> R<Vec<Value>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let proc_root = root.join("proc");
        if proof {
            std::fs::create_dir_all(proc_root.join("sys/kernel"))?;
            std::fs::write(proc_root.join("sys/kernel/ns_last_pid"), b"1000\n")?;
        }
        let (release, released) = mpsc::channel();
        let script = Arc::new(Script {
            proc_root,
            stream: Mutex::new(stream),
            release,
            released: Mutex::new(released),
            normal,
        });
        let db = root.join(".hoh/state.db");
        let store = Store::open(
            &db,
            Options {
                wal_probe: Some(selftest::ProbeCommand {
                    program: std::env::current_exe()?,
                    args: [
                        "host::public_stream::tests::group_commit::wal_probe_helper",
                        "--exact",
                        "--ignored",
                        "--nocapture",
                        "--test-threads=1",
                    ]
                    .map(std::ffi::OsString::from)
                    .to_vec(),
                    env: Vec::new(),
                    answer_timeout: Duration::from_secs(10),
                }),
                faults: script.clone(),
                ..Options::new(hoh_core::spawn::Direct::shared())
            },
        )?;
        store.debug_dispatch_public_attempt(&db).await?;
        let shared = Arc::new(Shared {
            store,
            root: root.to_path_buf(),
            project_id: "p".into(),
            hooks: script.clone(),
            artifact_cache: Default::default(),
            readers: Default::default(),
            token: String::new(),
            port: 0,
            stop: watch::channel(false).1,
            subscribers: Default::default(),
            opened: Default::default(),
            commands_posted: Default::default(),
            cgroups: None,
            me: None,
            held: Default::default(),
            search_cache: crate::host::artifact_search::SearchValidationCache::new(),
            sse_stats: Default::default(),
            collect_in_artifact_search: Default::default(),
            before_artifact_search_file_open: Default::default(),
            input_file_before_verify: Default::default(),
        });
        let common = Arc::new(Common {
            shared: shared.clone(),
            executor: script,
            host_epoch: 1,
            passes: AtomicU64::new(0),
            settings: ReconcileSettings {
                term_grace: Duration::ZERO,
                kill_grace: Duration::ZERO,
                ..Default::default()
            },
            clock: Arc::new(hoh_core::delivery::SystemClock),
            jitter: Arc::new(Jitter::new(1)),
            inflight: Default::default(),
            undelivered: Default::default(),
            unsupervised: Default::default(),
            runs: root.join("runs"),
            watchdog: Default::default(),
            latching: Default::default(),
        });
        let notice = DispatchNotice {
            message_id: "dispatch".into(),
            run_id: "r".into(),
            task_id: "t".into(),
            attempt_id: "a".into(),
            role: "developer".into(),
            assignment: hoh_core::persistence::Assignment {
                role_epoch: 1,
                config_revision: 1,
                ..Default::default()
            },
        };
        let work = Work {
            project_id: "p".into(),
            run_id: notice.run_id.clone(),
            task_id: notice.task_id.clone(),
            attempt_id: notice.attempt_id.clone(),
            role: notice.role.clone(),
            effect_key: work_key("a"),
            assignment: notice.assignment.clone(),
            run_dir: None,
            helpers: None,
        };
        attempt(&common, work, notice).await?;
        assert_eq!(debug_count_native_parts(&db, "a")?, 0);
        let events = shared.store.reader()?.events("r")?;
        if !normal {
            let (_, settled) = events
                .iter()
                .find(|(kind, _)| kind == "reconcile.attempt")
                .ok_or("missing settle")?;
            assert_eq!(settled["cause"], "executor_lost");
            assert_eq!(
                settled["disposition"],
                if proof { "unknown_effect" } else { "unreaped" }
            );
            let rows = shared.store.reconcile_scan("p", common.clock.now()).await?;
            if proof {
                assert!(rows.is_empty());
                assert_eq!(settled["attempt"]["to"], "UNKNOWN_EFFECT");
            } else {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].state, hoh_core::lifecycle::AttemptState::Running);
                assert_eq!(rows[0].effects[0].state, EffectState::Started);
                assert!(settled["attempt"]["to"].is_null());
            }
        }
        Ok(events
            .into_iter()
            .filter_map(|(kind, p)| (kind == "public.gap").then_some(p))
            .collect())
    }

    /// LOW17-R-102: a dropped outcome sender must not discard the stream's loss accounting.
    #[tokio::test]
    async fn test_011_05_executor_lost_keeps_the_same_end_gap_as_normal_finish() -> R {
        let normal = run_turn(Some(queued_body().await), true, true).await?;
        assert_eq!(normal.len(), 1);
        let gap = &normal[0];
        assert_eq!(gap["block_id"], "a/public/end");
        assert_eq!(gap["reason"], "public_storage_interrupted_at_process_end");
        assert_eq!(
            gap["unrecorded_upper_bound"],
            "reconciliation_deadline_passed"
        );
        assert_eq!(gap["unrecorded_parts"], 1);
        assert_eq!(gap["first_dropped_offset"], 37);
        assert_eq!(gap["dropped_bytes"], 4);
        assert_eq!(gap["current"], false);
        assert_eq!(gap["complete"], false);
        let lost = run_turn(Some(queued_body().await), false, true).await?;
        assert_eq!(lost, normal, "executor_lost must persist the drain's gap");
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_executor_lost_without_proof_stays_pending_without_a_gap() -> R {
        assert!(
            run_turn(Some(queued_body().await), false, false)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_011_05_executor_lost_without_a_stream_writes_no_gap() -> R {
        assert!(run_turn(None, false, true).await?.is_empty());
        Ok(())
    }
}

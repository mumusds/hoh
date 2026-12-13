//! The writer actor: the only read-write connection, owned by a dedicated thread (synchronous rusqlite never runs on
//! a Tokio worker). Requests arrive through a bounded queue; a caller waits at most busy_timeout for room and then
//! gets a retryable `DB_BUSY`, so nothing is dropped silently. A request waits for the write lock only until one
//! busy_timeout after it was submitted, however long what was queued ahead of it waited (DC-FLK14b). Each [`Commit`] is one `BEGIN IMMEDIATE` transaction:
//! state compare-and-set, event appends and outbox inserts succeed together or not at all.

use super::attempts::{self, AttemptJob, AttemptMove, CancelLatch};
use super::commands::{self, CommandOutcome, HostStart, SubmitCommand};
use super::decide::{self, Decided};
use super::{FaultHooks, Options, PersistError, Pragmas, WritePoint, commit_error, sqlite_error};
use crate::decision::{Context, Proposal};
use crate::kinds::ProducedEventKind;
use crate::lifecycle::AttemptState;
use crate::lifecycle::{self, Lifecycle};
use crate::protocol::{RunState, TaskState};
use crate::public_output::PublicPart;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use tokio::sync::{mpsc, oneshot, watch};

/// Entities with a state and a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entity {
    Run,
    Task,
    /// Moved with `AttemptMove` (the attempts table has no revision column).
    Attempt,
    /// An `input_queue` row, moved with `InputMove` (no revision column either).
    Input,
    /// A project's team revisions (ConfigureTeam, docs/adr/ADR-022.md decision 3): compared, never moved by a
    /// compare-and-set.
    Team,
}

impl Entity {
    fn table(self) -> (&'static str, &'static str) {
        match self {
            Entity::Run => ("runs", "run_id"),
            Entity::Task => ("tasks", "task_id"),
            Entity::Attempt => ("attempts", "attempt_id"),
            Entity::Input => ("input_queue", "input_id"),
            Entity::Team => ("team_revisions", "project_id"),
        }
    }
}

/// What a compare-and-set changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Move the run to this state; the transition table and the resume_state rule decide whether that is legal
    /// (ADR-011 §1).
    Run(RunState),
    /// Move a BLOCKED run whose blocker claims are all released back to this state, its blocker set cleared in the
    /// same update: the blocking mechanism's own move (docs/adr/ADR-025.md decision 5).
    Unblock(RunState),
    /// Move the task to this state, checked against the task machine.
    Task(TaskState),
    /// Grow only the revision (a decision that changes no state still orders later ones).
    Touch(Entity),
}

impl Change {
    pub fn entity(self) -> Entity {
        match self {
            Change::Run(_) | Change::Unblock(_) => Entity::Run,
            Change::Task(_) => Entity::Task,
            Change::Touch(entity) => entity,
        }
    }
}

/// Apply `change` to entity `id` if its revision is still `expected_revision`; the revision then grows by one. An
/// illegal move fails the whole commit with `ILLEGAL_TRANSITION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateCas {
    pub id: String,
    pub expected_revision: i64,
    pub change: Change,
}

/// An event to append; its `seq` is assigned by the database.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub project_id: String,
    pub event_id: String,
    pub run_id: Option<String>,
    pub kind: ProducedEventKind,
    pub payload: serde_json::Value,
    /// What it is written as once its run has stopped ([`insert_event`]).
    pub intent: Intent,
}

/// Debug-only fixture input for inserting a historic/unknown event kind through the single writer
/// (CR-028 §2). Not compiled in release builds; production code may never reference it.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq)]
pub struct DebugUnknownEvent {
    pub project_id: String,
    pub event_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub payload: serde_json::Value,
}

/// An event's write intent (docs/adr/ADR-031.md correction D, rule 1, E17), judged by [`insert_event`] only for an
/// event of a stopped run (in G, its stop published by its `run.result`). A command accepted for that run makes every
/// event of the run in its transaction the command's, whatever the intent (`temp.command_run`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// The run's progress, what every writer writes unless it says otherwise: refused on a stopped run
    /// (`RunStopped`, answered as Held).
    Progress,
    /// Audit, history, delivery bookkeeping or a diagnostic, of a kind in `hold::RECORD_KINDS` (any other kind is an
    /// IntegrityViolation): on a stopped run written project-scoped — `run_id` null, the run in the payload.
    Record,
}

/// An outbox message for the event at index `event` of the same commit.
#[derive(Debug, Clone, PartialEq)]
pub struct NewOutbox {
    pub message_id: String,
    pub event: usize,
    pub run_id: Option<String>,
    pub recipient_role: String,
    pub role_epoch: i64,
    pub payload: serde_json::Value,
}

/// One atomic write.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Commit {
    pub cas: Vec<StateCas>,
    pub events: Vec<NewEvent>,
    pub outbox: Vec<NewOutbox>,
}

/// What a commit wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    /// The new revision of each compare-and-set, in order.
    pub revisions: Vec<i64>,
    /// The `seq` of each event, in order.
    pub event_seqs: Vec<i64>,
}

/// Native parts already handed to the writer: `(native_stream, native_item_id, part)`.
type HandedKeys = Vec<(String, String, u64)>;
type HandedAnswer = oneshot::Sender<Result<Vec<crate::public_output::CommittedPart>, PersistError>>;

enum Job {
    #[cfg(debug_assertions)]
    ObjectRootsFixture(oneshot::Sender<Result<Vec<(String, String)>, PersistError>>),
    ObjectGcScan(
        std::path::PathBuf,
        std::time::Duration,
        super::object_lifecycle::Mark,
        oneshot::Sender<Result<super::ObjectScan, PersistError>>,
    ),
    ObjectGcSweep(
        super::ObjectScan,
        oneshot::Sender<Result<(super::ObjectScan, super::GcReport), PersistError>>,
    ),
    ObjectLifecycle(
        super::object_lifecycle::Request,
        oneshot::Sender<Result<(), PersistError>>,
    ),
    Public(
        String,
        i64,
        Box<crate::public_output::PublicPart>,
        oneshot::Sender<Result<Option<i64>, PersistError>>,
    ),
    /// Parts already waiting, stored in one `BEGIN IMMEDIATE` … `COMMIT` (DC-C5SSE).
    PublicGroup(
        String,
        i64,
        Vec<crate::public_output::PublicPart>,
        oneshot::Sender<Result<Vec<Option<i64>>, PersistError>>,
    ),
    PublicGap(
        String,
        i64,
        Box<crate::public_output::PublicDrop>,
        oneshot::Sender<Result<Option<i64>, PersistError>>,
    ),
    /// Which native parts of an attempt are already committed (process-end gap).
    PublicHanded(String, HandedKeys, HandedAnswer),
    UiBackfill(oneshot::Sender<Result<super::UiIndexStatus, PersistError>>),
    #[cfg(debug_assertions)]
    DebugRebuildUiIndex(
        bool,
        oneshot::Sender<Result<super::UiIndexStatus, PersistError>>,
    ),
    #[cfg(debug_assertions)]
    DebugUnknownEvent(
        DebugUnknownEvent,
        oneshot::Sender<Result<i64, PersistError>>,
    ),
    /// Run, task and role of [`debug_insert_unplanned_task_in`].
    #[cfg(debug_assertions)]
    DebugUnplannedTask(Box<[String; 3]>, oneshot::Sender<Result<(), PersistError>>),
    #[cfg(debug_assertions)]
    DebugRestampEvent(i64, String, oneshot::Sender<Result<(), PersistError>>),
    #[cfg(debug_assertions)]
    DebugDropEvidenceArtifact(String, oneshot::Sender<Result<String, PersistError>>),
    Commit(Commit, oneshot::Sender<Result<Committed, PersistError>>),
    EnsureProject(String, String, oneshot::Sender<Result<(), PersistError>>),
    /// Project, run and task ids (and the repo path) for [`scratch_task`].
    ScratchTask(Box<[String; 4]>, oneshot::Sender<Result<(), PersistError>>),
    Decide(
        Box<(Proposal, Context)>,
        oneshot::Sender<Result<Decided, PersistError>>,
    ),
    /// A Commander's message other than a decision, through its sender's fence (docs/adr/ADR-024.md decision 6).
    Fence(
        Box<crate::protocol::Message>,
        oneshot::Sender<Result<decide::Fenced, PersistError>>,
    ),
    Attempt(Box<AttemptJob>, oneshot::Sender<Result<(), PersistError>>),
    /// A terminal attempt move decided with its cancel latch.
    EndAttempt(
        Box<(AttemptMove, CancelLatch)>,
        oneshot::Sender<Result<AttemptState, PersistError>>,
    ),
    Command(
        Box<SubmitCommand>,
        oneshot::Sender<Result<CommandOutcome, PersistError>>,
    ),
    /// Project id and repo path for [`commands::begin_host`].
    BeginHost(
        Box<(String, String)>,
        oneshot::Sender<Result<HostStart, PersistError>>,
    ),
    /// The writer connection's settings.
    Pragmas(oneshot::Sender<Result<Pragmas, PersistError>>),
    /// An outbox operation ([`super::outbox`]).
    Outbox(
        Box<OutboxJob>,
        oneshot::Sender<Result<OutboxDone, PersistError>>,
    ),
    /// A change of an acceptance row, which the append-only guard refuses ([`super::evidence::amend`]).
    Amend(
        Box<(super::evidence::AcceptanceKey, String)>,
        oneshot::Sender<Result<(), PersistError>>,
    ),
    /// A check's evidence to record ([`super::evidence::record`]).
    Evidence(
        Box<super::evidence::Recording>,
        oneshot::Sender<Result<(), PersistError>>,
    ),
    /// A candidate to freeze ([`super::candidates::freeze`]).
    Candidates(
        Box<super::candidates::Freeze>,
        oneshot::Sender<Result<super::candidates::Frozen, PersistError>>,
    ),
    /// A writer attempt's completion ([`super::completion::complete`]).
    Completion(
        Box<super::completion::WriterCompletion>,
        oneshot::Sender<Result<super::completion::WriterCompleted, PersistError>>,
    ),
    /// One recovery of a candidate's pending records ([`super::closing::record_recovery`]).
    Recovery(
        Box<(
            String,
            super::closing::RecoveryOutcome,
            std::time::SystemTime,
            bool,
        )>,
        oneshot::Sender<Result<(), PersistError>>,
    ),
    /// A run's verification reconcile ([`super::closing::reconcile`]): its run and the candidates with pending records.
    VerificationReconcile(
        Box<(String, std::collections::BTreeSet<String>)>,
        oneshot::Sender<Result<super::closing::Reconciled, PersistError>>,
    ),
    /// A verifier attempt's completion ([`super::completion::complete_verifier`]).
    VerifierCompletion(
        Box<super::completion::VerifierCompletion>,
        oneshot::Sender<Result<super::completion::VerifierCompleted, PersistError>>,
    ),
    /// A verifier's report taken in on its own ([`super::reports::record`]).
    Report(
        Box<super::reports::ReportIntake>,
        oneshot::Sender<Result<super::reports::IntakeState, PersistError>>,
    ),
    /// A specification review's report taken in ([`super::spec_review::record`]).
    SpecReview(
        Box<super::spec_review::SpecReviewIntake>,
        oneshot::Sender<Result<super::spec_review::SpecReviewTaken, PersistError>>,
    ),
    /// A verifier's request the Runtime answers ([`super::verification::request`]).
    Request(
        Box<super::verification::VerifierRequest>,
        oneshot::Sender<Result<Option<String>, PersistError>>,
    ),
    /// A run id and a plan for [`super::plan::import`].
    Plan(
        Box<(String, serde_json::Value)>,
        oneshot::Sender<Result<super::plan::Imported, PersistError>>,
    ),
    /// A run id and the context of [`super::rounds::round`].
    Round(
        Box<(String, Context)>,
        oneshot::Sender<Result<super::rounds::RoundOutcome, PersistError>>,
    ),
    Reconcile(
        Box<super::reconcile::ReconcileJob>,
        oneshot::Sender<Result<super::reconcile::ReconcileDone, PersistError>>,
    ),
    Runner(
        Box<super::runner::RunnerJob>,
        oneshot::Sender<Result<super::runner::RunnerDone, PersistError>>,
    ),
    /// A compat suite's admission, publication or end ([`super::suites`]).
    Suite(
        Box<super::suites::SuiteJob>,
        oneshot::Sender<Result<super::suites::SuiteDone, PersistError>>,
    ),
    /// A pause or cancel write ([`super::control`]).
    Control(
        Box<super::control::ControlJob>,
        oneshot::Sender<Result<super::control::ControlDone, PersistError>>,
    ),
    /// Wakes a writer waiting on its queue so it takes an urgent request first (docs/adr/ADR-021.md decision 8a).
    Wake,
    /// Something to hold until the writer ends (a host's project lock, ADR-016 decision 12).
    Keep(
        Box<dyn std::any::Any + Send>,
        oneshot::Sender<Result<(), PersistError>>,
    ),
}

/// What the writer holds until it ends (a host's project lock). If the thread unwinds from a panic instead, what it
/// holds is leaked, not dropped: a lock stays held until the process ends rather than letting the project go while the
/// rest of its host still runs (ADR-016 decision 12, M2T12R-120).
struct Kept(Vec<Box<dyn std::any::Any + Send>>);

impl Drop for Kept {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::mem::forget(std::mem::take(&mut self.0));
        }
    }
}

/// What a request of the writer runs with (ADR-019 decisions 1 and 2): its name, the fault hooks and the epoch fence
/// of the host it serves.
pub(super) struct Ctx<'a> {
    pub(super) resource_bundle: &'a crate::resource_bundle::Bundle,
    job: &'static str,
    hooks: &'a dyn FaultHooks,
    fence: Option<&'a Fence>,
    /// Test-only: inside a commit after its events (`Fault::AbortAfterEvents`); a no-op otherwise.
    after_events: &'a dyn Fn(),
    /// When each transaction of this writer's life committed (docs/adr/ADR-025.md decision 2).
    commits: &'a std::cell::RefCell<super::supervise::CommitTimes>,
    /// The store's clock (the host's), the system clock when none.
    clock: Option<&'a super::StoreClock>,
    /// How long its transactions may wait for the write lock: until the request's deadline, one busy_timeout after it
    /// was submitted (DC-FLK14b); none outside the writer loop (SQLite's busy_timeout as set).
    lock_wait: Option<LockWait>,
    /// Minimum free bytes reserve (`observability.min_free_bytes`).
    min_free_bytes: u64,
    /// Debug builds only: the job as every line of the `HOH_DEBUG_WRITER_WAIT` probe names it ([`Job::probe_name`]).
    #[cfg(debug_assertions)]
    probe: &'a str,
    /// The end facts an aborted public drain could not store ([`Unwritten`]); none outside the
    /// writer loop.
    pub(super) unwritten: Option<&'a Unwritten>,
}

/// An end fact (FLAKE-25), including a held final answer's registration (CR-054 section 3.6), that a public drain
/// held when it was aborted (a cancel while public storage was busy, an executor that lost its turn): with its
/// attempt and role epoch, until that attempt's end transaction writes it. Registrations still receive their own
/// gap if left incomplete (M4-T11 S2-b' fix 1, review A probe c). Kept as given (a part
/// the writer already stored is stored once: `public_native_parts`), in insertion order, at most [`UNWRITTEN_MAX`]
/// parts: past it the oldest kept goes first, whatever its attempt (S2BP-R-304). An entry goes once the transaction
/// that read it for its attempt's end ([`Unwritten::read`]) commits ([`Unwritten::committed`]); a transaction that
/// rolls back leaves it for the next end.
#[derive(Debug, Default)]
pub(super) struct Unwritten(std::sync::Mutex<UnwrittenParts>);

#[derive(Debug, Default)]
struct UnwrittenParts {
    /// (insertion number, attempt, epoch, part), oldest first.
    parts: std::collections::VecDeque<(u64, String, i64, PublicPart)>,
    /// The next insertion number.
    next: u64,
    /// The current transaction's snapshot: its commit removes these insertion numbers. The end gap can
    /// reconcile precisely this snapshot even if another attempt's keep evicts an entry meanwhile (FLAKE-25).
    read: Vec<(u64, String, i64, PublicPart)>,
}

/// The most end facts [`Unwritten`] keeps; the existing S2BP-R-304 bound is unchanged.
pub(super) const UNWRITTEN_MAX: usize = 4096;

impl Unwritten {
    fn lock(&self) -> std::sync::MutexGuard<'_, UnwrittenParts> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Keeps eligible end facts in queue order; native bodies are never retained (FLAKE-25). When the caller
    /// supplies bodies too, their later completions must stay unrecorded with them (R-100), not enter the end
    /// transaction's write/count snapshot. The drain also applies this rule before handing over its facts.
    pub(super) fn keep(&self, attempt: &str, epoch: i64, parts: Vec<PublicPart>) {
        let mut kept = self.lock();
        let mut bodies = std::collections::BTreeSet::new();
        for part in parts {
            let block = (part.native_stream.clone(), part.block_key.clone());
            if !part.is_end_fact() {
                bodies.insert(block);
                continue;
            }
            if part.complete && bodies.contains(&block) {
                continue;
            }
            if !kept
                .parts
                .iter()
                .any(|(_, a, _, p)| a == attempt && *p == part)
            {
                let n = kept.next;
                kept.next += 1;
                kept.parts.push_back((n, attempt.to_owned(), epoch, part));
            }
        }
        while kept.parts.len() > UNWRITTEN_MAX {
            kept.parts.pop_front();
        }
    }
    /// What is kept for `attempt`, oldest first.
    #[cfg(test)]
    pub(super) fn of(&self, attempt: &str) -> Vec<(i64, PublicPart)> {
        self.lock()
            .parts
            .iter()
            .filter(|(_, a, _, _)| a == attempt)
            .map(|(_, _, epoch, part)| (*epoch, part.clone()))
            .collect()
    }
    /// [`Unwritten::of`] for the transaction that writes them: its commit removes them ([`Unwritten::committed`]).
    pub(super) fn read(&self, attempt: &str) -> Vec<(i64, PublicPart)> {
        let mut kept = self.lock();
        let read: Vec<_> = kept
            .parts
            .iter()
            .filter(|(_, a, _, _)| a == attempt)
            .cloned()
            .collect();
        let out = read
            .iter()
            .map(|(_, _, epoch, part)| (*epoch, part.clone()))
            .collect();
        kept.read.extend(read);
        out
    }
    /// Only the snapshot the current end transaction tried to write, not facts kept after that read.
    pub(super) fn read_snapshot(&self, attempt: &str) -> Vec<(i64, PublicPart)> {
        self.lock()
            .read
            .iter()
            .filter(|(_, a, _, _)| a == attempt)
            .map(|(_, _, epoch, part)| (*epoch, part.clone()))
            .collect()
    }
    /// The transaction that read entries committed: they go.
    pub(super) fn committed(&self) {
        let mut kept = self.lock();
        let read = std::mem::take(&mut kept.read);
        if !read.is_empty() {
            kept.parts
                .retain(|(n, _, _, _)| !read.iter().any(|(r, _, _, _)| r == n));
        }
    }
    /// A transaction begins (or the writer takes its next request): what an earlier one read and did not commit stays.
    pub(super) fn forget_reads(&self) {
        self.lock().read.clear();
    }
}

/// A request's wait for the write lock (DC-FLK14b, reports/reviews/M3-cleanup.md): its DB_BUSY comes one busy_timeout
/// after it was submitted, however long what was queued ahead of it waited for the same lock.
#[derive(Debug, Clone, Copy)]
struct LockWait {
    /// When it was submitted plus busy_timeout.
    deadline: std::time::Instant,
    /// The connection's busy_timeout, set again once the lock is taken or given up.
    busy_timeout: std::time::Duration,
}

#[cfg(test)]
fn nothing() {}

impl Ctx<'_> {
    pub(super) fn object_gc_refreshed(&self) {
        self.hooks.object_gc_refreshed();
    }
    pub(super) fn object_gc_artifact_scan(&self, rows: usize) {
        self.hooks.object_gc_artifact_scan(rows);
    }
    pub(super) fn object_gc_tombstone(&self, sha: &str) {
        self.hooks.object_gc_tombstone(sha);
    }

    pub(super) fn public_available_bytes(&self) -> Option<u64> {
        self.hooks.public_available_bytes()
    }

    pub(super) fn public_put_step(&self, step: crate::objects::PutStep) -> std::io::Result<()> {
        self.hooks.public_put_step(step)
    }

    pub(super) fn min_free_bytes(&self) -> u64 {
        self.min_free_bytes
    }

    /// Check whether a new-writing Attempt (unknown write length -> 1 MiB reserve + `min_free_bytes`)
    /// is blocked by low space on the project filesystem holding `conn`.
    pub(super) fn writer_low_space(
        &self,
        conn: &Connection,
    ) -> Result<Option<crate::space::LowSpace>, PersistError> {
        let project_root = conn
            .path()
            .filter(|p| !p.is_empty())
            .and_then(|p| std::path::Path::new(p).parent())
            .and_then(std::path::Path::parent);
        let check = match (project_root, self.public_available_bytes()) {
            (Some(root), override_bytes) => crate::space::preflight_with(
                &root.join(".hoh"),
                None,
                self.min_free_bytes,
                override_bytes,
            ),
            (None, Some(available)) => {
                crate::space::check(available, None, self.min_free_bytes).map_err(Into::into)
            }
            (None, None) => Ok(()),
        };
        match check {
            Ok(()) => Ok(None),
            Err(crate::space::SpaceError::LowSpace(low)) => Ok(Some(low)),
            Err(crate::space::SpaceError::Io(err)) => {
                Err(PersistError::Storage(format!("statvfs preflight: {err}")))
            }
        }
    }

    /// A request outside the writer loop in a unit test: no hooks, no fence.
    #[cfg(test)]
    pub(super) fn quiet() -> Ctx<'static> {
        static RESOURCE_BUNDLE: std::sync::OnceLock<crate::resource_bundle::Bundle> =
            std::sync::OnceLock::new();
        Ctx {
            resource_bundle: RESOURCE_BUNDLE.get_or_init(crate::resource_bundle::Bundle::current),
            job: "Test",
            hooks: &super::NoFaults,
            fence: None,
            after_events: &nothing,
            commits: Box::leak(Box::default()),
            clock: None,
            lock_wait: None,
            min_free_bytes: crate::space::DEFAULT_MIN_FREE_BYTES,
            #[cfg(debug_assertions)]
            probe: "Test",
            unwritten: None,
        }
    }

    /// Now, by the store's clock.
    pub(super) fn now(&self) -> std::time::SystemTime {
        self.clock
            .map_or_else(std::time::SystemTime::now, |c| c.0.now())
    }

    /// The wall-clock time absolute deadlines are judged at, by the store's clock (the host's: ADR-020 decision 4).
    pub(super) fn wall(&self) -> std::time::SystemTime {
        self.clock
            .map_or_else(std::time::SystemTime::now, |c| c.0.wall())
    }

    /// How many of a run's events not taken in by its supervisor an end of the run reads at most
    /// (docs/adr/ADR-031.md decision 4: one step's batch, [`super::supervise::STEP`]; a test's hook may lower it).
    pub(super) fn unread_limit(&self) -> i64 {
        self.hooks.unread_limit().unwrap_or(super::supervise::STEP)
    }

    /// When the transaction that wrote event `seq` committed, by the store's clock, if this writer committed it.
    pub(super) fn committed_at(&self, seq: i64) -> Option<std::time::SystemTime> {
        self.commits.borrow().of(seq)
    }

    /// The request reached `point`.
    pub(super) fn at(&self, point: WritePoint) {
        if point == WritePoint::EventsWritten {
            (self.after_events)();
        }
        self.hooks.at(self.job, point);
    }

    /// Just before a commit: a fault hook's error fails the commit with it, and the transaction rolls back.
    pub(super) fn before_commit(&self) -> Result<(), PersistError> {
        self.hooks.before_commit()
    }

    /// The transaction committed: the unwritten registrations it read went with it (S2BP-R-304).
    fn committed(&self) {
        if let Some(unwritten) = self.unwritten {
            unwritten.committed();
        }
    }

    /// After a step of the compat manifest's replacement: a fault hook's error fails it.
    pub(super) fn manifest_at(&self, step: crate::compat_manifest::Step) -> std::io::Result<()> {
        self.hooks.manifest_at(step)
    }
}

/// The epoch of the host a writer serves (REQ-041, ADR-019 decision 2): set when that host began on the database.
#[derive(Debug, Clone)]
pub(super) struct Fence {
    project_id: String,
    host_epoch: i64,
}

/// Begin a write transaction (IMMEDIATE). Every write of the writer begins here (only `begin_host`, which moves the
/// epoch, does not), so once its host has begun every write is fenced: it goes on only while the project is still at
/// that host's epoch, else it changes 0 rows and fails as an IntegrityViolation (REQ-041 failure mode 4). The check
/// runs under the write lock, so no new host can begin between it and the commit.
pub(super) fn begin<'c>(
    conn: &'c mut Connection,
    ctx: &Ctx<'_>,
) -> Result<Transaction<'c>, PersistError> {
    let tx = immediate(conn, ctx)?;
    if let Some(unwritten) = ctx.unwritten {
        unwritten.forget_reads();
    }
    // What a transaction registers is gone by its end, by its commit (`commit`) or its rollback: a row left here is a
    // commit that went around `commit` (docs/adr/ADR-031.md decision 3).
    temp_tables(&tx)?;
    let left: Option<String> = tx
        .query_row(
            "SELECT run_id FROM temp.results_due UNION ALL SELECT run_id FROM temp.command_run LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    if let Some(run) = left {
        return Err(PersistError::IntegrityViolation(format!(
            "a transaction committed without writer::commit: what it registered for run {run} is left"
        )));
    }
    if let Some(fence) = ctx.fence {
        let current: Option<i64> = tx
            .query_row(
                "SELECT host_epoch FROM projects WHERE project_id = ?1",
                params![fence.project_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(sqlite_error)?;
        if current != Some(fence.host_epoch) {
            return Err(PersistError::IntegrityViolation(format!(
                "a write of host epoch {} of project {}, which is now at {}: 0 rows changed",
                fence.host_epoch,
                fence.project_id,
                current.map_or_else(|| "no epoch".to_owned(), |e| e.to_string())
            )));
        }
    }
    #[cfg(test)]
    super::ui::audit::begin(&tx, ctx.hooks.ui_equivalence())?;
    ctx.at(WritePoint::Begun);
    Ok(tx)
}

/// `BEGIN IMMEDIATE`, waiting for the write lock at most until the request's deadline (DC-FLK14b): what is left of
/// its busy_timeout since it was submitted, nothing once that is gone (the lock is still taken when free). The
/// connection's busy_timeout is set back right after, so the PRAGMA reads the configured value between requests.
///
/// Debug builds with `HOH_DEBUG_WRITER_WAIT` set use a busy handler that records the wait, each line naming the job
/// (ADR-041 S4, decision 34; DC-FLAKE9). Release builds never read that variable.
fn immediate<'c>(conn: &'c mut Connection, ctx: &Ctx<'_>) -> Result<Transaction<'c>, PersistError> {
    let wait = ctx.lock_wait;
    #[cfg(debug_assertions)]
    if let Some(wait) = wait {
        if let Some(path) = std::env::var_os("HOH_DEBUG_WRITER_WAIT") {
            return immediate_probed(conn, wait, std::path::Path::new(&path), ctx.probe);
        }
        return immediate_unprobed(conn, Some(wait));
    }
    immediate_unprobed(conn, wait)
}

fn immediate_unprobed(
    conn: &Connection,
    wait: Option<LockWait>,
) -> Result<Transaction<'_>, PersistError> {
    let Some(wait) = wait else {
        return Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
            .map_err(sqlite_error);
    };
    let left = wait
        .deadline
        .saturating_duration_since(std::time::Instant::now());
    // Whole milliseconds, rounded up: the DB_BUSY never comes before the deadline.
    let left = std::time::Duration::from_millis(
        u64::try_from(left.as_micros().div_ceil(1000)).unwrap_or(u64::MAX),
    )
    .min(wait.busy_timeout);
    conn.busy_timeout(left).map_err(sqlite_error)?;
    let began = Transaction::new_unchecked(conn, TransactionBehavior::Immediate);
    let reset = conn.busy_timeout(wait.busy_timeout);
    let tx = began.map_err(sqlite_error)?;
    reset.map_err(sqlite_error)?;
    Ok(tx)
}

/// Debug-only wait probe. `entered <unix_millis> <job>` before `BEGIN IMMEDIATE`, `waiting <job>` on
/// the first busy callback, `released <job>` once the lock is held, `timeout <job>` when the budget
/// is gone. `<job>` names the request ([`Job::probe_name`]), so a reader finds its own request's
/// lines by identity among the host's other jobs (DC-FLAKE9). The handler is cleared again via
/// `busy_timeout` on both success and failure.
#[cfg(debug_assertions)]
fn immediate_probed<'c>(
    conn: &'c mut Connection,
    wait: LockWait,
    path: &std::path::Path,
    job: &str,
) -> Result<Transaction<'c>, PersistError> {
    let left = wait
        .deadline
        .saturating_duration_since(std::time::Instant::now());
    let budget = std::time::Duration::from_millis(
        u64::try_from(left.as_micros().div_ceil(1000)).unwrap_or(u64::MAX),
    )
    .min(wait.busy_timeout);
    let started = std::time::Instant::now();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    probe_line(path, &format!("entered {millis} {job}"));
    let probe = path.to_path_buf();
    let (waiting, timeout) = (format!("waiting {job}"), format!("timeout {job}"));
    let mut announced = false;
    conn.busy_handler(Some(move |_count: i32| {
        if !announced {
            announced = true;
            probe_line(&probe, &waiting);
        }
        if started.elapsed() >= budget {
            probe_line(&probe, &timeout);
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        true
    }))
    .map_err(sqlite_error)?;
    let began = Transaction::new_unchecked(conn, TransactionBehavior::Immediate);
    let reset = conn.busy_timeout(wait.busy_timeout);
    match began {
        Ok(tx) => {
            probe_line(path, &format!("released {job}"));
            reset.map_err(sqlite_error)?;
            Ok(tx)
        }
        Err(error) => {
            let _ = reset;
            Err(sqlite_error(error))
        }
    }
}

#[cfg(debug_assertions)]
fn probe_line(path: &std::path::Path, line: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Send a request's answer; one that succeeded passes the Committed point first (after its commit, before its answer).
/// A request's answer, sent only once the instant its transaction committed is recorded (docs/adr/ADR-025.md
/// decision 2): a caller that moves the clock once answered cannot move that instant.
type Reply = Box<dyn FnOnce()>;

/// A job refused by the insert function because its run has stopped (`RunStopped`) has had that transaction rolled
/// back with it; the caller gets Held, the only form of it outside the writer (docs/adr/ADR-031.md correction D,
/// rule 2): no failure, nothing written, its obligation kept.
fn answer<T: 'static>(
    ctx: &Ctx<'_>,
    reply: oneshot::Sender<Result<T, PersistError>>,
    result: Result<T, PersistError>,
) -> Reply {
    let result = result.map_err(|e| match e {
        PersistError::RunStopped { run, state } => {
            ctx.hooks.held(ctx.job, &run);
            PersistError::Held { run, state }
        }
        e => e,
    });
    if result.is_ok() {
        ctx.at(WritePoint::Committed);
    }
    Box::new(move || {
        let _ = reply.send(result);
    })
}

/// Test-only fault injection inside the writer.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(super) enum Fault {
    /// Sleep before handling each request.
    Stall(std::time::Duration),
    /// Abort the process after the events of a commit are inserted, inside the open transaction.
    AbortAfterEvents,
}

/// The priority lane's capacity.
const URGENT: usize = 16;

/// A request and when it was submitted (before its caller waited for room in the queue): its lock wait ends one
/// busy_timeout after that (DC-FLK14b).
type Queued = (std::time::Instant, Job);

#[derive(Debug, Clone)]
pub(super) struct Writer {
    jobs: mpsc::Sender<Queued>,
    /// The priority lane: what is queued here is taken before anything of `jobs` (a cancel, REQ-043 behaviour 3).
    urgent: mpsc::Sender<Queued>,
    busy_timeout: std::time::Duration,
    /// Becomes true when the writer thread has ended normally: every request done, its connection closed, what it
    /// kept dropped. Its sender also goes when the thread unwinds from a panic, and then what it kept is leaked
    /// (still held) instead ([`Kept`]).
    ended: watch::Receiver<bool>,
    index_progress: watch::Receiver<Result<super::UiIndexStatus, String>>,
    /// Shared with the writer thread's requests ([`Ctx::unwritten`]).
    unwritten: std::sync::Arc<Unwritten>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Job {
    /// The request's name, as the fault hooks see it ([`FaultHooks::at`]).
    fn name(&self) -> &'static str {
        match self {
            Job::Public(..) => "Public",
            Job::PublicGroup(..) => "PublicGroup",
            Job::PublicGap(..) => "PublicGap",
            Job::PublicHanded(..) => "PublicHanded",
            Job::UiBackfill(..) => "UiBackfill",
            Job::ObjectLifecycle(..) => "ObjectLifecycle",
            Job::ObjectGcScan(..) => "ObjectGcScan",
            #[cfg(debug_assertions)]
            Job::ObjectRootsFixture(..) => "ObjectRootsFixture",
            Job::ObjectGcSweep(..) => "ObjectGcSweep",
            #[cfg(debug_assertions)]
            Job::DebugRebuildUiIndex(..) => "DebugRebuildUiIndex",
            #[cfg(debug_assertions)]
            Job::DebugUnknownEvent(..) => "DebugUnknownEvent",
            #[cfg(debug_assertions)]
            Job::DebugUnplannedTask(..) => "DebugUnplannedTask",
            #[cfg(debug_assertions)]
            Job::DebugRestampEvent(..) => "DebugRestampEvent",
            #[cfg(debug_assertions)]
            Job::DebugDropEvidenceArtifact(..) => "DebugDropEvidenceArtifact",
            Job::Commit(..) => "Commit",
            Job::EnsureProject(..) => "EnsureProject",
            Job::ScratchTask(..) => "ScratchTask",
            Job::Decide(..) => "Decide",
            Job::Fence(..) => "Fence",
            Job::Attempt(..) => "Attempt",
            Job::EndAttempt(..) => "EndAttempt",
            Job::Command(..) => "Command",
            Job::BeginHost(..) => "BeginHost",
            Job::Pragmas(..) => "Pragmas",
            Job::Outbox(..) => "Outbox",
            Job::Candidates(..) => "Candidates",
            Job::Completion(..) => "Completion",
            Job::Request(..) => "Request",
            Job::VerifierCompletion(..) => "VerifierCompletion",
            Job::VerificationReconcile(..) => "VerificationReconcile",
            Job::Recovery(..) => "Recovery",
            Job::Evidence(..) => "Evidence",
            Job::Amend(..) => "Amend",
            Job::Report(..) => "Report",
            Job::SpecReview(..) => "SpecReview",
            Job::Plan(..) => "Plan",
            Job::Round(..) => "Round",
            Job::Reconcile(..) => "Reconcile",
            // A run's pace is a write of its own kind (fault hooks tell it from an attempt's runner writes).
            Job::Runner(job, _) if matches!(**job, super::runner::RunnerJob::Pace { .. }) => "Pace",
            // SetMode's safe point is a run operation, separate from attempt receipts/effects.
            Job::Runner(job, _) if matches!(**job, super::runner::RunnerJob::Mode(..)) => "Mode",
            // The stall detector's look (docs/adr/ADR-031.md design correction C).
            Job::Runner(job, _) if matches!(**job, super::runner::RunnerJob::Stall { .. }) => {
                "Stall"
            }
            // A staffing judgment's write, a binding's (docs/adr/ADR-030.md decision 5).
            Job::Runner(job, _) if matches!(**job, super::runner::RunnerJob::Staff(..)) => "Staff",
            // A run's team checkpoint is the run's, not an attempt's write (docs/adr/ADR-022.md decision 8).
            Job::Runner(job, _) if matches!(**job, super::runner::RunnerJob::Checkpoint(..)) => {
                "Checkpoint"
            }
            // The supervisor's writes (docs/adr/ADR-025.md decisions 2, 3 and 8), no attempt's: its steps, its allocations,
            // its turns to stop and their withdrawals (TEST-021-03 kills a host in a step).
            Job::Runner(job, _)
                if matches!(
                    **job,
                    super::runner::RunnerJob::Supervise { .. }
                        | super::runner::RunnerJob::Allocate { .. }
                        | super::runner::RunnerJob::Stops { .. }
                        | super::runner::RunnerJob::WithdrawTurn(..)
                        | super::runner::RunnerJob::StepFailed(..)
                        | super::runner::RunnerJob::Dispose { .. }
                ) =>
            {
                "Supervise"
            }
            // A specification review attempt's end with its report's intake (REQ-031 behaviour 3: a test kills a host
            // at each point of it).
            Job::Runner(job, _)
                if matches!(**job, super::runner::RunnerJob::FinishedReview { .. }) =>
            {
                "FinishedReview"
            }
            Job::Runner(..) => "Runner",
            Job::Suite(job, _) => job.name(),
            Job::Control(..) => "Control",
            Job::Wake => "Wake",
            Job::Keep(..) => "Keep",
        }
    }

    /// Debug builds only: the job as the `HOH_DEBUG_WRITER_WAIT` probe names it on each of its lines: a command with
    /// its kind (`Command:PauseRun`), an outbox job with its own (`Outbox:InputSweep`), any other request by its name
    /// (DC-FLAKE9). One token, no space.
    #[cfg(debug_assertions)]
    fn probe_name(&self) -> String {
        match self {
            Job::Command(command, _) => format!("Command:{}", command.kind),
            Job::Outbox(job, _) => format!("Outbox:{}", job.kind()),
            _ => self.name().to_owned(),
        }
    }
}

impl Writer {
    /// The writer thread; `committed` gets the highest event seq after every request, so it moves only once a
    /// transaction that appended events has committed (REQ-036).
    pub(super) fn spawn(
        conn: Connection,
        options: &Options,
        committed: watch::Sender<i64>,
    ) -> Result<Writer, PersistError> {
        Self::start(conn, options, committed, || {}, || {})
    }

    #[cfg(test)]
    pub(super) fn spawn_with(
        conn: Connection,
        options: &Options,
        fault: Fault,
        committed: watch::Sender<i64>,
    ) -> Result<Writer, PersistError> {
        let before = move || {
            if let Fault::Stall(d) = fault {
                std::thread::sleep(d);
            }
        };
        let after_events = move || {
            if let Fault::AbortAfterEvents = fault {
                std::process::abort();
            }
        };
        Self::start(conn, options, committed, before, after_events)
    }

    /// `before` runs before each request and `after_events` inside a commit after its events (fault injection in
    /// tests; no-ops otherwise).
    fn start(
        mut conn: Connection,
        options: &Options,
        committed: watch::Sender<i64>,
        before: impl Fn() + Send + 'static,
        after_events: impl Fn() + Send + 'static,
    ) -> Result<Writer, PersistError> {
        let (jobs, mut rx) = mpsc::channel::<Queued>(options.queue.max(1));
        let (urgent, mut urgent_rx) = mpsc::channel::<Queued>(URGENT);
        let busy_timeout = options.busy_timeout;
        let min_free_bytes = options.min_free_bytes;
        // The claims handed out and not yet handed to a transport (ADR-018 decision 4).
        let writer_claims = Registry::default();
        let faults = options.faults.clone();
        let clock = options.clock.clone();
        let resource_bundle = options.resource_bundle.clone();
        let (end, ended) = watch::channel(false);
        // Derived readiness is observable error data, also when a migration test deliberately
        // opens only an older schema. It must not prevent opening the authoritative store.
        let (index_changed, index_progress) =
            watch::channel(super::ui::status(&conn).map_err(|error| error.to_string()));
        let unwritten = std::sync::Arc::new(Unwritten::default());
        let kept_unwritten = unwritten.clone();
        std::thread::Builder::new()
            .name("hoh-db-writer".to_owned())
            .spawn(move || {
                // Ends when every handle is gone and every queued request is done.
                let mut kept = Kept(Vec::new());
                // However the thread ends, a panic included, no guard can hand its row over afterwards (M2T04R-402).
                let _closer = Closer(writer_claims.clone());
                // The epoch of the host this writer serves, once it has begun (ADR-019 decision 2).
                let mut fence: Option<Fence> = None;
                // When each of its transactions committed, by the store's clock (docs/adr/ADR-025.md decision 2).
                let commits = std::cell::RefCell::new(super::supervise::CommitTimes::default());
                let mut pending_index_failure: Option<super::ui::LiveIndexFailure> = None;
                let mut last_backfill_error: Option<String> = None;
                loop {
                    // The priority lane first; a queued request after it (ADR-021 decision 8a). When every handle is
                    // gone, what is left of the lane is still done.
                    let (submitted, job) = match urgent_rx.try_recv() {
                        Ok(job) => job,
                        Err(_) => match rx.blocking_recv() {
                            Some(job) => job,
                            None => match urgent_rx.try_recv() {
                                Ok(job) => job,
                                Err(_) => break,
                            },
                        },
                    };
                    if matches!(job, Job::Wake) {
                        continue;
                    }
                    before();
                    let job_name = job.name();
                    faults.before_job(job_name);
                    #[cfg(debug_assertions)]
                    let probe = job.probe_name();
                    let ctx = Ctx {
                        resource_bundle: &resource_bundle,
                        job: job.name(),
                        hooks: faults.as_ref(),
                        fence: fence.as_ref(),
                        after_events: &after_events,
                        commits: &commits,
                        clock: clock.as_ref(),
                        lock_wait: Some(LockWait {
                            deadline: submitted + busy_timeout,
                            busy_timeout,
                        }),
                        min_free_bytes,
                        #[cfg(debug_assertions)]
                        probe: &probe,
                        unwritten: Some(&kept_unwritten),
                    };
                    kept_unwritten.forget_reads();
                    let mut deferred: Option<Reply> = None;
                    match job {
                        #[cfg(debug_assertions)]
                        Job::ObjectRootsFixture(reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::object_lifecycle::fixtures::seed(&mut conn, &ctx),
                            ));
                        }

                        Job::ObjectGcScan(root, grace, mark, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::object_lifecycle::scan(&mut conn, &root, grace, mark, &ctx),
                            ));
                        }
                        Job::ObjectGcSweep(scan, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::object_lifecycle::sweep(&mut conn, scan, &ctx),
                            ));
                        }

                        Job::ObjectLifecycle(request, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::object_lifecycle::apply(&mut conn, request, &ctx),
                            ));
                        }
                        Job::Public(attempt, epoch, part, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::public::native(&mut conn, &attempt, epoch, &part, &ctx),
                            ));
                        }
                        Job::PublicGroup(attempt, epoch, parts, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::public::native_group(
                                    &mut conn, &attempt, epoch, &parts, &ctx,
                                ),
                            ));
                        }
                        Job::PublicGap(attempt, epoch, drop, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::public::dropped(&mut conn, &attempt, epoch, &drop, &ctx),
                            ));
                        }
                        Job::PublicHanded(attempt, keys, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::public::committed_parts(&conn, &attempt, &keys),
                            ));
                        }
                        Job::UiBackfill(reply) => {
                            let outcome = super::ui::backfill(&mut conn, &ctx);
                            match &outcome {
                                Ok(_) => last_backfill_error = None,
                                Err(error) => {
                                    last_backfill_error = Some(format!("backfill: {error}"));
                                }
                            }
                            deferred = Some(answer(&ctx, reply, outcome));
                        }
                        #[cfg(debug_assertions)]
                        Job::DebugRebuildUiIndex(finish, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::ui::debug_rebuild(&mut conn, finish, &ctx),
                            ));
                        }
                        #[cfg(debug_assertions)]
                        Job::DebugUnknownEvent(event, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                debug_insert_unknown_event(&mut conn, &event, &ctx),
                            ));
                        }
                        #[cfg(debug_assertions)]
                        Job::DebugUnplannedTask(task, reply) => {
                            let [run, task, role] = *task;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                debug_insert_unplanned_task_in(&mut conn, &run, &task, &role, &ctx),
                            ));
                        }
                        #[cfg(debug_assertions)]
                        Job::DebugRestampEvent(seq, created_at, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                debug_restamp_event_in(&mut conn, seq, &created_at, &ctx),
                            ));
                        }
                        #[cfg(debug_assertions)]
                        Job::DebugDropEvidenceArtifact(evidence, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                debug_drop_evidence_artifact_in(&mut conn, &evidence, &ctx),
                            ));
                        }
                        Job::Commit(commit, reply) => {
                            deferred = Some(answer(&ctx, reply, apply(&mut conn, &commit, &ctx)));
                        }
                        Job::Command(command, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                commands::submit(&mut conn, &command, &ctx),
                            ));
                        }
                        Job::BeginHost(ids, reply) => {
                            let started = commands::begin_host(&mut conn, &ids.0, &ids.1);
                            let begun = started.as_ref().ok().map(|s| Fence {
                                project_id: s.project_id.clone(),
                                host_epoch: s.host_epoch,
                            });
                            deferred = Some(answer(&ctx, reply, started));
                            if begun.is_some() {
                                fence = begun;
                            }
                        }
                        Job::Pragmas(reply) => {
                            let _ = reply.send(super::pragmas(&conn));
                        }
                        Job::Outbox(job, reply) => {
                            // A claim travels as a guard registered here: dropped before it is handed to a
                            // transport, wherever that happens, it is returned and undone (M2T04R-100, -200).
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                run_outbox(&mut conn, *job, &writer_claims, &ctx),
                            ));
                        }
                        Job::Amend(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::evidence::amend(&mut conn, &job.0, &job.1, &ctx),
                            ));
                        }
                        Job::Evidence(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::evidence::record(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::Candidates(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::candidates::freeze(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::Completion(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::completion::complete(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::Recovery(job, reply) => {
                            let (candidate, outcome, now, at_start) = *job;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::closing::record_recovery(
                                    &mut conn, &candidate, &outcome, now, at_start, &ctx,
                                ),
                            ));
                        }
                        Job::VerificationReconcile(job, reply) => {
                            let (run_id, pending) = *job;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::closing::reconcile(&mut conn, &run_id, &pending, &ctx),
                            ));
                        }
                        Job::VerifierCompletion(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::completion::complete_verifier(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::Report(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::reports::record(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::SpecReview(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::spec_review::record(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::Request(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::verification::request(&mut conn, &job, &ctx),
                            ));
                        }
                        Job::Plan(request, reply) => {
                            let (run_id, plan) = *request;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::plan::import(&mut conn, &run_id, &plan, &ctx),
                            ));
                        }
                        Job::Round(request, reply) => {
                            let (run_id, context) = *request;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::rounds::round(&mut conn, &run_id, &context, &ctx),
                            ));
                        }
                        Job::Reconcile(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::reconcile::run(&mut conn, *job, &ctx),
                            ));
                        }
                        Job::Runner(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::runner::run(&mut conn, *job, &ctx),
                            ));
                        }
                        Job::Suite(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::suites::run(&mut conn, *job, &ctx),
                            ));
                        }
                        Job::Control(job, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                super::control::run(&mut conn, *job, &ctx),
                            ));
                        }
                        Job::Keep(held, reply) => {
                            kept.0.push(held);
                            let _ = reply.send(Ok(()));
                        }
                        // Taken above: it only wakes the loop.
                        Job::Wake => {}
                        Job::EnsureProject(id, repo, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                ensure_project(&mut conn, &id, &repo, &ctx),
                            ));
                        }
                        Job::ScratchTask(ids, reply) => {
                            deferred =
                                Some(answer(&ctx, reply, scratch_task(&mut conn, &ids, &ctx)));
                        }
                        Job::Attempt(job, reply) => {
                            deferred =
                                Some(answer(&ctx, reply, attempts::apply(&mut conn, &job, &ctx)));
                        }
                        Job::EndAttempt(request, reply) => {
                            let (change, latch) = *request;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                attempts::end(&mut conn, &change, &latch, &ctx),
                            ));
                        }
                        Job::Decide(request, reply) => {
                            let (proposal, context) = *request;
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                decide::decide(&mut conn, &proposal, &context, &ctx),
                            ));
                        }
                        Job::Fence(message, reply) => {
                            deferred = Some(answer(
                                &ctx,
                                reply,
                                decide::commander_message(&mut conn, &message, &ctx),
                            ));
                        }
                    }
                    if let Some(error) = super::ui::take_live_failure() {
                        pending_index_failure = Some(error);
                    }
                    // The original result is preserved. This separate recovery transaction only
                    // invalidates the derived view and arms one durable build after source rollback.
                    let mut recovery_error = None;
                    if let Some(error) = pending_index_failure.as_ref() {
                        let recovery_ctx = Ctx {
                            resource_bundle: &resource_bundle,
                            job: "UiRecovery",
                            hooks: faults.as_ref(),
                            fence: fence.as_ref(),
                            after_events: &after_events,
                            commits: &commits,
                            clock: clock.as_ref(),
                            lock_wait: Some(LockWait {
                                deadline: submitted + busy_timeout,
                                busy_timeout,
                            }),
                            min_free_bytes,
                            #[cfg(debug_assertions)]
                            probe: "UiRecovery",
                            unwritten: None,
                        };
                        match super::ui::recover_live_failure(&mut conn, error, &recovery_ctx) {
                            Ok(_) => {
                                pending_index_failure = None;
                            }
                            Err(recovery) => {
                                recovery_error =
                                    Some(format!("{}; index recovery: {recovery}", error.1));
                            }
                        }
                    }
                    // Only what has committed is visible to this connection's next read.
                    // Its commit instant: read after its COMMIT, before its answer, by the store's clock
                    // (docs/adr/ADR-025.md decision 2), whatever the request was.
                    if let Ok(now) = commands::max_seq(&conn) {
                        let at = clock
                            .as_ref()
                            .map_or_else(std::time::SystemTime::now, |c| c.0.now());
                        committed.send_if_modified(|seq| {
                            let moved = now > *seq;
                            if moved {
                                commits.borrow_mut().record(*seq, now, at);
                                *seq = now;
                            }
                            moved
                        });
                    }
                    // Publish only the durable state visible after the request's transaction.
                    // Errors (including the latest failed UiBackfill batch until a later batch
                    // succeeds or the index becomes ready, M4T03S5-801) are retained as data for
                    // observers and the Host supervisor, never converted to ready.
                    let index_state = match recovery_error {
                        Some(error) => Err(error),
                        None => match super::ui::status(&conn) {
                            Ok(status) if status.index_ready => {
                                last_backfill_error = None;
                                Ok(status)
                            }
                            Ok(status) => match last_backfill_error.as_ref() {
                                Some(error) => Err(error.clone()),
                                None => Ok(status),
                            },
                            Err(error) => Err(error.to_string()),
                        },
                    };
                    index_changed.send_if_modified(|previous| {
                        if *previous == index_state {
                            false
                        } else {
                            *previous = index_state;
                            true
                        }
                    });
                    if let Some(send) = deferred {
                        faults.answered(job_name, submitted.elapsed());
                        send();
                    }
                }
                // Every claim not handed to a transport is undone before the store closes, the guards of some
                // still alive: they cannot be handed over any more (M2T04R-301). Then the connection, then what was
                // kept (a lock goes only after the last write), then the word.
                let left = writer_claims.close_and_take_all();
                let close = Ctx {
                    resource_bundle: &resource_bundle,
                    job: "Close",
                    hooks: faults.as_ref(),
                    fence: fence.as_ref(),
                    after_events: &after_events,
                    commits: &commits,
                    clock: clock.as_ref(),
                    lock_wait: None,
                    min_free_bytes,
                    #[cfg(debug_assertions)]
                    probe: "Close",
                    unwritten: None,
                };
                let _ = super::outbox::unclaim_all(&mut conn, &left, &close);
                drop(conn);
                drop(kept);
                let _ = end.send(true);
            })
            .map_err(|e| PersistError::Storage(format!("cannot start the writer thread: {e}")))?;
        Ok(Writer {
            jobs,
            urgent,
            busy_timeout: options.busy_timeout,
            ended,
            index_progress,
            unwritten,
        })
    }

    /// Keeps the held answers' registrations an aborted public drain of `attempt` could not store ([`Unwritten`]).
    pub(super) fn keep_unwritten(&self, attempt: &str, epoch: i64, parts: Vec<PublicPart>) {
        self.unwritten.keep(attempt, epoch, parts);
    }

    /// Debug-only observation of the real handover store (FLAKE25-R-151).
    #[cfg(debug_assertions)]
    pub(super) fn unwritten_count(&self, attempt: &str) -> usize {
        self.unwritten
            .lock()
            .parts
            .iter()
            .filter(|(_, a, _, _)| a == attempt)
            .count()
    }

    /// What [`Unwritten`] keeps for `attempt` (tests).
    #[cfg(test)]
    pub(super) fn unwritten_of(&self, attempt: &str) -> Vec<(i64, PublicPart)> {
        self.unwritten.of(attempt)
    }

    pub(super) fn ui_index_changes(&self) -> watch::Receiver<Result<super::UiIndexStatus, String>> {
        self.index_progress.clone()
    }

    async fn submit<T>(
        &self,
        job: impl FnOnce(oneshot::Sender<Result<T, PersistError>>) -> Job,
    ) -> Result<T, PersistError> {
        let (tx, rx) = oneshot::channel();
        let submitted = std::time::Instant::now();
        match self
            .jobs
            .send_timeout((submitted, job(tx)), self.busy_timeout)
            .await
        {
            Ok(()) => {}
            Err(mpsc::error::SendTimeoutError::Timeout(_)) => {
                return Err(PersistError::Busy(format!(
                    "the writer queue stayed full for {:?}",
                    self.busy_timeout
                )));
            }
            Err(mpsc::error::SendTimeoutError::Closed(_)) => {
                return Err(PersistError::WriterStopped);
            }
        }
        rx.await.map_err(|_| PersistError::WriterStopped)?
    }

    /// [`Writer::submit`] through the priority lane: taken before anything queued (ADR-021 decision 8a). A wake goes
    /// into the queue too, for a writer waiting on it; a full queue means the writer is busy and looks at the lane
    /// before its next request anyway.
    async fn submit_urgent<T>(
        &self,
        job: impl FnOnce(oneshot::Sender<Result<T, PersistError>>) -> Job,
    ) -> Result<T, PersistError> {
        let (tx, rx) = oneshot::channel();
        let submitted = std::time::Instant::now();
        match self
            .urgent
            .send_timeout((submitted, job(tx)), self.busy_timeout)
            .await
        {
            Ok(()) => {}
            Err(mpsc::error::SendTimeoutError::Timeout(_)) => {
                return Err(PersistError::Busy(format!(
                    "the writer's priority lane stayed full for {:?}",
                    self.busy_timeout
                )));
            }
            Err(mpsc::error::SendTimeoutError::Closed(_)) => {
                return Err(PersistError::WriterStopped);
            }
        }
        let _ = self.jobs.try_send((std::time::Instant::now(), Job::Wake));
        rx.await.map_err(|_| PersistError::WriterStopped)?
    }

    pub(super) async fn record_public(
        &self,
        attempt: String,
        epoch: i64,
        part: crate::public_output::PublicPart,
    ) -> Result<Option<i64>, PersistError> {
        self.submit(|reply| Job::Public(attempt, epoch, Box::new(part), reply))
            .await
    }

    pub(super) async fn record_public_group(
        &self,
        attempt: String,
        epoch: i64,
        parts: Vec<crate::public_output::PublicPart>,
    ) -> Result<Vec<Option<i64>>, PersistError> {
        self.submit(|reply| Job::PublicGroup(attempt, epoch, parts, reply))
            .await
    }

    pub(super) async fn committed_public_parts(
        &self,
        attempt: String,
        keys: HandedKeys,
    ) -> Result<Vec<crate::public_output::CommittedPart>, PersistError> {
        // The normal lane, behind a group already handed to the writer. The priority lane would
        // answer before that group and report its committed parts as still unrecorded (C5SSE-R-203).
        self.submit(|reply| Job::PublicHanded(attempt, keys, reply))
            .await
    }

    pub(super) async fn record_public_gap(
        &self,
        attempt: String,
        epoch: i64,
        drop: crate::public_output::PublicDrop,
    ) -> Result<Option<i64>, PersistError> {
        self.submit(|reply| Job::PublicGap(attempt, epoch, Box::new(drop), reply))
            .await
    }

    #[cfg(debug_assertions)]
    pub(super) async fn object_roots_fixture(&self) -> Result<Vec<(String, String)>, PersistError> {
        self.submit(Job::ObjectRootsFixture).await
    }
    pub(super) async fn object_gc_scan(
        &self,
        root: std::path::PathBuf,
        grace: std::time::Duration,
        mark: super::object_lifecycle::Mark,
    ) -> Result<super::ObjectScan, PersistError> {
        self.submit(|reply| Job::ObjectGcScan(root, grace, mark, reply))
            .await
    }
    pub(super) async fn object_gc_sweep(
        &self,
        scan: super::ObjectScan,
    ) -> Result<(super::ObjectScan, super::GcReport), PersistError> {
        self.submit(|reply| Job::ObjectGcSweep(scan, reply)).await
    }
    pub(super) async fn object_lifecycle(
        &self,
        request: super::object_lifecycle::Request,
    ) -> Result<(), PersistError> {
        self.submit(|reply| Job::ObjectLifecycle(request, reply))
            .await
    }

    pub(super) async fn ui_backfill(&self) -> Result<super::UiIndexStatus, PersistError> {
        self.submit(Job::UiBackfill).await
    }

    #[cfg(debug_assertions)]
    pub(super) async fn debug_rebuild_ui_index(
        &self,
        finish: bool,
    ) -> Result<super::UiIndexStatus, PersistError> {
        self.submit(|tx| Job::DebugRebuildUiIndex(finish, tx)).await
    }

    #[cfg(debug_assertions)]
    pub(super) async fn debug_commit_unknown_event(
        &self,
        event: DebugUnknownEvent,
    ) -> Result<i64, PersistError> {
        self.submit(|tx| Job::DebugUnknownEvent(event, tx)).await
    }

    #[cfg(debug_assertions)]
    pub(super) async fn debug_insert_unplanned_task(
        &self,
        run_id: String,
        task_id: String,
        role: String,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::DebugUnplannedTask(Box::new([run_id, task_id, role]), tx))
            .await
    }

    #[cfg(debug_assertions)]
    pub(super) async fn debug_restamp_event(
        &self,
        seq: i64,
        created_at: String,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::DebugRestampEvent(seq, created_at, tx))
            .await
    }

    #[cfg(debug_assertions)]
    pub(super) async fn debug_drop_evidence_artifact(
        &self,
        evidence_id: String,
    ) -> Result<String, PersistError> {
        self.submit(|tx| Job::DebugDropEvidenceArtifact(evidence_id, tx))
            .await
    }

    pub(super) async fn commit(&self, commit: Commit) -> Result<Committed, PersistError> {
        self.submit(|tx| Job::Commit(commit, tx)).await
    }

    pub(super) async fn decide(
        &self,
        proposal: Proposal,
        context: Context,
    ) -> Result<Decided, PersistError> {
        self.submit(|tx| Job::Decide(Box::new((proposal, context)), tx))
            .await
    }

    pub(super) async fn fence(
        &self,
        message: crate::protocol::Message,
    ) -> Result<decide::Fenced, PersistError> {
        self.submit(|tx| Job::Fence(Box::new(message), tx)).await
    }

    pub(super) async fn attempt(&self, job: AttemptJob) -> Result<(), PersistError> {
        self.submit(|tx| Job::Attempt(Box::new(job), tx)).await
    }

    pub(super) async fn suite(
        &self,
        job: super::suites::SuiteJob,
    ) -> Result<super::suites::SuiteDone, PersistError> {
        self.submit(|tx| Job::Suite(Box::new(job), tx)).await
    }

    pub(super) async fn outbox(&self, job: OutboxJob) -> Result<OutboxDone, PersistError> {
        self.submit(|tx| Job::Outbox(Box::new(job), tx)).await
    }

    pub(super) async fn amend(
        &self,
        key: super::evidence::AcceptanceKey,
        status: String,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::Amend(Box::new((key, status)), tx))
            .await
    }

    pub(super) async fn record_evidence(
        &self,
        recording: super::evidence::Recording,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::Evidence(Box::new(recording), tx))
            .await
    }

    pub(super) async fn freeze_candidate(
        &self,
        freeze: super::candidates::Freeze,
    ) -> Result<super::candidates::Frozen, PersistError> {
        self.submit(|tx| Job::Candidates(Box::new(freeze), tx))
            .await
    }

    pub(super) async fn complete_writer_attempt(
        &self,
        completion: super::completion::WriterCompletion,
    ) -> Result<super::completion::WriterCompleted, PersistError> {
        self.submit(|tx| Job::Completion(Box::new(completion), tx))
            .await
    }

    pub(super) async fn record_recovery(
        &self,
        candidate: String,
        outcome: super::closing::RecoveryOutcome,
        now: std::time::SystemTime,
        at_start: bool,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::Recovery(Box::new((candidate, outcome, now, at_start)), tx))
            .await
    }

    pub(super) async fn reconcile_verification(
        &self,
        run_id: String,
        pending: std::collections::BTreeSet<String>,
    ) -> Result<super::closing::Reconciled, PersistError> {
        self.submit(|tx| Job::VerificationReconcile(Box::new((run_id, pending)), tx))
            .await
    }

    pub(super) async fn complete_verifier_attempt(
        &self,
        completion: super::completion::VerifierCompletion,
    ) -> Result<super::completion::VerifierCompleted, PersistError> {
        self.submit(|tx| Job::VerifierCompletion(Box::new(completion), tx))
            .await
    }

    pub(super) async fn record_report(
        &self,
        intake: super::reports::ReportIntake,
    ) -> Result<super::reports::IntakeState, PersistError> {
        self.submit(|tx| Job::Report(Box::new(intake), tx)).await
    }

    pub(super) async fn intake_spec_review(
        &self,
        intake: super::spec_review::SpecReviewIntake,
    ) -> Result<super::spec_review::SpecReviewTaken, PersistError> {
        self.submit(|tx| Job::SpecReview(Box::new(intake), tx))
            .await
    }

    pub(super) async fn verifier_request(
        &self,
        request: super::verification::VerifierRequest,
    ) -> Result<Option<String>, PersistError> {
        self.submit(|tx| Job::Request(Box::new(request), tx)).await
    }

    pub(super) async fn import_plan(
        &self,
        run_id: String,
        plan: serde_json::Value,
    ) -> Result<super::plan::Imported, PersistError> {
        self.submit(|tx| Job::Plan(Box::new((run_id, plan)), tx))
            .await
    }

    pub(super) async fn schedule_round(
        &self,
        run_id: String,
        context: Context,
    ) -> Result<super::rounds::RoundOutcome, PersistError> {
        self.submit(|tx| Job::Round(Box::new((run_id, context)), tx))
            .await
    }

    pub(super) async fn runner(
        &self,
        job: super::runner::RunnerJob,
    ) -> Result<super::runner::RunnerDone, PersistError> {
        self.submit(|tx| Job::Runner(Box::new(job), tx)).await
    }

    pub(super) async fn reconcile(
        &self,
        job: super::reconcile::ReconcileJob,
    ) -> Result<super::reconcile::ReconcileDone, PersistError> {
        self.submit(|tx| Job::Reconcile(Box::new(job), tx)).await
    }

    pub(super) async fn control(
        &self,
        job: super::control::ControlJob,
    ) -> Result<super::control::ControlDone, PersistError> {
        // A cancel's passes and its last transaction take the priority lane too (ADR-021 decision 8a).
        if matches!(
            job,
            super::control::ControlJob::CancelPass(_)
                | super::control::ControlJob::FinishCancel { .. }
        ) {
            return self
                .submit_urgent(|tx| Job::Control(Box::new(job), tx))
                .await;
        }
        self.submit(|tx| Job::Control(Box::new(job), tx)).await
    }

    pub(super) async fn end_attempt(
        &self,
        change: AttemptMove,
        latch: CancelLatch,
    ) -> Result<AttemptState, PersistError> {
        self.submit(|tx| Job::EndAttempt(Box::new((change, latch)), tx))
            .await
    }

    pub(super) async fn ensure_project(
        &self,
        project_id: String,
        repo_path: String,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::EnsureProject(project_id, repo_path, tx))
            .await
    }

    pub(super) async fn command(
        &self,
        command: SubmitCommand,
    ) -> Result<CommandOutcome, PersistError> {
        // A cancel takes the priority lane (REQ-043 behaviour 3).
        if command.target
            == super::commands::RunTarget::To(crate::protocol::RunState::CancelRequested)
        {
            return self
                .submit_urgent(|tx| Job::Command(Box::new(command), tx))
                .await;
        }
        self.submit(|tx| Job::Command(Box::new(command), tx)).await
    }

    pub(super) async fn begin_host(
        &self,
        project_id: String,
        repo_path: String,
    ) -> Result<HostStart, PersistError> {
        self.submit(|tx| Job::BeginHost(Box::new((project_id, repo_path)), tx))
            .await
    }

    pub(super) async fn pragmas(&self) -> Result<Pragmas, PersistError> {
        self.submit(Job::Pragmas).await
    }

    pub(super) async fn keep(
        &self,
        held: Box<dyn std::any::Any + Send>,
    ) -> Result<(), PersistError> {
        self.submit(|tx| Job::Keep(held, tx)).await
    }

    /// Whether the writer thread still takes requests.
    pub(super) fn alive(&self) -> bool {
        !self.jobs.is_closed()
    }

    /// Resolves once the writer thread has ended: true when it finished (the word is sent after its last job), false
    /// when it ended by a panic (the sender went without the word).
    pub(super) fn ended(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        let mut ended = self.ended.clone();
        async move {
            loop {
                if *ended.borrow_and_update() {
                    return true;
                }
                if ended.changed().await.is_err() {
                    return *ended.borrow();
                }
            }
        }
    }

    pub(super) async fn scratch_task(&self, ids: [String; 4]) -> Result<(), PersistError> {
        self.submit(|tx| Job::ScratchTask(Box::new(ids), tx)).await
    }
}

/// [`super::Store::scratch_task`]: the rows, in one IMMEDIATE transaction, only where no run exists.
fn scratch_task(
    conn: &mut Connection,
    ids: &[String; 4],
    ctx: &Ctx<'_>,
) -> Result<(), PersistError> {
    let [project_id, repo_path, run_id, task_id] = ids;
    let tx = begin(conn, ctx)?;
    let runs: i64 = tx
        .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    if runs > 0 {
        return Err(PersistError::NotScratch(format!(
            "the database already has {runs} run(s)"
        )));
    }
    let now = crate::time::now_rfc3339();
    let spec_id = format!("{run_id}-spec");
    tx.execute(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(project_id) DO NOTHING",
        params![project_id, repo_path, now],
    )
    .map_err(sqlite_error)?;
    tx.execute(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES (?1, ?2, ?3, 1)",
        params![spec_id, project_id, "0".repeat(64)],
    )
    .map_err(sqlite_error)?;
    tx.execute(
        "INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES (?1, ?2, ?3, 'RUNNING', 'AUTO', ?4)",
        params![run_id, project_id, spec_id, now],
    )
    .map_err(sqlite_error)?;
    tx.execute(
        "INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES (?1, ?2, ?3, 'LEASED', 'doctor', 1)",
        params![task_id, run_id, spec_id],
    )
    .map_err(sqlite_error)?;
    commit_unhooked(tx, ctx)
}

fn ensure_project(
    conn: &mut Connection,
    project_id: &str,
    repo_path: &str,
    ctx: &Ctx<'_>,
) -> Result<(), PersistError> {
    let tx = begin(conn, ctx)?;
    tx.execute(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(project_id) DO NOTHING",
        params![project_id, repo_path, crate::time::now_rfc3339()],
    )
    .map_err(sqlite_error)?;
    commit_unhooked(tx, ctx)
}

/// One commit as one IMMEDIATE transaction; any error drops (rolls back) the transaction.
fn apply(conn: &mut Connection, writes: &Commit, ctx: &Ctx<'_>) -> Result<Committed, PersistError> {
    let tx = begin(conn, ctx)?;
    let done = write(&tx, writes, ctx)?;
    commit(tx, ctx)?;
    Ok(done)
}

/// The kind of the record that names the native session a later turn of a HoH session resumes: written only by the
/// runner's settle of a turn that completed, through [`write_session_native`]; every other writer is refused
/// (docs/adr/ADR-024.md decision 4, M2T17R-700).
pub(super) const SESSION_NATIVE: ProducedEventKind = ProducedEventKind::SessionNative;

/// The record that turn `attempt_id` of HoH session `session_id` completed with the agent's native session `native`
/// (decision 4): the only way a session.native event is written, inside the settle's own transaction.
pub(super) fn write_session_native(
    tx: &Transaction<'_>,
    project_id: &str,
    run_id: &str,
    attempt_id: &str,
    session_id: &str,
    native: &str,
) -> Result<(), PersistError> {
    insert_event(
        tx,
        &NewEvent {
            project_id: project_id.to_owned(),
            event_id: crate::ids::child_id(attempt_id, SESSION_NATIVE.as_str()),
            run_id: Some(run_id.to_owned()),
            kind: SESSION_NATIVE,
            payload: serde_json::json!({"session_id": session_id, "native_id": native, "attempt_id": attempt_id}),
            intent: Intent::Progress,
        },
    )?;
    Ok(())
}

/// The writes of `commit` inside the caller's transaction.
pub(super) fn write(
    tx: &Transaction<'_>,
    commit: &Commit,
    ctx: &Ctx<'_>,
) -> Result<Committed, PersistError> {
    let mut revisions = Vec::with_capacity(commit.cas.len());
    for cas in &commit.cas {
        revisions.push(compare_and_set(tx, cas, ctx)?);
        // A run that enters a stopping state gets its run.result at the end of the transaction, if it is still in one
        // then (docs/adr/ADR-031.md decision 3); so does a run in G moved without a change of state (a Touch): its
        // revision moved, and a stopped run is read by its result of the revision it is at (hold.rs, M2T13R-02).
        let due = match cas.change {
            Change::Run(to) => crate::exit::run_code(to).is_some(),
            Change::Touch(Entity::Run) => super::hold::in_g(tx, &cas.id)?,
            _ => false,
        };
        if due {
            tx.execute(
                "INSERT OR IGNORE INTO temp.results_due(run_id) VALUES (?1)",
                params![cas.id],
            )
            .map_err(sqlite_error)?;
        }
    }
    ctx.at(WritePoint::StateWritten);
    let mut event_seqs = Vec::with_capacity(commit.events.len());
    for event in &commit.events {
        if event.kind == SESSION_NATIVE {
            return Err(PersistError::IntegrityViolation(format!(
                "event {}: {SESSION_NATIVE} is written only by the settle of a turn that completed",
                event.event_id
            )));
        }
        event_seqs.push(insert_event(tx, event)?);
    }
    // A run leaves BLOCKED only with every blocker claim released, this commit's releases counted
    // (docs/adr/ADR-025.md decision 5).
    for cas in &commit.cas {
        if let Change::Unblock(to) = cas.change {
            let open = super::blockers::Claims::load(tx, "", &cas.id)?.reasons();
            if !open.is_empty() {
                return Err(PersistError::IllegalTransition {
                    entity: Entity::Run,
                    id: cas.id.clone(),
                    from: RunState::Blocked.as_str().to_owned(),
                    to: to.as_str().to_owned(),
                    why: format!(
                        "blocker claims are open: {}",
                        open.iter()
                            .map(|r| r.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    details: None,
                });
            }
        }
    }
    ctx.at(WritePoint::EventsWritten);
    for message in &commit.outbox {
        let seq = *event_seqs.get(message.event).ok_or_else(|| {
            PersistError::IntegrityViolation(format!(
                "outbox message {} refers to event {} of a commit with {} events",
                message.message_id,
                message.event,
                event_seqs.len()
            ))
        })?;
        tx.execute(
            "INSERT INTO outbox(message_id, event_seq, run_id, recipient_role, role_epoch, payload_json, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'PENDING')",
            params![
                message.message_id,
                seq,
                message.run_id,
                message.recipient_role,
                message.role_epoch,
                message.payload.to_string()
            ],
        )
        .map_err(sqlite_error)?;
    }
    ctx.at(WritePoint::OutboxWritten);
    Ok(Committed {
        revisions,
        event_seqs,
    })
}

/// The writer connection's TEMP tables (docs/adr/ADR-031.md decision 3 and correction D), only on that connection and
/// rolled back with a transaction: `results_due`, the runs whose `run.result` this transaction's [`commit`] judges, and
/// `command_run`, the run of the command it accepts.
pub(super) fn temp_tables(conn: &Connection) -> Result<(), PersistError> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS results_due(run_id TEXT PRIMARY KEY); \
         CREATE TEMP TABLE IF NOT EXISTS command_run(run_id TEXT PRIMARY KEY);",
    )
    .map_err(sqlite_error)
}

/// Run `run_id`'s result judged at the end of this transaction (docs/adr/ADR-031.md decision 7, E3; the ADR's
/// `Commit.results`): an input command that leaves it in a stopping state ends the commit with its `run.result`.
pub(super) fn result_due(tx: &Transaction<'_>, run_id: &str) -> Result<(), PersistError> {
    tx.execute(
        "INSERT OR IGNORE INTO temp.results_due(run_id) VALUES (?1)",
        params![run_id],
    )
    .map(drop)
    .map_err(sqlite_error)
}

/// The end of a write transaction of the writer (docs/adr/ADR-031.md decision 3): [`finish`], then the fault hooks'
/// word (an error fails the commit and the transaction rolls back), then the commit.
pub(super) fn commit(tx: Transaction<'_>, ctx: &Ctx<'_>) -> Result<(), PersistError> {
    finish(&tx, ctx)?;
    #[cfg(test)]
    check_test_invariants(&tx)?;
    ctx.before_commit()?;
    let db = tx.path().map(std::path::PathBuf::from);
    tx.commit().map_err(|e| commit_error(e, db.as_deref()))?;
    ctx.committed();
    Ok(())
}

/// [`commit`] for the transactions that never were a point of the fault hooks (CR-006): no `before_commit` hook; a failed
/// commit is mapped as [`commit`] maps it ([`commit_error`]).
pub(super) fn commit_unhooked(tx: Transaction<'_>, ctx: &Ctx<'_>) -> Result<(), PersistError> {
    finish(&tx, ctx)?;
    #[cfg(test)]
    check_test_invariants(&tx)?;
    let db = tx.path().map(std::path::PathBuf::from);
    tx.commit().map_err(|e| commit_error(e, db.as_deref()))?;
    ctx.committed();
    Ok(())
}

/// What every write transaction of the writer does last (docs/adr/ADR-031.md decisions 3 and 4): each run registered in
/// it that ended (COMPLETED, FAILED, CANCELLED) has its supervision folded in first, in run id order
/// ([`super::supervise::tail`]); then each run registered that is in a stopping state E now gets its `run.result`, in
/// run id order, the last events of the transaction, an ended run's supervisor cursor set to it; what it registered is
/// emptied. A command's run in a terminal state now is an IntegrityViolation: no command is accepted on a terminal run
/// (correction D).
fn finish(tx: &Transaction<'_>, ctx: &Ctx<'_>) -> Result<(), PersistError> {
    let ended: Option<String> = tx
        .query_row(
            "SELECT c.run_id FROM temp.command_run c JOIN main.runs r ON r.run_id = c.run_id \
             WHERE r.state IN ('COMPLETED', 'FAILED', 'CANCELLED') ORDER BY c.run_id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    if let Some(run) = ended {
        return Err(PersistError::IntegrityViolation(format!(
            "a command was accepted for run {run}, which has ended"
        )));
    }
    // A command's run in G ends with its result (E3), so it is moved: a stopped run's events are a command's only, and
    // its stop is read by its result of the revision it is at (hold.rs, M2T13R-02).
    let unmoved: Option<String> = tx
        .query_row(
            &format!(
                "SELECT c.run_id FROM temp.command_run c JOIN main.runs r ON r.run_id = c.run_id \
                 WHERE r.state IN ({}) AND c.run_id NOT IN (SELECT run_id FROM temp.results_due) \
                 ORDER BY c.run_id LIMIT 1",
                super::hold::G
            ),
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    if let Some(run) = unmoved {
        return Err(PersistError::IntegrityViolation(format!(
            "a command was accepted for run {run}, which stays stopped in G, without moving it"
        )));
    }
    let due: Vec<String> = {
        let mut statement = tx
            .prepare("SELECT run_id FROM temp.results_due ORDER BY run_id")
            .map_err(sqlite_error)?;
        let rows = statement
            .query_map([], |r| r.get(0))
            .map_err(sqlite_error)?;
        rows.collect::<Result<_, _>>().map_err(sqlite_error)?
    };
    let mut ended = Vec::new();
    for run in &due {
        if let Some(state) = ended_state(tx, run)? {
            super::consult::finish_run(tx, run, ctx)?;
            super::supervise::tail(tx, run, state, ctx)?;
            ended.push(run);
        }
    }
    for run in &due {
        if let Some(seq) = append_result(tx, run)?
            && ended.contains(&run)
        {
            super::supervise::set_cursor(tx, run, seq)?;
        }
    }
    tx.execute_batch("DELETE FROM temp.results_due; DELETE FROM temp.command_run;")
        .map_err(sqlite_error)
}

/// Run `run`'s state when it is COMPLETED, FAILED or CANCELLED.
fn ended_state(tx: &Transaction<'_>, run: &str) -> Result<Option<RunState>, PersistError> {
    let state: String = tx
        .query_row(
            "SELECT state FROM runs WHERE run_id = ?1",
            params![run],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let state = parse::<RunState>(&state)?;
    Ok(state.is_terminal().then_some(state))
}

/// Run `run`'s `run.result` if it is in a stopping state now (E1): `$defs.RunResult` with its own seq — the next
/// AUTOINCREMENT value of events, predicted from `sqlite_sequence` and checked against the insert — and the id of the
/// run's revision now (every transaction that writes one moves it). Its seq, when written.
fn append_result(tx: &Transaction<'_>, run: &str) -> Result<Option<i64>, PersistError> {
    let (project_id, state, revision): (String, String, i64) = tx
        .query_row(
            "SELECT project_id, state, revision FROM runs WHERE run_id = ?1",
            params![run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(sqlite_error)?;
    if crate::exit::run_code(parse::<RunState>(&state)?).is_none() {
        return Ok(None);
    }
    let seq: i64 = tx
        .query_row(
            "SELECT coalesce((SELECT seq FROM main.sqlite_sequence WHERE name = 'events'), 0) + 1",
            [],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let result = super::results::compute(tx, run, seq)?;
    let event = NewEvent {
        project_id,
        event_id: crate::ids::child_id(run, &format!("result/{revision}")),
        run_id: Some(run.to_owned()),
        kind: ProducedEventKind::RunResult,
        payload: serde_json::to_value(&result).map_err(|e| {
            PersistError::IntegrityViolation(format!("the run.result of {run}: {e}"))
        })?,
        intent: Intent::Progress,
    };
    let written = insert(tx, InsertRow::produced(&event))?;
    if written != seq {
        return Err(PersistError::IntegrityViolation(format!(
            "the run.result of {run} was predicted at seq {seq} and written at {written}"
        )));
    }
    Ok(Some(seq))
}

/// Event kind carried by [`InsertRow`]: in release builds only [`ProducedEventKind`] exists;
/// the unregistered-kind arm is compiled solely under `cfg(debug_assertions)` for test fixtures.
enum InsertKind {
    Produced(ProducedEventKind),
    #[cfg(debug_assertions)]
    DebugUnknown(String),
}

impl InsertKind {
    fn as_str(&self) -> &str {
        match self {
            Self::Produced(k) => k.as_str(),
            #[cfg(debug_assertions)]
            Self::DebugUnknown(s) => s.as_str(),
        }
    }

    fn produced(&self) -> Option<ProducedEventKind> {
        match self {
            Self::Produced(k) => Some(*k),
            #[cfg(debug_assertions)]
            Self::DebugUnknown(_) => None,
        }
    }
}

/// Internal row shape for [`insert`]: production always passes [`InsertRow::produced`];
/// the debug-only fixture helper passes `InsertKind::DebugUnknown` under `cfg(debug_assertions)`.
struct InsertRow<'a> {
    project_id: &'a str,
    event_id: &'a str,
    run_id: Option<&'a str>,
    kind: InsertKind,
    payload: &'a serde_json::Value,
    intent: Intent,
}

impl<'a> InsertRow<'a> {
    fn produced(event: &'a NewEvent) -> Self {
        Self {
            project_id: &event.project_id,
            event_id: &event.event_id,
            run_id: event.run_id.as_deref(),
            kind: InsertKind::Produced(event.kind),
            payload: &event.payload,
            intent: event.intent,
        }
    }
}

#[cfg(debug_assertions)]
fn debug_insert_unknown_event(
    conn: &mut Connection,
    event: &DebugUnknownEvent,
    ctx: &Ctx<'_>,
) -> Result<i64, PersistError> {
    if ProducedEventKind::parse(&event.kind).is_some() {
        return Err(PersistError::IntegrityViolation(format!(
            "debug_insert_unknown_event requires an unregistered kind, got `{}`",
            event.kind
        )));
    }
    let tx = begin(conn, ctx)?;
    let seq = insert(
        &tx,
        InsertRow {
            project_id: &event.project_id,
            event_id: &event.event_id,
            run_id: event.run_id.as_deref(),
            kind: InsertKind::DebugUnknown(event.kind.clone()),
            payload: &event.payload,
            intent: Intent::Progress,
        },
    )?;
    commit(tx, ctx)?;
    Ok(seq)
}

/// Debug-only fixture seam (M4-T06 S2): task `task_id` of run `run`, LEASED at the run's specification for `role`,
/// outside any plan and without an event. No producer writes one: a planned task waits for its revision's
/// independent review before an attempt (the dispatch admission), and the host's runner settles, reviews and
/// dispatches planned tasks itself. Not compiled in release builds; production code may never reference it.
#[cfg(debug_assertions)]
fn debug_insert_unplanned_task_in(
    conn: &mut Connection,
    run: &str,
    task_id: &str,
    role: &str,
    ctx: &Ctx<'_>,
) -> Result<(), PersistError> {
    let tx = begin(conn, ctx)?;
    let written = tx
        .execute(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq) \
             SELECT ?1, run_id, spec_id, 'LEASED', ?2, 0, \
             (SELECT coalesce(max(created_seq), 0) + 1 FROM tasks WHERE run_id = ?3) \
             FROM runs WHERE run_id = ?3 AND spec_id IS NOT NULL",
            params![task_id, role, run],
        )
        .map_err(sqlite_error)?;
    if written != 1 {
        return Err(PersistError::IntegrityViolation(format!(
            "debug_insert_unplanned_task: run {run} has no specification"
        )));
    }
    commit(tx, ctx)
}

/// Debug-only fixture seam (M4-T06 S2, F13's repeated and reversed timestamps): event `seq`'s `created_at` set to
/// `created_at`; the writer stamps every event with the time of its insert. Not compiled in release builds; production
/// code may never reference it.
#[cfg(debug_assertions)]
fn debug_restamp_event_in(
    conn: &mut Connection,
    seq: i64,
    created_at: &str,
    ctx: &Ctx<'_>,
) -> Result<(), PersistError> {
    let tx = begin(conn, ctx)?;
    let written = tx
        .execute(
            "UPDATE events SET created_at = ?2 WHERE seq = ?1",
            params![seq, created_at],
        )
        .map_err(sqlite_error)?;
    if written != 1 {
        return Err(PersistError::IntegrityViolation(format!(
            "debug_restamp_event: no event {seq}"
        )));
    }
    commit(tx, ctx)
}

/// Debug-only fault injection (M4-T06 S2, AC-013-03's broken evidence): the artifact row evidence `evidence_id` names
/// removed, the evidence row kept; its artifact id. No producer removes an artifact an evidence row names, so its
/// foreign key is off for this one transaction and on again before the writer's next job. Not compiled in release
/// builds; production code may never reference it.
#[cfg(debug_assertions)]
fn debug_drop_evidence_artifact_in(
    conn: &mut Connection,
    evidence_id: &str,
    ctx: &Ctx<'_>,
) -> Result<String, PersistError> {
    conn.pragma_update(None, "foreign_keys", false)
        .map_err(sqlite_error)?;
    let dropped = debug_drop_evidence_artifact_tx(conn, evidence_id, ctx);
    let restored = conn
        .pragma_update(None, "foreign_keys", true)
        .map_err(sqlite_error);
    let artifact = dropped?;
    restored?;
    Ok(artifact)
}

/// The transaction of [`debug_drop_evidence_artifact_in`], run with the connection's foreign keys off.
#[cfg(debug_assertions)]
fn debug_drop_evidence_artifact_tx(
    conn: &mut Connection,
    evidence_id: &str,
    ctx: &Ctx<'_>,
) -> Result<String, PersistError> {
    let tx = begin(conn, ctx)?;
    let artifact: String = tx
        .query_row(
            "SELECT artifact_id FROM evidence WHERE evidence_id = ?1",
            params![evidence_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?
        .ok_or_else(|| {
            PersistError::IntegrityViolation(format!(
                "debug_drop_evidence_artifact: no evidence {evidence_id}"
            ))
        })?;
    let written = tx
        .execute(
            "DELETE FROM artifacts WHERE artifact_id = ?1",
            params![artifact],
        )
        .map_err(sqlite_error)?;
    if written != 1 {
        return Err(PersistError::IntegrityViolation(format!(
            "debug_drop_evidence_artifact: evidence {evidence_id}'s artifact {artifact} has no row"
        )));
    }
    commit(tx, ctx)?;
    Ok(artifact)
}

/// What a public group wrote, counted while it writes (DC-C5SSE-COUNT, CR-028 §5.1): the rows each write statement
/// changed (SQLite's `changes()`) and, for each changed row, the serialized bytes of the values bound to the statement
/// (text and blob lengths, 8 for a number, 0 for NULL). Nothing is read back: no statement aggregates a table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Written {
    pub(super) rows: u64,
    pub(super) bytes: u64,
}

thread_local! {
    /// The meter of this thread while a group runs on it ([`Meter::start`]); `None` otherwise, and [`write_stmt`] only writes.
    static WRITTEN: std::cell::Cell<Option<Written>> = const { std::cell::Cell::new(None) };
}

/// Counts every [`write_stmt`] and [`write_sql`] on this thread until dropped.
pub(super) struct Meter(());

impl Meter {
    pub(super) fn start() -> Self {
        WRITTEN.with(|written| written.set(Some(Written::default())));
        Meter(())
    }

    pub(super) fn written(&self) -> Written {
        WRITTEN.with(|written| written.get().unwrap_or_default())
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        WRITTEN.with(|written| written.set(None));
    }
}

/// Run write statement `stmt` with `values`; a running [`Meter`] counts what it wrote.
pub(super) fn write_stmt(
    stmt: &mut rusqlite::Statement<'_>,
    values: &[&dyn rusqlite::ToSql],
) -> Result<usize, PersistError> {
    let changed = stmt.execute(values).map_err(sqlite_error)?;
    count_written(changed, values);
    Ok(changed)
}

/// [`write_stmt`] of the SQL text `sql` on `conn`.
pub(super) fn write_sql(
    conn: &Connection,
    sql: &str,
    values: &[&dyn rusqlite::ToSql],
) -> Result<usize, PersistError> {
    let changed = conn.execute(sql, values).map_err(sqlite_error)?;
    count_written(changed, values);
    Ok(changed)
}

fn count_written(changed: usize, values: &[&dyn rusqlite::ToSql]) {
    WRITTEN.with(|written| {
        if let Some(mut so_far) = written.get() {
            let rows = u64::try_from(changed).unwrap_or(u64::MAX);
            let bytes = values
                .iter()
                .fold(0u64, |sum, value| sum.saturating_add(value_bytes(*value)));
            so_far.rows = so_far.rows.saturating_add(rows);
            so_far.bytes = so_far.bytes.saturating_add(bytes.saturating_mul(rows));
            written.set(Some(so_far));
        }
    });
}

/// The serialized size of one bound value. A value it cannot measure counts as over any bound.
fn value_bytes(value: &dyn rusqlite::ToSql) -> u64 {
    use rusqlite::types::{ToSqlOutput, Value, ValueRef};
    let len = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    match value.to_sql() {
        Ok(ToSqlOutput::Borrowed(ValueRef::Null)) | Ok(ToSqlOutput::Owned(Value::Null)) => 0,
        Ok(ToSqlOutput::Borrowed(ValueRef::Integer(_) | ValueRef::Real(_)))
        | Ok(ToSqlOutput::Owned(Value::Integer(_) | Value::Real(_))) => 8,
        Ok(ToSqlOutput::Borrowed(ValueRef::Text(bytes) | ValueRef::Blob(bytes))) => {
            len(bytes.len())
        }
        Ok(ToSqlOutput::Owned(Value::Text(text))) => len(text.len()),
        Ok(ToSqlOutput::Owned(Value::Blob(bytes))) => len(bytes.len()),
        Ok(ToSqlOutput::ZeroBlob(n)) => n,
        _ => u64::MAX,
    }
}

/// The only `INSERT INTO events` of the product (docs/adr/ADR-031.md correction D, rule 1, E17); every writer's events
/// come through it. An event of run R is written as it is unless R has stopped (`hold::stopped`); then it is written
/// as it is when R is the run of the command this transaction accepts, project-scoped when it is a Record (its
/// `run_id` null and R in its payload, its id kept), and refused with `RunStopped` when it is Progress. `run.result` is
/// written only by [`commit`]. Returns the event's seq.
pub(super) fn insert_event(tx: &Connection, event: &NewEvent) -> Result<i64, PersistError> {
    if event.kind == ProducedEventKind::RunResult {
        return Err(PersistError::IntegrityViolation(format!(
            "event {}: run.result is written only at the end of its transaction",
            event.event_id
        )));
    }
    insert(tx, InsertRow::produced(event))
}

/// [`insert_event`] for every kind, `run.result` included.
fn insert(tx: &Connection, event: InsertRow<'_>) -> Result<i64, PersistError> {
    let is_record_kind = event
        .kind
        .produced()
        .is_some_and(|k| super::hold::RECORD_KINDS.contains(&k));
    if event.intent == Intent::Record && !is_record_kind {
        return Err(PersistError::IntegrityViolation(format!(
            "event {}: {} is not a kind written as a record",
            event.event_id,
            event.kind.as_str()
        )));
    }
    let is_run_result = event.kind.produced() == Some(ProducedEventKind::RunResult);
    let mut run_id = event.run_id;
    let mut payload = std::borrow::Cow::Borrowed(event.payload);
    if let Some(run) = run_id
        && !is_run_result
        && let Some(state) = super::hold::stopped(tx, run)?
        && !super::hold::commanded(tx, run)?
    {
        match event.intent {
            Intent::Progress => {
                return Err(PersistError::RunStopped {
                    run: run.to_owned(),
                    state,
                });
            }
            Intent::Record => {
                payload =
                    std::borrow::Cow::Owned(project_scoped(event.event_id, event.payload, run)?);
                run_id = None;
            }
        }
    }
    let kind_wire = event.kind.as_str();
    write_sql(
        tx,
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            event.project_id,
            event.event_id,
            run_id,
            kind_wire,
            payload.to_string(),
            crate::time::now_rfc3339()
        ],
    )?;
    let seq = tx.last_insert_rowid();
    super::ui::inserted(tx, seq, run_id, kind_wire, &payload)?;
    Ok(seq)
}

/// The payload of Record `event` of stopped run `run`, written project-scoped: the run named in it (`run_id`).
fn project_scoped(
    event_id: &str,
    raw_payload: &serde_json::Value,
    run: &str,
) -> Result<serde_json::Value, PersistError> {
    let mut payload = raw_payload.clone();
    let object = payload.as_object_mut().ok_or_else(|| {
        PersistError::IntegrityViolation(format!(
            "record {event_id} of run {run}: its payload is not an object",
        ))
    })?;
    match object.get("run_id") {
        None => {
            object.insert("run_id".to_owned(), serde_json::Value::from(run));
        }
        Some(named) if named.as_str() == Some(run) => {}
        Some(named) => {
            return Err(PersistError::IntegrityViolation(format!(
                "record {event_id} of run {run} names run {named} in its payload",
            )));
        }
    }
    Ok(payload)
}

/// One compare-and-set inside `tx`: read the row, check the revision and the move, then write it guarded by the
/// state and revision just read. Returns the new revision.
fn compare_and_set(
    tx: &Transaction<'_>,
    cas: &StateCas,
    ctx: &Ctx<'_>,
) -> Result<i64, PersistError> {
    let entity = cas.change.entity();
    if matches!(entity, Entity::Attempt | Entity::Input) {
        return Err(PersistError::IntegrityViolation(format!(
            "{entity:?} {} has no revision; it moves with its own move",
            cas.id
        )));
    }
    // A stopped run is moved by its command only (docs/adr/ADR-031.md's record, review round 2, M2T13R-100): judged here,
    // on the run as it is before this compare-and-set, whatever the change (a Touch or a move). Only an accepted command
    // may move it (and it ends with its run.result, `finish`), so within any transaction the stop can change only
    // through a command's move, and the insert function's judgment holds in every order.
    if entity == Entity::Run
        && let Some(state) = super::hold::stopped(tx, &cas.id)?
        && !super::hold::commanded(tx, &cas.id)?
    {
        return Err(PersistError::RunStopped {
            run: cas.id.clone(),
            state,
        });
    }
    let (table, key) = entity.table();
    let stale = |actual| PersistError::StaleRevision {
        entity,
        id: cas.id.clone(),
        expected: cas.expected_revision,
        actual,
    };
    // The state, the revision, the saved resume state and whether blockers are recorded (the set is judged by its JSON
    // content, so `[ ]` is empty; anything but an array counts as blocked, M2T02R-04).
    let row: Option<(String, i64, Option<String>, bool)> = tx
        .query_row(
            &format!(
                "SELECT state, revision, {} FROM {table} WHERE {key} = ?1",
                if entity == Entity::Run {
                    "resume_state, blocked_reason IS NOT NULL OR json_type(blocked_reasons_json) <> 'array' \
                     OR json_array_length(blocked_reasons_json) > 0"
                } else {
                    "NULL, blocked_reason IS NOT NULL"
                }
            ),
            params![cas.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((state, revision, saved, blocked)) = row else {
        return Err(stale(None));
    };
    if revision != cas.expected_revision {
        return Err(stale(Some(revision)));
    }
    let illegal = |from: &str, to: &str, why: String| PersistError::IllegalTransition {
        entity,
        id: cas.id.clone(),
        from: from.to_owned(),
        to: to.to_owned(),
        why,
        details: None,
    };
    let not_in_table = || "not in the transition table".to_owned();
    // Blockers are facts: no move clears them, and no run works or task becomes ready while one is recorded; only
    // the blocking mechanism removes them (ADR-011 §1, M2T02R-02).
    let unresolved = || "blockers are recorded and unresolved".to_owned();
    let changed = match cas.change {
        Change::Touch(_) => tx.execute(
            &format!("UPDATE {table} SET revision = revision + 1 WHERE {key} = ?1 AND revision = ?2"),
            params![cas.id, revision],
        ),
        Change::Run(to) => {
            let from = parse::<RunState>(&state)?;
            let saved = saved.as_deref().map(parse::<RunState>).transpose()?;
            let resume = lifecycle::resume_state(from, to, saved).map_err(|_| {
                let why = if lifecycle::check(from, to).is_ok() {
                    format!("resume_state is {}", saved.map_or("unset", Lifecycle::as_str))
                } else {
                    not_in_table()
                };
                illegal(from.as_str(), to.as_str(), why)
            })?;
            if lifecycle::is_working(to) && blocked {
                return Err(illegal(from.as_str(), to.as_str(), unresolved()));
            }
            tx.execute(
                "UPDATE runs SET state = ?1, revision = revision + 1, resume_state = ?2 \
                 WHERE run_id = ?3 AND revision = ?4 AND state = ?5",
                params![to.as_str(), resume.map(Lifecycle::as_str), cas.id, revision, state],
            )
        }
        Change::Unblock(to) => {
            let from = parse::<RunState>(&state)?;
            if from != RunState::Blocked || !lifecycle::is_working(to) {
                return Err(illegal(
                    from.as_str(),
                    to.as_str(),
                    "only a BLOCKED run is unblocked, to a working state".to_owned(),
                ));
            }
            let saved = saved.as_deref().map(parse::<RunState>).transpose()?;
            let resume = lifecycle::resume_state(from, to, saved).map_err(|_| {
                illegal(
                    from.as_str(),
                    to.as_str(),
                    format!("resume_state is {}", saved.map_or("unset", Lifecycle::as_str)),
                )
            })?;
            tx.execute(
                "UPDATE runs SET state = ?1, revision = revision + 1, resume_state = ?2, blocked_reason = NULL, \
                 blocked_reasons_json = '[]' WHERE run_id = ?3 AND revision = ?4 AND state = ?5",
                params![to.as_str(), resume.map(Lifecycle::as_str), cas.id, revision, state],
            )
        }
        Change::Task(to) => {
            let from = parse::<TaskState>(&state)?;
            lifecycle::check(from, to).map_err(|_| illegal(from.as_str(), to.as_str(), not_in_table()))?;
            if matches!(to, TaskState::Pending | TaskState::Ready) && blocked {
                return Err(illegal(from.as_str(), to.as_str(), unresolved()));
            }
            if let Some(revision) = super::consult::move_task(tx, cas, to, ctx)? { return Ok(revision); }
            tx.execute(
                "UPDATE tasks SET state = ?1, revision = revision + 1 WHERE task_id = ?2 AND revision = ?3 AND state = ?4 AND NOT EXISTS(SELECT 1 FROM events WHERE kind='task.consult' AND json_extract(payload_json,'$.task_id')=?2)",
                params![to.as_str(), cas.id, revision, state],
            )
        }
    }
    .map_err(sqlite_error)?;
    if changed != 1 {
        return Err(stale(Some(revision)));
    }
    Ok(revision + 1)
}

/// A state read from the database; the CHECK constraints keep unknown names out.
pub(super) fn parse<S: Lifecycle>(name: &str) -> Result<S, PersistError> {
    S::parse(name).ok_or_else(|| {
        PersistError::IntegrityViolation(format!(
            "unknown {} state {name:?} in the database",
            S::MACHINE
        ))
    })
}

/// An outbox operation for the writer thread.
pub(super) enum OutboxJob {
    /// Now, roles, the delivery limit.
    Claim(std::time::SystemTime, Vec<String>, i64, bool),
    Input(super::outbox::OutboxRow, std::time::SystemTime),
    DeferInputLowSpace(String, Option<u64>),
    InputSweep(String),
    ChangeInput(Box<super::ChangeInput>),
    RouteInput(super::InputRouting),
    Consult(Box<crate::protocol::Message>),
    /// Message id, generation, settlement, the delivery limit.
    Settle(String, i64, super::outbox::Settlement, i64),
    Consume(
        Box<(
            String,
            crate::protocol::Message,
            super::outbox::ConsumeEffect,
            std::time::SystemTime,
        )>,
    ),
    /// Consumer, message id, run id, violations.
    Invalid(Box<(String, String, Option<String>, String)>),
    TaskResult(Box<crate::protocol::TaskResult>),
}

#[cfg(debug_assertions)]
impl OutboxJob {
    /// Debug builds only: the operation's kind, on the writer-wait probe's lines ([`Job::probe_name`]).
    fn kind(&self) -> &'static str {
        match self {
            OutboxJob::Claim(..) => "Claim",
            OutboxJob::Input(..) => "Input",
            OutboxJob::DeferInputLowSpace(..) => "DeferInputLowSpace",
            OutboxJob::InputSweep(..) => "InputSweep",
            OutboxJob::ChangeInput(..) => "ChangeInput",
            OutboxJob::RouteInput(..) => "RouteInput",
            OutboxJob::Consult(..) => "Consult",
            OutboxJob::Settle(..) => "Settle",
            OutboxJob::Consume(..) => "Consume",
            OutboxJob::Invalid(..) => "Invalid",
            OutboxJob::TaskResult(..) => "TaskResult",
        }
    }
}

/// What an outbox operation gives back.
#[derive(Debug, Default)]
pub(super) struct OutboxDone {
    pub(super) rows: Vec<Claimed>,
    pub(super) input_reply: Option<String>,
    pub(super) deferred: bool,
    pub(super) consult: Option<serde_json::Value>,
    pub(super) changed: super::ChangedInput,
    pub(super) routed: super::InputRouted,
    pub(super) consumed: Option<super::outbox::Consumed>,
    pub(super) event_seq: Option<i64>,
    pub(super) task_result: Option<super::results::TaskResultOutcome>,
}

fn run_outbox(
    conn: &mut Connection,
    job: OutboxJob,
    claims: &Registry,
    ctx: &Ctx<'_>,
) -> Result<OutboxDone, PersistError> {
    use super::outbox;
    Ok(match job {
        OutboxJob::Claim(now, roles, max, inputs_only) => {
            // The returned claims are undone in this claim's own transaction, and messages with a live guard are not
            // claimed again; a claim that cannot run keeps the returns for the next (M2T04R-400, -450).
            let (returned, live) = claims.take_for_claim();
            match outbox::claim_next(conn, now, &roles, max, inputs_only, &returned, &live, ctx) {
                Ok(rows) => OutboxDone {
                    rows: rows.into_iter().map(|row| claims.register(row)).collect(),
                    ..OutboxDone::default()
                },
                Err(e) => {
                    claims.put_back(returned);
                    return Err(e);
                }
            }
        }
        OutboxJob::Consult(message) => OutboxDone {
            consult: super::consult::request(conn, &message, ctx)?,
            ..Default::default()
        },
        OutboxJob::RouteInput(request) => OutboxDone {
            routed: super::inputs::routing::route(conn, &request, ctx)?,
            ..Default::default()
        },
        OutboxJob::InputSweep(project) => {
            super::inputs::sweep(conn, &project, ctx)?;
            OutboxDone::default()
        }
        OutboxJob::Input(row, now) => OutboxDone {
            input_reply: super::inputs::consume(conn, &row, now, ctx)?,
            ..Default::default()
        },
        OutboxJob::DeferInputLowSpace(input_id, write_bytes) => OutboxDone {
            deferred: super::inputs::defer_low_space(conn, &input_id, write_bytes, ctx)?,
            ..Default::default()
        },
        OutboxJob::ChangeInput(job) => OutboxDone {
            changed: super::inputs::runtime::apply_change(conn, *job, ctx)?,
            ..Default::default()
        },
        OutboxJob::Settle(id, generation, settlement, max) => {
            outbox::settle(conn, &id, generation, &settlement, max, ctx)?;
            OutboxDone::default()
        }
        OutboxJob::Consume(request) => {
            let (consumer, message, effect, now) = *request;
            OutboxDone {
                consumed: Some(outbox::consume(
                    conn, &consumer, &message, &effect, now, ctx,
                )?),
                ..OutboxDone::default()
            }
        }
        OutboxJob::TaskResult(result) => OutboxDone {
            task_result: Some(super::results::accept(conn, &result, ctx)?),
            ..OutboxDone::default()
        },
        OutboxJob::Invalid(request) => {
            let (consumer, id, run_id, violations) = *request;
            OutboxDone {
                event_seq: Some(outbox::invalid(
                    conn,
                    &consumer,
                    &id,
                    run_id.as_deref(),
                    &violations,
                    ctx,
                )?),
                ..OutboxDone::default()
            }
        }
    })
}

/// The claims a writer handed out (ADR-018 decision 4): outstanding until handed to a transport, returned when their
/// guard is dropped first, undone by the next claim's own transaction. Shared by the writer thread and the guards; no
/// channel, so a return never depends on the writer's queue or on the writer still running.
#[derive(Debug, Clone, Default)]
pub(super) struct Registry(std::sync::Arc<std::sync::Mutex<Claims>>);

#[derive(Debug, Default)]
struct Claims {
    next: u64,
    outstanding: std::collections::BTreeMap<u64, super::outbox::OutboxRow>,
    returned: Vec<super::outbox::OutboxRow>,
    /// The writer has ended: nothing is handed over any more.
    closed: bool,
}

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Claims> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn register(&self, row: super::outbox::OutboxRow) -> Claimed {
        let mut claims = self.lock();
        claims.next += 1;
        let id = claims.next;
        claims.outstanding.insert(id, row.clone());
        Claimed {
            id,
            row: Some(row),
            registry: self.clone(),
        }
    }

    /// The returned claims (taken: the claim undoes them) and the messages that have a live guard.
    fn take_for_claim(
        &self,
    ) -> (
        Vec<super::outbox::OutboxRow>,
        std::collections::BTreeSet<String>,
    ) {
        let mut claims = self.lock();
        let live = claims
            .outstanding
            .values()
            .map(|row| row.message_id.clone())
            .collect();
        (std::mem::take(&mut claims.returned), live)
    }

    /// Returns a claim could not undo (its transaction did not run), for the next claim.
    fn put_back(&self, rows: Vec<super::outbox::OutboxRow>) {
        self.lock().returned.extend(rows);
    }

    /// The store closes: every claim not handed over, returned or still held, to be undone; nothing starts after.
    fn close_and_take_all(&self) -> Vec<super::outbox::OutboxRow> {
        let mut claims = self.lock();
        claims.closed = true;
        let mut rows = std::mem::take(&mut claims.returned);
        rows.extend(std::mem::take(&mut claims.outstanding).into_values());
        rows
    }
}

/// Closes the registry when the writer thread ends, by a panic too.
struct Closer(Registry);

impl Drop for Closer {
    fn drop(&mut self) {
        self.0.lock().closed = true;
    }
}

/// An outbox row claimed for delivery (ADR-018 decision 4). The claim belongs to the store until [`Claimed::start`]
/// hands the row to a transport (from then the delivery counts); dropped before that, wherever it is (the writer's
/// reply, an unread answer in its channel, the dispatcher), it is returned to the writer, which undoes it.
pub struct Claimed {
    id: u64,
    row: Option<super::outbox::OutboxRow>,
    registry: Registry,
}

impl Claimed {
    /// The row claimed.
    pub fn row(&self) -> Option<&super::outbox::OutboxRow> {
        self.row.as_ref()
    }

    /// Hand the row to the transport: from here the delivery counts. `None` when the store has taken the claim back
    /// (it closed meanwhile): nothing is to be delivered then.
    pub fn start(mut self) -> Option<super::outbox::OutboxRow> {
        let handed = {
            let mut claims = self.registry.lock();
            !claims.closed && claims.outstanding.remove(&self.id).is_some()
        };
        let row = self.row.take();
        if handed { row } else { None }
    }
}

impl std::fmt::Debug for Claimed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Claimed")
            .field("id", &self.id)
            .field("row", &self.row)
            .finish_non_exhaustive()
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let mut claims = self.registry.lock();
        if let Some(row) = claims.outstanding.remove(&self.id)
            && !claims.closed
        {
            claims.returned.push(row);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Test builds check invariants at every commit ([`check_test_invariants`]); some of them scan `events` by kind.
    /// A test that times the product's own write path against the history size sets this while it times
    /// (C5SSE-R-102), so it measures the product's statements rather than the test oracle.
    pub(super) static TIMING_WITHOUT_TEST_INVARIANTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn check_test_invariants(tx: &Transaction<'_>) -> Result<(), PersistError> {
    if TIMING_WITHOUT_TEST_INVARIANTS.with(std::cell::Cell::get) {
        return Ok(());
    }
    super::questions::check_invariants(tx)?;
    super::ui::audit::verify(tx)?;
    Ok(())
}

#[cfg(all(test, debug_assertions))]
mod probe_tests {
    use super::*;

    fn lock_wait(budget: std::time::Duration) -> LockWait {
        LockWait {
            deadline: std::time::Instant::now() + budget,
            busy_timeout: budget,
        }
    }

    /// DC-FLAKE9: every line of the `HOH_DEBUG_WRITER_WAIT` probe names the writer job it belongs to,
    /// so a test finds its own request's lines by identity among the host's other jobs.
    #[test]
    fn the_writer_wait_probe_names_the_job_on_every_line() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let (db, probe) = (dir.path().join("probe.db"), dir.path().join("writer.probe"));
        let mut conn = Connection::open(&db)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let holder = Connection::open(&db)?;
        holder.execute_batch("BEGIN IMMEDIATE")?;
        let budget = std::time::Duration::from_millis(60);
        assert!(
            immediate_probed(&mut conn, lock_wait(budget), &probe, "Command:PauseRun").is_err()
        );
        holder.execute_batch("ROLLBACK")?;
        drop(immediate_probed(
            &mut conn,
            lock_wait(budget),
            &probe,
            "Outbox:InputSweep",
        )?);
        let text = std::fs::read_to_string(&probe)?;
        let lines: Vec<&str> = text.lines().collect();
        let entered = |line: &str, job: &str| {
            line.strip_prefix("entered ")
                .and_then(|rest| rest.split_once(' '))
                .is_some_and(|(millis, name)| millis.parse::<u128>().is_ok() && name == job)
        };
        assert!(
            lines.len() == 5
                && entered(lines[0], "Command:PauseRun")
                && lines[1..3] == ["waiting Command:PauseRun", "timeout Command:PauseRun"]
                && entered(lines[3], "Outbox:InputSweep")
                && lines[4] == "released Outbox:InputSweep",
            "{text}"
        );
        Ok(())
    }

    /// DC-FLAKE9: the probe's name of a job: a command with its kind, an outbox job with its own, any other request by
    /// its name.
    #[test]
    fn a_probed_job_is_named_by_its_command_or_outbox_kind() {
        let (tx, _rx) = oneshot::channel();
        let pause = Job::Command(
            Box::new(SubmitCommand {
                command_id: "c1".to_owned(),
                idempotency_key: "k1".to_owned(),
                kind: "PauseRun".to_owned(),
                run_id: "r1".to_owned(),
                expected_revision: 1,
                payload: serde_json::json!({"reason": "test"}),
                payload_sha256: "0".repeat(64),
                target: commands::RunTarget::To(RunState::PauseRequested),
                event: NewEvent {
                    intent: Intent::Progress,
                    project_id: "p1".to_owned(),
                    event_id: "e1".to_owned(),
                    run_id: Some("r1".to_owned()),
                    kind: ProducedEventKind::RunStarted,
                    payload: serde_json::json!({}),
                },
                outbox: None,
            }),
            tx,
        );
        let (tx, _rx) = oneshot::channel();
        let sweep = Job::Outbox(Box::new(OutboxJob::InputSweep("p1".to_owned())), tx);
        let (tx, _rx) = oneshot::channel();
        let ensure = Job::EnsureProject("p1".to_owned(), "/repo".to_owned(), tx);
        assert_eq!(
            [pause.probe_name(), sweep.probe_name(), ensure.probe_name()],
            ["Command:PauseRun", "Outbox:InputSweep", "EnsureProject"]
        );
    }
}

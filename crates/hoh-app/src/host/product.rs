//! The product executor (docs/adr/ADR-022.md decisions 11 to 16): each attempt runs a turn of its binding's agent in
//! the adapter's runner mode, its process started at the `hoh __gate` start gate, its prompt the role's contract with
//! the task's header. The adapter moves no state; the turn's facts come back as the attempt's [`Outcome`].

use super::agents::{Current, Prepared, Ran, Ready, Registry, Spec};
use super::runner::{Executor, Gate, Outcome, Refusal, Started, Work};
use hoh_agents::adapter::{AttemptRef, Expect, Facts, GateCommand, GateStatus, Recorded};
use hoh_agents::compat::Agent;
use hoh_core::lifecycle::AttemptState;
use hoh_core::persistence::{Observed, PromptRecord, SessionStart};
use hoh_core::retry::FailureClass;
use hoh_core::staffing::{Compat, Fact, Usable};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, oneshot};

/// The product's executor: the agents of the roles through the host's registry.
#[derive(Debug)]
pub struct ProductExecutor {
    pub(super) log_merge_windows: bool,
    registry: Arc<Registry>,
    /// The project: the agents' working directory, where prompt overrides are looked for.
    project: PathBuf,
    /// The start gate's program (`hoh` itself; tests pass the built binary).
    gate: PathBuf,
    /// The native cancel's and SIGTERM's graces (execution.cancel_native_grace_seconds, cancel_term_grace_seconds).
    graces: (Duration, Duration),
    /// The native cancel of each attempt whose turn runs.
    cancels: Arc<Mutex<BTreeMap<String, Arc<Notify>>>>,
    steers: Arc<Mutex<BTreeMap<String, tokio::sync::mpsc::Sender<hoh_agents::codex::Steer>>>>,
    /// A test's look at each attempt's gate key as it is drawn; the product has none.
    keys: Option<KeyHook>,
    /// A test's look at each diagnostic a turn collects as it collects it; the product has none.
    observe: Option<hoh_agents::adapter::Observe>,
    /// Test-only readback of job time and peak, never an event or log field for time.
    reread_stats: Option<std::sync::mpsc::Sender<(String, Duration, usize)>>,
    /// A test's hold as a finished turn's raw logs are kept, before they are (CR-006); the product has none.
    keeping: Option<KeepingHook>,
    /// A test's call as each turn is about to be prepared; the product has none.
    preparing: Option<PreparingHook>,
    /// A test's look at the agent as each prepare read it; the product has none.
    #[cfg(debug_assertions)]
    prepared: Option<PreparedHook>,
    /// Set once the host stops ([`Executor::stop`]): a turn that ends after it has nothing done for it here.
    stopping: tokio::sync::watch::Sender<bool>,
    /// The task that waits for each turn's end and keeps its raw logs, until the host stops.
    watchers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// The host's installed bundle. Absent means [`hoh_core::resource_bundle::Bundle::current`] (M3G-54).
    resources: Option<hoh_core::resource_bundle::Bundle>,
    /// Explicit global-layer injection; outer None uses the normal product environment.
    global_root: Option<Option<PathBuf>>,
    /// Configured minimum free bytes reserve (`observability.min_free_bytes`) for object writes.
    min_free_bytes: u64,
}

/// How long the host's stop waits for a turn's raw logs being kept as objects when it stops (a blocking copy).
const KEEP_STOP: Duration = Duration::from_secs(10);

/// Called with (attempt id, key) for each gate key an executor draws (a test's: the key is in no file, event or
/// argv).
pub type KeySeen = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Called with (attempt id, diagnostic) for each diagnostic a turn collects, as it collects it (a test's: a turn's
/// diagnostics are in memory until it ends, docs/adr/ADR-030.md decision 9, M2T15D-401).
pub type DiagnosticSeen = Arc<dyn Fn(&str, &serde_json::Value) + Send + Sync>;

/// Called with the attempt id on the blocking thread that keeps a finished turn's raw logs, before it keeps them (a
/// test's).
pub type KeepingSeen = Arc<dyn Fn(&str) + Send + Sync>;

/// A [`KeepingSeen`] the executor holds.
#[derive(Clone)]
struct KeepingHook(KeepingSeen);

impl std::fmt::Debug for KeepingHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeepingHook")
    }
}

/// Called with (role, attempt id) as a turn is about to be prepared, before the registry is read for it (a test's:
/// TEST-021-06 changes what the registry holds between an assignment and its prepare, docs/adr/ADR-032.md -201).
pub type PreparingSeen = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// A [`PreparingSeen`] the executor holds.
#[derive(Clone)]
struct PreparingHook(PreparingSeen);

impl std::fmt::Debug for PreparingHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparingHook")
    }
}

/// Called with (attempt id, the agent as its prepare read it from the registry) before that prepare checks it (a
/// test's: AC-011-05 sees the compat judgement of the very prepare apart from what refused it).
#[cfg(debug_assertions)]
pub type PreparedSeen = Arc<dyn Fn(&str, &Current) + Send + Sync>;

/// A [`PreparedSeen`] the executor holds.
#[cfg(debug_assertions)]
#[derive(Clone)]
struct PreparedHook(PreparedSeen);

#[cfg(debug_assertions)]
impl std::fmt::Debug for PreparedHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedHook")
    }
}

/// A [`KeySeen`] the executor holds.
#[derive(Clone)]
struct KeyHook(KeySeen);

impl std::fmt::Debug for KeyHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyHook")
    }
}

impl ProductExecutor {
    pub fn new(
        registry: Arc<Registry>,
        project: PathBuf,
        gate: PathBuf,
        graces: (Duration, Duration),
    ) -> ProductExecutor {
        ProductExecutor {
            log_merge_windows: false,
            registry,
            project,
            gate,
            graces,
            cancels: Arc::default(),
            steers: Arc::default(),
            keys: None,
            observe: None,
            reread_stats: None,
            keeping: None,
            preparing: None,
            #[cfg(debug_assertions)]
            prepared: None,
            stopping: tokio::sync::watch::Sender::new(false),
            watchers: Mutex::default(),
            resources: None,
            global_root: None,
            min_free_bytes: hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        }
    }

    /// Configure the minimum free bytes reserve (`observability.min_free_bytes`) used by this executor's object writes.
    pub fn with_min_free_bytes(mut self, min_free_bytes: u64) -> Self {
        self.min_free_bytes = min_free_bytes;
        self
    }

    /// Isolate an embedded executor or test from user configuration. None disables the global layer.
    pub fn with_global_root(mut self, root: Option<PathBuf>) -> Self {
        self.global_root = Some(root);
        self
    }

    fn global_root(&self) -> Option<PathBuf> {
        self.global_root
            .clone()
            .unwrap_or_else(hoh_core::prompt_files::global_root)
    }

    /// Pack and drift against `bundle` when the attempt has no pin. The product host passes the
    /// store's bundle (M3G-54).
    pub fn with_resources(mut self, bundle: hoh_core::resource_bundle::Bundle) -> Self {
        self.resources = Some(bundle);
        self
    }

    /// The executor calling `hook` with (attempt id, key) for each gate key it draws: a test's way to the key of an
    /// attempt, which is otherwise only in HoH's memory and on its gate's go line (docs/adr/ADR-030.md decision 9).
    #[doc(hidden)]
    pub fn with_keys(mut self, hook: KeySeen) -> ProductExecutor {
        self.keys = Some(KeyHook(hook));
        self
    }

    /// The executor calling `hook` with (attempt id, diagnostic) for each diagnostic its turns collect, as the adapter
    /// collects it: a test's way to wait for one before the turn ends (docs/adr/ADR-030.md decision 9, M2T15D-401).
    #[doc(hidden)]
    pub fn with_observe(mut self, hook: DiagnosticSeen) -> ProductExecutor {
        self.observe = Some(hoh_agents::adapter::Observe(hook));
        self
    }

    /// Observe the elapsed time and peak for each App Server stdout with re-read work.
    #[doc(hidden)]
    pub fn with_reread_stats(
        mut self,
        tx: std::sync::mpsc::Sender<(String, Duration, usize)>,
    ) -> Self {
        self.reread_stats = Some(tx);
        self
    }

    /// The executor calling `hook` with (role, attempt id) as each turn is about to be prepared, before the registry is
    /// read for it: a test's way to change the agent's facts after the assignment (docs/adr/ADR-032.md -201).
    #[doc(hidden)]
    pub fn with_preparing(mut self, hook: PreparingSeen) -> ProductExecutor {
        self.preparing = Some(PreparingHook(hook));
        self
    }

    /// The executor calling `hook` with (attempt id, the agent as the registry gave it) in each prepare, before its checks.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub fn with_prepared(mut self, hook: PreparedSeen) -> ProductExecutor {
        self.prepared = Some(PreparedHook(hook));
        self
    }

    /// The executor calling `hook` with the attempt id as each finished turn's raw logs are about to be kept as objects,
    /// on the blocking thread that keeps them: a test's way to hold that copy while the host stops.
    #[doc(hidden)]
    pub fn with_keeping(mut self, hook: KeepingSeen) -> ProductExecutor {
        self.keeping = Some(KeepingHook(hook));
        self
    }
}

/// The file in an attempt's log directory where its gate records its decision (docs/adr/ADR-030.md decision 9).
const GATE_RECORD: &str = "gate.jsonl";

/// A gate's key: 32 bytes from the kernel's random source as lower-case hex, drawn per attempt and kept only in
/// memory (docs/adr/ADR-030.md decision 9, "位置与钥匙").
fn gate_key() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    let mut filled = 0;
    while filled < bytes.len() {
        match rustix::rand::getrandom(&mut bytes[filled..], rustix::rand::GetRandomFlags::empty()) {
            Ok(n) => filled += n,
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// How long a delivery waits for the registry's first look at its agent (its probe's commands each have 20 s).
const DELIVER_WAIT: Duration = Duration::from_secs(60);

/// Lower-case hex of the sha256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub use crate::layout::{attempt_logs, component};

/// Where HoH session `session_id`'s first input is kept for its first turn (docs/adr/ADR-024.md decision 4).
pub fn first_input_path(project: &Path, session_id: &str) -> PathBuf {
    project
        .join(".hoh/first-inputs")
        .join(format!("{}.json", component(session_id)))
}

/// Keep `start`'s package as its session's first input: written whole to a file of its own, then linked to its place,
/// which fails if anything is there already, so the place only ever holds a whole input and only one, and the
/// directory synced so the link outlives a power loss before the notice is settled (M2T17R-55). The same input there
/// already (a notice given again after a crash) is taken; another one is refused. A staged file a crash left for this
/// notice is removed first: the notice is given again until it is settled, so none outlives its settle. Taken means
/// the directory was synced on this call too, whether the link was made now or found (M2T17R-102: a sync that failed
/// before the answer was lost is done again before the notice can be settled).
#[cfg_attr(not(test), allow(dead_code))]
fn keep_first_input(project: &Path, start: &SessionStart) -> Result<(), String> {
    keep_first_input_checked(
        project,
        start,
        hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        None,
    )
}

fn keep_first_input_checked(
    project: &Path,
    start: &SessionStart,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<(), String> {
    keep_first_input_with_space(project, start, min_free_bytes, available_override, &|dir| {
        std::fs::File::open(dir)?.sync_all()
    })
}

/// [`keep_first_input`] with `sync_dir` syncing the directory.
#[cfg_attr(not(test), allow(dead_code))]
fn keep_first_input_with(
    project: &Path,
    start: &SessionStart,
    sync_dir: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    keep_first_input_with_space(
        project,
        start,
        hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        None,
        sync_dir,
    )
}

fn keep_first_input_with_space(
    project: &Path,
    start: &SessionStart,
    min_free_bytes: u64,
    available_override: Option<u64>,
    sync_dir: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    use std::io::Write as _;
    let session = start
        .session_id
        .as_deref()
        .ok_or("the binding has no session")?;
    // The package's object, whose digest its handoffs row registered (docs/adr/ADR-028.md decision 9).
    let package =
        hoh_core::persistence::package_bytes(&start.package).map_err(|e| e.to_string())?;
    hoh_core::objects::put_checked(project, &package, min_free_bytes, available_override)
        .map_err(|e| e.to_string())?;
    let path = first_input_path(project, session);
    let body = serde_json::to_vec(&serde_json::json!({
        "message_id": start.message_id, "session_id": session, "package": start.package,
    }))
    .map_err(|e| e.to_string())?;
    let dir = path.parent().ok_or("no directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let suffix = format!(".{}", component(&start.message_id));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') && name.ends_with(&suffix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let staged = dir.join(format!(".{}{suffix}", std::process::id()));
    let written = (|| {
        let mut file = std::fs::File::create(&staged)?;
        file.write_all(&body)?;
        file.sync_all()?;
        std::fs::hard_link(&staged, &path)
    })();
    let _ = std::fs::remove_file(&staged);
    match written {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match std::fs::read(&path) {
            Ok(there) if there == body => {}
            Ok(_) => return Err(format!("{} holds another first input", path.display())),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        },
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    sync_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The id HoH gives a new Pi session for HoH session `session_id` (ADR-013 decision 1): a UUID-shaped digest of it, the
/// same for every turn and every host.
fn pi_session_id(session_id: &str) -> String {
    let d = Sha256::digest(session_id.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The first input kept for HoH session `session_id` (docs/adr/ADR-024.md decision 4): its notice's package; none
/// for a session given none (a binding from its run's start). A kept input that cannot be read is an error.
fn first_input(project: &Path, session_id: &str) -> Result<Option<serde_json::Value>, String> {
    let path = first_input_path(project, session_id);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))
            .and_then(|kept| {
                kept.get("package")
                    .cloned()
                    .map(Some)
                    .ok_or_else(|| format!("{}: no package", path.display()))
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// At most this many lines and bytes of a Commander turn's bridge are taken (docs/adr/ADR-025.md decision 8).
pub(super) const BRIDGE_LINES: usize = hoh_core::supervise::DECISION_LINES;
pub(super) const BRIDGE_BYTES: usize = hoh_core::supervise::DECISION_BYTES;

/// The non-empty lines of the bridge file `path`, in order, within [`BRIDGE_LINES`] and [`BRIDGE_BYTES`], and whether the
/// read was cut at either limit (its last lines may be lost, docs/adr/ADR-028.md decision 2, M2T16D-456); none when it is
/// missing, unreadable or not a regular file, opened without blocking so a FIFO there is never waited on (docs/adr/
/// ADR-027.md decision 8's file access).
pub(super) fn read_bridge(path: &Path) -> (Vec<String>, bool) {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let Ok(file) = hoh_core::objects::open_regular(path) else {
        return (Vec::new(), false);
    };
    let limit = u64::try_from(BRIDGE_BYTES).unwrap_or(u64::MAX);
    if file.take(limit + 1).read_to_end(&mut bytes).is_err() {
        return (Vec::new(), false);
    }
    let mut truncated = bytes.len() > BRIDGE_BYTES;
    bytes.truncate(BRIDGE_BYTES);
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let kept: Vec<String> = lines
        .by_ref()
        .take(BRIDGE_LINES)
        .map(str::to_owned)
        .collect();
    truncated |= lines.next().is_some();
    (kept, truncated)
}

/// The size and sha256 of the regular file at `path`, or `None` when there is none (or it cannot be read).
fn digest_of(path: &Path) -> Option<(u64, String)> {
    use std::io::Read as _;
    let mut file = hoh_core::objects::open_regular(path).ok()?;
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        hash.update(&buffer[..n]);
    }
    Some((
        bytes,
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// How a turn's facts fail its attempt (decision 16, ADR-020 decision 1; docs/adr/ADR-030.md decision 6): a typed
/// COMPAT_UNVERIFIED (its gate's keyed refusal) is Compat, or transient when only the files' stamps differed; anything
/// else by its failure code ([`class_of_code`]), never by a COMPAT_UNVERIFIED string.
fn class_of(facts: &Facts) -> FailureClass {
    match facts.compat {
        Some(compat) if compat.stamp_only() => FailureClass::Transient { retry_after: None },
        Some(_) => FailureClass::Compat,
        None => class_of_code(facts.failure.as_deref()),
    }
}

/// How an adapter's failure code fails its attempt: the codes the adapters themselves recognise, BLOCKED_AUTH,
/// MODEL_UNAVAILABLE and BLOCKED_CAPABILITY, give their classes; anything else is transient, a bare COMPAT_UNVERIFIED
/// string and an agent's own text marked `native:` too (only HoH's typed refusals are Compat).
fn class_of_code(code: Option<&str>) -> FailureClass {
    match code {
        Some("BLOCKED_AUTH") => FailureClass::Auth,
        Some("MODEL_UNAVAILABLE") => FailureClass::Model,
        Some("BLOCKED_CAPABILITY") => FailureClass::Capability,
        _ => FailureClass::Transient { retry_after: None },
    }
}

/// A refusal of `reason`, `class`, with `detail` kept in the attempt's event.
fn prompt_refusal(error: hoh_core::prompt::Error) -> Refusal {
    Refusal {
        reason: error.code.to_owned(),
        class: if error.code == "PROMPT_UNAVAILABLE" && error.details["conflicts"].is_null() {
            FailureClass::Transient { retry_after: None }
        } else {
            FailureClass::Decision
        },
        detail: Some(error.to_string()),
        details: Some(error.details),
    }
}

fn refused(reason: &str, class: FailureClass, detail: String) -> Refusal {
    Refusal {
        reason: reason.to_owned(),
        class,
        detail: Some(detail),
        details: None,
    }
}

/// The attempt's outcome from its turn's facts (its prompt was recorded when it was marked RUNNING, docs/adr/ADR-026.md
/// decision 7).
fn outcome(facts: Facts) -> Outcome {
    let success = facts.state == AttemptState::Settled;
    let class = class_of(&facts);
    let mut native_session = facts.native_session.clone();
    let mut events = Vec::new();
    for recorded in facts.recorded {
        match recorded {
            Recorded::Event {
                key,
                kind,
                mut payload,
            } => {
                // A frame too large: how much the reader held at most, the test probe of AC-027-03.
                if kind == hoh_core::kinds::ProducedEventKind::AdapterDiagnostic
                    && payload["reason"] == "PROTOCOL_FRAME_TOO_LARGE"
                    && let Some(object) = payload.as_object_mut()
                {
                    object.insert(
                        "reader_max_buffered".to_owned(),
                        serde_json::json!(facts.max_buffered),
                    );
                }
                events.push((key, kind, payload));
            }
            Recorded::NativeSession(id) => native_session = native_session.or(Some(id)),
        }
    }
    let detail = match facts.state {
        AttemptState::Settled => "SETTLED".to_owned(),
        AttemptState::Cancelled => facts
            .failure
            .clone()
            .unwrap_or_else(|| "CANCELLED".to_owned()),
        _ => facts.failure.clone().unwrap_or_else(|| "FAILED".to_owned()),
    };
    Outcome {
        success,
        detail,
        group_gone: facts.group_reaped,
        class,
        observed: Observed {
            draft_boundary: None,
            resolved_model: facts.resolved_model,
            usage: facts.usage,
            native_session,
            events,
            public_end_gap: None,
            prompt: None,
            raw_log_path: Some(facts.raw_log_path),
            workspace: None,
            messages: Vec::new(),
            messages_truncated: false,
            artifacts: Vec::new(),
            artifacts_failed: Vec::new(),
            final_text: facts.final_text,
        },
        unknown_effect: facts.state == AttemptState::UnknownEffect,
        retry_at: facts.retry_at,
    }
}

/// The turn's diagnostics also in `<raw logs>/diagnostics.jsonl` (decision 18), one JSON line each.
fn keep_diagnostics(outcome: &Outcome) {
    use std::io::Write as _;
    let Some(logs) = &outcome.observed.raw_log_path else {
        return;
    };
    let lines: String = outcome
        .observed
        .events
        .iter()
        .filter(|(_, kind, _)| *kind == hoh_core::kinds::ProducedEventKind::AdapterDiagnostic)
        .map(|(_, _, payload)| format!("{payload}\n"))
        .collect();
    if lines.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(logs).join("diagnostics.jsonl"))
    {
        let _ = file.write_all(lines.as_bytes());
    }
}

impl ProductExecutor {
    fn host_bundle(&self) -> hoh_core::resource_bundle::Bundle {
        self.resources
            .clone()
            .unwrap_or_else(hoh_core::resource_bundle::Bundle::current)
    }

    /// An old pin this binary cannot render is transient, so its checkpoint can still move.
    /// Call only after successful loading: immutable input errors are always decisions.
    fn renderer_refusal(&self, work: &Work, why: String) -> Refusal {
        let old_pin = work
            .assignment
            .resource_bundle
            .as_ref()
            .is_some_and(|pin| pin.resource_bundle_version != self.host_bundle().version());
        let class = if old_pin {
            FailureClass::Transient { retry_after: None }
        } else {
            FailureClass::Decision
        };
        refused("PROMPT_UNAVAILABLE", class, why)
    }

    fn bundle(&self, work: &Work) -> Result<hoh_core::resource_bundle::Bundle, Refusal> {
        work.assignment.resource_bundle.as_ref().map_or_else(
            || Ok(self.host_bundle()),
            |pin| {
                pin.load(&self.project).map_err(|error| {
                    refused(
                        "PROMPT_UNAVAILABLE",
                        FailureClass::Decision,
                        error.to_string(),
                    )
                })
            },
        )
    }

    fn load_skills(&self, work: &Work) -> Result<hoh_core::skills::Loaded, Refusal> {
        hoh_core::skills::load_with_diagnostics(
            &self.project,
            self.global_root().as_deref(),
            &work.run_id,
            &self.bundle(work)?,
        )
        .map_err(prompt_refusal)
    }

    #[cfg(test)]
    fn pack(
        &self,
        work: &Work,
        resolved: &hoh_core::prompt::Resolved,
        package: Option<&serde_json::Value>,
        native_skills: bool,
    ) -> Result<(String, PromptRecord, Vec<PathBuf>), Refusal> {
        self.pack_selected(
            work,
            resolved,
            package,
            &self.load_skills(work)?,
            native_skills,
            &Default::default(),
        )
    }

    /// The prompt `work` is sent, packed from its four layers within its run's budget, its inputs kept as objects, and
    /// the record of it (docs/adr/ADR-026.md decisions 3 to 7); or why it cannot start: CONTEXT_BUDGET_TOO_SMALL with
    /// what the mandatory items need and the budget (decision 9), PROMPT_UNAVAILABLE for a contract whose placeholders
    /// are malformed (both deterministic), CONTEXT_UNAVAILABLE when the objects cannot be written (transient).
    fn pack_selected(
        &self,
        work: &Work,
        resolved: &hoh_core::prompt::Resolved,
        package: Option<&serde_json::Value>,
        skills: &hoh_core::skills::Loaded,
        native_skills: bool,
        fallbacks: &std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<(String, PromptRecord, Vec<PathBuf>), Refusal> {
        use hoh_core::context;
        let bundle = self.bundle(work)?;
        let contract = resolved.effective().map_err(prompt_refusal)?;
        let builtin = (contract.layer == "builtin").then_some(contract.path.as_str());
        if let Err(why) = bundle.renderer_compatible(&work.role, builtin) {
            return Err(self.renderer_refusal(work, why));
        }
        hoh_core::prompt::validate_variables(&resolved.template().map_err(prompt_refusal)?)
            .map_err(|error| Refusal {
                reason: error.code.to_owned(),
                class: FailureClass::Decision,
                detail: Some(error.to_string()),
                details: Some(error.details),
            })?;
        let a = &work.assignment;
        let mut facts = a.context.clone().unwrap_or_default();
        for input in &a.inputs {
            facts.scope.push(super::input_transport::prompt_line(input));
        }
        // What the store named and only the executor reads (docs/adr/ADR-028.md decision 14): registered objects by
        // their digests, and the candidate's changed files at its commit.
        facts.resolve_loads(|sha| hoh_core::objects::get(&self.project, sha));
        if let Some(source) = facts.code.clone() {
            facts.add_code(code_files(&self.project, &source));
        }
        // A work task's path scope: its files at the workspace's HEAD (docs/adr/ADR-035.md decision 3).
        if let Some(paths) = facts.code_scope.clone() {
            facts.add_scoped_code(scoped_files(&self.project, &paths));
        }
        if a.handoff.is_none()
            && let Some(helpers) = &work.helpers
        {
            facts.scope.push(format!("运行中角色消息：{} <message.json> 发送本 Attempt 的 HCP query/steer。咨询使用 intent=consult 与 question；讨论使用 intent=opinion、controversy_id。run-check 仅供冻结验证任务使用。",helpers.ask.display()));
        }
        let lead = package.map(context::lead).unwrap_or_default();
        // A work turn has a bridge file in its attempt's directory (docs/adr/ADR-028.md decision 2), told in its identity
        // header, the values its every output must repeat. A Commander turn is told where the project is (it runs
        // outside it) and no file: its decisions are its final message's block (docs/adr/ADR-032.md decision 1).
        let bridge = bridge_of(&self.project, &work.attempt_id);
        let _ = std::fs::create_dir_all(attempt_logs(&self.project, &work.attempt_id));
        if a.supervision.is_none() {
            facts.identity =
                Some(context::AttemptIdentity {
                    run_id: work.run_id.clone(),
                    task_id: work.task_id.clone(),
                    attempt_id: work.attempt_id.clone(),
                    role: work.role.clone(),
                    role_epoch: a.role_epoch,
                    bridge: bridge.display().to_string(),
                    // A writer's self-test records go to its own directory (docs/adr/ADR-028.md decision 14).
                    self_tests: a
                        .writer
                        .then(|| super::completion::self_tests_dir(&work.attempt_id)),
                    // A verifier is told what it verifies and its request helpers (docs/adr/ADR-028.md decisions 2, 7).
                    verified: a.handoff.as_ref().zip(work.helpers.as_ref()).and_then(
                        |(h, helpers)| {
                            let c = h.package.candidate.as_ref()?;
                            Some(context::Verified {
                                source_task_ids: h.source_task_ids.clone(),
                                candidate: vec![
                                    ("candidate_id".to_owned(), c.id.clone()),
                                    ("git_commit".to_owned(), c.git_commit.clone()),
                                    ("git_tree".to_owned(), c.git_tree.clone()),
                                    ("spec_sha256".to_owned(), c.spec_sha256.clone()),
                                    (
                                        "environment_sha256".to_owned(),
                                        c.environment_sha256.clone(),
                                    ),
                                    ("test_plan_sha256".to_owned(), c.test_plan_sha256.clone()),
                                ],
                                run_check: helpers.run_check.display().to_string(),
                                ask: helpers.ask.display().to_string(),
                            })
                        },
                    ),
                });
        }

        let project = a
            .supervision
            .as_ref()
            .map(|_| self.project.display().to_string());
        let deterministic =
            |why: String| refused("PROMPT_UNAVAILABLE", FailureClass::Decision, why);
        let mut mandatory = context::mandatory(&facts, &work.role, &lead, project.as_deref())
            .map_err(deterministic)?;
        mandatory.schemas = context::output_schemas_with(&work.role, |path| {
            serde_json::from_str(bundle.text(path)?).map_err(|e| e.to_string())
        })
        .map_err(deterministic)?
        .trim_end()
        .to_owned();
        let mut project_sources =
            hoh_core::prompt_files::project_references(&self.project).map_err(prompt_refusal)?;
        project_sources["spec"] = facts.spec.as_ref().map(|(sha, revision)| serde_json::json!({"kind": "spec", "sha256": sha, "revision": revision})).unwrap_or_default();
        let adrs = project_sources["adrs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        mandatory.project.push_str(if adrs.is_empty() {
            "\nADR：无"
        } else {
            "\nADR："
        });
        for reference in &adrs {
            mandatory.project.push_str(&format!(
                "\n- {} sha256={}",
                reference["path"].as_str().unwrap_or_default(),
                reference["sha256"].as_str().unwrap_or_default()
            ));
        }
        let conventions = &project_sources["conventions"];
        if conventions.is_null() {
            mandatory.project.push_str("\n约定：无");
        } else {
            mandatory.project.push_str(&format!(
                "\n约定：{} sha256={}",
                conventions["path"].as_str().unwrap_or_default(),
                conventions["sha256"].as_str().unwrap_or_default()
            ));
        }
        let matched =
            hoh_core::skills::for_turn(&skills.skills, &work.role, facts.skill_phase.as_deref());
        mandatory.project.push_str(&format!(
            "\nSkill 资源包：{}\nSkill 索引：\n",
            bundle.version()
        ));
        for skill in &matched {
            mandatory.project.push_str(&skill.index_line());
            mandatory.project.push('\n');
        }
        mandatory.project.push_str("Skill 索引结束");
        let selected = hoh_core::skills::with_dependencies(&skills.skills, &matched)
            .map_err(prompt_refusal)?;
        let mut native = std::collections::BTreeMap::new();
        let mut fallback_reasons = fallbacks.clone();
        let mut skill_sources = Vec::new();
        for skill in &selected {
            let indexed = matched.iter().any(|s| s.skill.id == skill.skill.id);
            let path = if native_skills && !fallback_reasons.contains_key(&skill.skill.id) {
                match a.session_id.as_deref() {
                    Some(session) => {
                        match hoh_core::skills::native_path(&self.project, session, skill) {
                            Ok(path) => path,
                            Err(error) => {
                                fallback_reasons.insert(
                                    skill.skill.id.clone(),
                                    serde_json::json!({
                                        "path": format!(".hoh/sessions/{}/skills/{}/SKILL.md",
                                            hoh_core::layout::component(session), skill.skill.id),
                                        "kind": error.code,
                                    }),
                                );
                                None
                            }
                        }
                    }
                    None => None,
                }
            } else {
                None
            };
            if let Some(path) = path {
                native.insert(skill.skill.id.clone(), path);
            } else {
                facts.entries.push(skill.entry(indexed));
            }
            skill_sources.push(hoh_core::skills::Source::new(skill, &work.role, indexed));
        }
        let sources = serde_json::json!({
            "role_contract": resolved.revisions(&work.role), "project": project_sources, "skills": skill_sources,
            "task": {"run_id": work.run_id, "task_id": work.task_id, "attempt_id": work.attempt_id, "role_epoch": a.role_epoch},
            "evidence": facts.entries.iter().filter(|e| e.class == context::Class::Evidence)
                .map(|e| serde_json::json!({"path": e.path, "sha256": sha256_hex(e.text.as_bytes())})).collect::<Vec<_>>()
        });
        let version = bundle.version();
        let mut recorded = context::record_resolved(
            context::PromptSources {
                role: &work.role,
                resolved,
                layers: sources,
            },
            &mandatory,
            package,
            &facts.entries,
            facts.params(),
            &version,
        )
        .map_err(|e| match e {
            context::PackError::TooSmall {
                required,
                available,
            } => Refusal {
                reason: "CONTEXT_BUDGET_TOO_SMALL".to_owned(),
                class: FailureClass::Decision,
                detail: Some(e.to_string()),
                details: Some(serde_json::json!({
                    "required": required, "available": available, "estimated": true
                })),
            },
            other => deterministic(other.to_string()),
        })?;
        let mut skill_records = Vec::new();
        for source in &skill_sources {
            let mut value =
                serde_json::to_value(source).map_err(|e| deterministic(e.to_string()))?;
            if let Some(path) = native.get(&source.id) {
                value["state"] = serde_json::json!("native");
                value["native"] = serde_json::json!("pi_skill");
                value["native_path"] = serde_json::json!(
                    path.strip_prefix(&self.project)
                        .map_err(|e| deterministic(e.to_string()))?
                );
                let skill = &skills.skills[&source.id];
                value["tokens"] = serde_json::json!(context::estimate(&skill.source.text));
                value["placed"] = serde_json::json!(0);
            } else {
                let input = recorded
                    .packed
                    .inputs
                    .iter()
                    .find(|i| {
                        i.class == context::Class::Knowledge
                            && i.path == source.path
                            && i.sha256 == source.sha256
                    })
                    .ok_or_else(|| {
                        deterministic(format!("Skill {} missing from packing record", source.id))
                    })?;
                value["state"] = serde_json::json!(input.disposition);
                value["native"] = serde_json::json!("injected");
                value["tokens"] = serde_json::json!(input.tokens);
                value["placed"] = serde_json::json!(input.placed);
            }
            if let Some(reason) = fallback_reasons.get(&source.id) {
                value["native_fallback"] = serde_json::json!(reason);
            }
            skill_records.push(value);
        }
        recorded.event["skills"] = serde_json::json!(skill_records);
        recorded.event["skill_registry"] = serde_json::json!({"builtin": if skills.builtin_registry { "present" } else { "missing" }, "rejected": skills.rejected});
        for skill in &selected {
            // Native bodies also have immutable source objects and prompt revisions, without a packing entry.
            recorded.objects.push(context::Object {
                bytes: skill.source.text.as_bytes().to_vec(),
                mime: "text/markdown",
                kind: "skill",
                name: skill.source.path.clone(),
            });
            recorded.objects.push(context::Object {
                bytes: skill.registry_source.text.as_bytes().to_vec(),
                mime: "application/json",
                kind: "skill_registry",
                name: skill.registry_source.path.clone(),
            });
        }
        // A verifier's delivery, fixed with its packing: the Issue ids its mandatory scope gave with their description
        // (docs/adr/ADR-029.md decision 10).
        if let (Some(ids), Some(event)) = (&facts.confirm_ids, recorded.event.as_object_mut()) {
            event.insert("confirm_ids".to_owned(), serde_json::json!(ids));
        }
        let mut artifacts = Vec::new();
        for object in &recorded.objects {
            let sha = hoh_core::objects::put_checked(
                &self.project,
                &object.bytes,
                self.min_free_bytes,
                None,
            )
            .map_err(|why| {
                refused(
                    "CONTEXT_UNAVAILABLE",
                    FailureClass::Transient { retry_after: None },
                    why.to_string(),
                )
            })?;
            artifacts.push(hoh_core::persistence::ArtifactRow {
                path: hoh_core::objects::relative_path(&sha),
                text_kind: sha.text_classification().map(Into::into),
                sha256: sha,
                bytes: object.bytes.len() as u64,
                mime: object.mime.to_owned(),
                kind: object.kind.to_owned(),
                name: object.name.clone(),
            });
        }
        let mut drift_refs = Vec::new();
        for report in
            hoh_core::prompt_files::drift_reports(&self.project, resolved, &self.host_bundle())
                .map_err(prompt_refusal)?
        {
            let bytes = report.to_string().into_bytes();
            let sha =
                hoh_core::objects::put_checked(&self.project, &bytes, self.min_free_bytes, None)
                    .map_err(|why| {
                        refused(
                            "CONTEXT_UNAVAILABLE",
                            FailureClass::Transient { retry_after: None },
                            why.to_string(),
                        )
                    })?;
            drift_refs.push(serde_json::json!({"layer":report["layer"], "path":report["path"], "base_status":report["base_status"], "sha256":sha}));
            artifacts.push(hoh_core::persistence::ArtifactRow {
                path: hoh_core::objects::relative_path(&sha),
                text_kind: sha.text_classification().map(Into::into),
                sha256: sha,
                bytes: bytes.len() as u64,
                mime: "application/json".to_owned(),
                kind: "resource_drift".to_owned(),
                name: "resource drift".to_owned(),
            });
        }
        recorded.event["resource_drift"] = serde_json::json!(drift_refs);
        // One row per object (an entry's text may also be another's).
        artifacts.sort_by(|x, y| x.sha256.cmp(&y.sha256));
        artifacts.dedup_by(|x, y| x.sha256 == y.sha256);
        let record = PromptRecord {
            chain: resolved.revisions(&work.role),
            layer: contract.layer.to_owned(),
            role: work.role.clone(),
            path: contract.path.clone(),
            content_sha256: sha256_hex(contract.text.as_bytes()),
            sent_sha256: recorded.packed.sha256.clone(),
            packed: Some(hoh_core::persistence::Packing {
                resource_bundle_version: version,
                event: recorded.event,
                artifacts,
            }),
        };
        Ok((
            recorded.packed.prompt,
            record,
            native.into_values().collect(),
        ))
    }

    /// Each failure permanently switches that Skill to the pinned source's knowledge entry.
    /// Repacking can take time, so recheck remaining native copies again before spawn.
    fn recheck_skills(
        &self,
        work: &Work,
        inputs: &SkillRepack,
        turn: &mut hoh_agents::pi::Turn,
        record: &mut PromptRecord,
    ) -> Result<(), Refusal> {
        let deterministic =
            |why: String| refused("PROMPT_UNAVAILABLE", FailureClass::Decision, why);
        let mut fallbacks = std::collections::BTreeMap::new();
        loop {
            let event = &record
                .packed
                .as_ref()
                .ok_or_else(|| deterministic("missing Skill packing record".into()))?
                .event;
            let mut changed = false;
            for skill in event["skills"]
                .as_array()
                .ok_or_else(|| deterministic("missing Skill records".into()))?
            {
                if skill["native"] != "pi_skill" {
                    continue;
                }
                let field = |key: &str| {
                    skill[key]
                        .as_str()
                        .ok_or_else(|| deterministic(format!("missing Skill {key}")))
                };
                if let Err(error) = hoh_core::skills::recheck_native(
                    &self.project,
                    Path::new(field("native_path")?),
                    field("sha256")?,
                ) {
                    fallbacks.insert(
                        field("id")?.to_owned(),
                        serde_json::json!({
                            "path": Path::new(field("native_path")?).join("SKILL.md"),
                            "kind": error.code,
                        }),
                    );
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
            let read_only = event.get("read_only").cloned();
            let (text, mut next, paths) = self.pack_selected(
                work,
                &inputs.contract,
                inputs.package.as_ref(),
                &inputs.skills,
                true,
                &fallbacks,
            )?;
            if let (Some(value), Some(packed)) = (read_only, next.packed.as_mut()) {
                packed.event["read_only"] = value;
            }
            turn.prompt = text;
            turn.launch.skills = paths;
            *record = next;
        }
    }

    /// The turn `work` runs, what it runs as, the fact it was checked against and the record of its prompt, or why it
    /// cannot start: an agent the binding does not name, or that its last look found unusable, is AGENT_UNAVAILABLE in
    /// the Unavailable class (docs/adr/ADR-030.md decision 6; its task waits for its role's vacancy to end, decision
    /// 7); then [`check`] (decision 9's (a) to (d)) before anything else is prepared.
    fn prepare(&self, work: &Work) -> Result<Turn, Refusal> {
        if let Some(PreparingHook(hook)) = &self.preparing {
            hook(&work.role, &work.attempt_id);
        }
        let a = &work.assignment;
        let agent = a.agent.as_deref().and_then(Agent::named).ok_or_else(|| {
            refused(
                "AGENT_UNAVAILABLE",
                FailureClass::Unavailable,
                format!("the binding of {} names no agent", work.role),
            )
        })?;
        // One read of the registry: the agent's last look, what the turn runs as and its fact F (decision 1, -100).
        let current = match self.registry.prepared(agent) {
            Some(Ok(current)) => current,
            Some(Err(why)) => {
                return Err(refused("AGENT_UNAVAILABLE", FailureClass::Unavailable, why));
            }
            None => {
                return Err(refused(
                    "AGENT_UNAVAILABLE",
                    FailureClass::Transient { retry_after: None },
                    format!("{} was not looked at yet", agent.as_str()),
                ));
            }
        };
        #[cfg(debug_assertions)]
        if let Some(PreparedHook(hook)) = &self.prepared {
            hook(&work.attempt_id, &current);
        }
        let usable = check(work, agent, &current)?;
        // The supervision turn runs in the read-only workspace profile, no other (docs/adr/ADR-032.md decision 2); its
        // agent must be granted it now, else it is refused by the source the registry names (decision 4, -201).
        let profile = if a.supervision.is_some() {
            read_only(agent, &usable)?;
            hoh_agents::Profile::ReadOnly
        } else {
            hoh_agents::Profile::Yolo
        };
        let Current {
            ready,
            ran,
            host_check,
            exec_only,
            public,
            ..
        } = current;
        let bundle = self.bundle(work)?;
        let sources = hoh_core::prompt_files::sources_with_bundle(
            &self.project,
            self.global_root().as_deref(),
            &work.run_id,
            &work.role,
            a.prompt.as_deref(),
            &bundle,
        )
        .map_err(prompt_refusal)?;
        // Validate the selected builtin before resolve can reject an old template's variables.
        // User layers keep the normal prompt error and Decision classification.
        if let Some(builtin) = sources.last().filter(|source| source.layer == "builtin") {
            bundle
                .renderer_compatible(&work.role, Some(&builtin.path))
                .map_err(|why| self.renderer_refusal(work, why))?;
        }
        let contract = hoh_core::prompt::resolve(sources).map_err(prompt_refusal)?;
        // A new holder's first turn starts from its handover package (REQ-019 b4), as the store says which turn that
        // is (ADR-024 decision 4): one whose kept input is gone or unreadable is not started without it.
        let package = match (a.first_input, a.session_id.as_deref()) {
            (true, Some(session)) => match first_input(&self.project, session) {
                Ok(Some(package)) => Some(package),
                Ok(None) => {
                    return Err(refused(
                        "FIRST_INPUT_UNAVAILABLE",
                        FailureClass::Transient { retry_after: None },
                        format!("the first input of {session} was given but is not kept"),
                    ));
                }
                Err(why) => {
                    return Err(refused(
                        "FIRST_INPUT_UNAVAILABLE",
                        FailureClass::Transient { retry_after: None },
                        why,
                    ));
                }
            },
            _ => None,
        };
        let native_skills = matches!(&ready.facts, hoh_agents::launch::Facts::Pi { help } if ["--skill", "--no-skills"].iter().all(|flag| hoh_agents::adapter::offers(help, flag)));
        let skills = self.load_skills(work)?;
        let (text, mut record, pi_skills) = self.pack_selected(
            work,
            &contract,
            package.as_ref(),
            &skills,
            native_skills,
            &Default::default(),
        )?;
        let skill_repack = (!pi_skills.is_empty()).then_some(SkillRepack {
            contract,
            package,
            skills,
        });
        // A supervision turn's own record says what it launched in, and with codex this host's check of its sandbox
        // with its reason as prepare saw it, so an unknown check is kept with the attempt (docs/adr/ADR-032.md
        // decision 4, R2): in its context.packed, written in its RUNNING commit.
        if a.supervision.is_some()
            && let Some(Some(event)) = record.packed.as_mut().map(|p| p.event.as_object_mut())
        {
            event.insert(
                "read_only".to_owned(),
                serde_json::json!({"profile": "read_only", "host_check": host_check}),
            );
        }
        let session_id = a.session_id.clone().unwrap_or_default();
        let hoh = self.project.join(".hoh");
        // A Commander turn runs in its session's own directory, outside the project (docs/adr/ADR-025.md decision 3):
        // no project file is found from there; it is told the paths it reads.
        let cwd = match a.supervision.as_ref().and_then(|s| s.workdir.as_deref()) {
            Some(dir) => {
                std::fs::create_dir_all(dir).map_err(|e| {
                    refused(
                        "WORKDIR_UNAVAILABLE",
                        FailureClass::Transient { retry_after: None },
                        format!("{dir}: {e}"),
                    )
                })?;
                PathBuf::from(dir)
            }
            // A verifier works in its run directory, the candidate's checkout (docs/adr/ADR-028.md decision 6).
            None => work.run_dir.clone().unwrap_or_else(|| self.project.clone()),
        };
        let spec = Spec {
            cwd,
            model: a.model.clone(),
            resume: a.native_session.clone(),
            prompt: text,
            logs: attempt_logs(&self.project, &work.attempt_id),
            pi_skills,
            pi_session: (
                hoh.join("sessions").join(component(&session_id)),
                pi_session_id(&session_id),
            ),
            exec_only,
            graces: self.graces,
            profile,
        };
        let prepared = ready
            .turn(agent, spec)
            .map_err(|why| refused("BLOCKED_CAPABILITY", FailureClass::Capability, why))?;
        Ok(Turn {
            agent,
            ready,
            ran,
            usable,
            prepared,
            record,
            skill_repack,
            public,
        })
    }

    /// The start gate of `work`'s turn (docs/adr/ADR-030.md decision 9): checked, expecting the implementation of the
    /// fact `usable` the turn's prepare used, recording to `gate.jsonl` in the attempt's log directory with a key drawn
    /// for it now. A key that cannot be drawn fails the start as the adapters' own start failures do (`SPAWN`,
    /// transient): no new reason code (docs/adr/ADR-030.md "未采用", new reason codes).
    fn gate(&self, work: &Work, agent: Agent, usable: &Usable) -> Result<GateCommand, Refusal> {
        let key = gate_key().map_err(|e| {
            refused(
                "SPAWN",
                FailureClass::Transient { retry_after: None },
                format!("the gate's key could not be drawn: {e}"),
            )
        })?;
        if let Some(KeyHook(hook)) = &self.keys {
            hook(&work.attempt_id, &key);
        }
        let identity = &usable.identity;
        let plan = hoh_agents::probe::exec_plan(
            agent,
            Path::new(&identity.launcher_path),
            Path::new(&identity.implementation_path),
        );
        let env: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            std::iter::once((super::ATTEMPT_ENV.into(), work.marker().into()))
                .chain(work.helpers.iter().flat_map(|h| {
                    [
                        ("HOH_RUN_CHECK".into(), h.run_check.clone().into_os_string()),
                        ("HOH_ASK".into(), h.ask.clone().into_os_string()),
                    ]
                }))
                .collect();
        let env_remove = std::env::vars_os()
            .map(|(name, _)| name)
            .filter(|name| {
                name.as_encoded_bytes().starts_with(b"HOH_")
                    && name != "HOH_AGENT_TEST_CONFIG"
                    && !env.iter().any(|(set, _)| set == name)
            })
            .collect();
        Ok(GateCommand {
            program: self.gate.clone(),
            args: vec!["__gate".into()],
            env_remove,
            env,
            expect: Some(Expect {
                agent,
                identity: identity.clone(),
                stamp: usable.stamp,
                plan: plan.exec,
            }),
            status: Some(GateStatus {
                path: attempt_logs(&self.project, &work.attempt_id).join(GATE_RECORD),
                key,
            }),
        })
    }
}

/// A turn prepared to start: its agent, the look and fact it was checked against, what it runs as, the adapter's
/// turn and the record of its prompt.
struct Turn {
    agent: Agent,
    ready: Ready,
    ran: Ran,
    usable: Box<Usable>,
    prepared: Prepared,
    record: PromptRecord,
    skill_repack: Option<SkillRepack>,
    /// The public-stream admission of the fact prepare checked (docs/adr/ADR-043.md decision 1).
    public: hoh_agents::compat::admission::Admission,
}

struct SkillRepack {
    contract: hoh_core::prompt::Resolved,
    package: Option<serde_json::Value>,
    skills: hoh_core::skills::Loaded,
}

/// Decision 9's checks of `work`'s turn of `agent` (docs/adr/ADR-030.md, "prepare 的核对", M2T15D-100), in order and
/// all from the one fact F in `current`, before anything else of the turn is prepared: (a) the agent is still what F's
/// look found ([`Current::changed`], the registry's one predicate of that: the launcher on the PATH now, the
/// implementation resolved for it now and their stamps, metadata only, against the look's; M2T15R-01), (b) F's entry is
/// verified against the manifest the registry holds, (c) F is not a missing login (BLOCKED_AUTH, Auth), (d) the turn's
/// session is fresh for F (`staffing::fresh`, staffing's own function). (a), (b) and (d) refuse COMPAT_UNVERIFIED in the
/// Compat class. A fact that is none of usable and logged out (its session capabilities could not be read) is
/// AGENT_UNAVAILABLE in the Unavailable class, as a look that found the agent unusable. F's usable form when every
/// check passed.
fn check(work: &Work, agent: Agent, current: &Current) -> Result<Box<Usable>, Refusal> {
    let a = &work.assignment;
    let ready = &current.ready;
    let compat = |detail: String| refused("COMPAT_UNVERIFIED", FailureClass::Compat, detail);
    let name = agent.as_str();
    if let Some(changed) = &current.changed {
        return Err(compat(format!("{name}: {changed}")));
    }
    if current.compat != Compat::Verified {
        return Err(compat(format!(
            "{name} {} is not verified: {}",
            ready.version,
            serde_json::json!(current.compat)
        )));
    }
    let usable = match &current.fact {
        Fact::Usable(usable) => usable.clone(),
        Fact::LoginMissing(why) => {
            return Err(refused("BLOCKED_AUTH", FailureClass::Auth, why.clone()));
        }
        other => {
            return Err(refused(
                "AGENT_UNAVAILABLE",
                FailureClass::Unavailable,
                format!("{name}: {}", serde_json::json!(other)),
            ));
        }
    };
    let session = hoh_core::staffing::Session {
        agent_version: a.agent_version.clone().unwrap_or_default(),
        capabilities: a
            .session_capabilities
            .clone()
            .unwrap_or(serde_json::Value::Null),
        identity: a.session_identity.clone(),
    };
    if !hoh_core::staffing::fresh(&session, &current.fact) {
        return Err(compat(format!(
            "session {} was granted for {}, the agent is now {}; it waits for its rebind",
            a.session_id.as_deref().unwrap_or("(none)"),
            serde_json::json!({"agent_version": session.agent_version, "identity": session.identity,
                               "capabilities": session.capabilities}),
            serde_json::json!({"agent_version": usable.version, "identity": usable.identity,
                               "capabilities": usable.session}),
        )));
    }
    Ok(usable)
}

/// The public channel of `prepared`'s turn (docs/adr/ADR-043.md decision 1): for the transport it runs on (codex: the
/// App Server or exec, `codex::transport`, the adapter's own choice before it starts; claude stream-json; pi RPC),
/// under `admission`, the fact its prepare checked. A version string plays no part.
fn public_channel(
    prepared: &Prepared,
    admission: &hoh_agents::compat::admission::Admission,
) -> (
    hoh_agents::public_stream::Publisher,
    hoh_agents::public_stream::Receiver,
) {
    use hoh_agents::public_stream::Mode;
    let mode = match prepared {
        Prepared::Claude(_) => Mode::Claude,
        Prepared::Codex(turn) => {
            hoh_agents::compat::public::mode_of(hoh_agents::codex::transport(turn))
        }
        Prepared::Pi(_) => Mode::Pi,
    };
    hoh_agents::public_stream::channel(mode, admission)
}

/// Whether `usable` is granted the read-only workspace profile a supervision turn runs in (docs/adr/ADR-032.md decision
/// 4, -201), refused by its source otherwise: withheld by a fact of this host (codex's host check unconfined or
/// unavailable, its App Server degraded to exec) is AGENT_UNAVAILABLE in the Unavailable class, as for an agent that
/// cannot run now, which writes no exclusion; missing from the session record, the binary's own, BLOCKED_CAPABILITY in
/// the Capability class.
fn read_only(agent: Agent, usable: &Usable) -> Result<(), Refusal> {
    const NEEDED: &str = "read_only_workspace";
    if usable.granted.contains(NEEDED) {
        return Ok(());
    }
    let name = agent.as_str();
    if usable.withheld.contains(NEEDED) {
        Err(refused(
            "AGENT_UNAVAILABLE",
            FailureClass::Unavailable,
            format!(
                "{name}: this host withholds {NEEDED} now (its host check or a degrade to exec)"
            ),
        ))
    } else {
        Err(refused(
            "BLOCKED_CAPABILITY",
            FailureClass::Capability,
            format!("{name}:CAPABILITY_UNSUPPORTED:{NEEDED}"),
        ))
    }
}

impl Executor for ProductExecutor {
    fn registry(&self) -> Option<Arc<Registry>> {
        Some(self.registry.clone())
    }

    fn check_gate(&self) -> Option<PathBuf> {
        Some(self.gate.clone())
    }

    /// Taken once the registry has looked at the work's agent (at once, but for a binding made before this host's
    /// first look, as after a restart): a turn is never failed for an agent not looked at yet (M2T07R-250). Not taken
    /// by then, the runner hands it again.
    fn deliver(&self, work: &Work) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let agent = work.assignment.agent.as_deref().and_then(Agent::named);
        match agent {
            Some(agent) if self.registry.seen(agent).is_none() => {
                let registry = self.registry.clone();
                super::begun::spawn(async move {
                    let until = std::time::Instant::now() + DELIVER_WAIT;
                    while registry.seen(agent).is_none() && std::time::Instant::now() < until {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    let _ = tx.send(match registry.seen(agent) {
                        Some(_) => Ok(()),
                        None => Err(format!("{} was not looked at yet", agent.as_str())),
                    });
                });
            }
            _ => {
                let _ = tx.send(Ok(()));
            }
        }
        rx
    }

    /// The new holder's first input kept for its session's first turn (`first_input_path`): the Commander's turns
    /// begin with it (M2-T08).
    fn open_session(&self, start: &SessionStart) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(keep_first_input_checked(
            &self.project,
            start,
            self.min_free_bytes,
            None,
        ));
        rx
    }

    fn start(&self, work: &Work) -> Result<Started, Refusal> {
        let Turn {
            agent,
            ready,
            ran,
            usable,
            mut prepared,
            mut record,
            skill_repack,
            public: admission,
        } = self.prepare(work)?;
        match &mut prepared {
            Prepared::Claude(turn) => turn.observe = self.observe.clone(),
            Prepared::Codex(turn) => turn.observe = self.observe.clone(),
            Prepared::Pi(turn) => turn.observe = self.observe.clone(),
        }
        let gate = self.gate(work, agent, &usable)?;
        let attempt = AttemptRef {
            attempt_id: work.attempt_id.clone(),
            session_id: work.assignment.session_id.clone().unwrap_or_default(),
            role: work.role.clone(),
            agent_version: work
                .assignment
                .agent_version
                .clone()
                .unwrap_or_else(|| ready.version.clone()),
        };
        if let (Prepared::Pi(turn), Some(inputs)) = (&mut prepared, skill_repack) {
            self.recheck_skills(work, &inputs, turn, &mut record)?;
        }
        let (mut public, receiver) = public_channel(&prepared, &admission);
        if let Some(sink) =
            super::log::Windows::for_attempt(self.log_merge_windows, &attempt.attempt_id)
        {
            public.observe_windows(Arc::new(sink));
        }
        match &mut prepared {
            Prepared::Claude(t) => t.public = Some(public),
            Prepared::Codex(t) => t.public = Some(public),
            Prepared::Pi(t) => t.public = Some(public),
        }
        let held = match &prepared {
            Prepared::Claude(turn) => hoh_agents::claude::start(&attempt, turn, &gate),
            Prepared::Codex(turn) => {
                let stats = self.reread_stats.clone();
                hoh_agents::codex::start_with_app_server_stdout(
                    &attempt,
                    turn,
                    &gate,
                    move |id, report| {
                        super::log::reread(id, report);
                        if report.reread_jobs != 0
                            && let Some(tx) = stats
                        {
                            let _ =
                                tx.send((id.to_owned(), report.reread_elapsed, report.reread_peak));
                        }
                    },
                )
            }
            Prepared::Pi(turn) => hoh_agents::pi::start(&attempt, turn, &gate),
        }
        .map_err(|r| {
            let class = class_of_code(Some(&r.code));
            refused(&r.code, class, r.detail)
        })?;
        let id = work.attempt_id.clone();
        if let Some(sender) = held.steers.clone() {
            self.steers
                .lock()
                .map_err(|_| Refusal::from("steer registry poisoned".to_owned()))?
                .insert(id.clone(), sender);
        }
        if let Ok(mut cancels) = self.cancels.lock() {
            cancels.insert(id.clone(), held.cancel.clone());
        }
        let (tx, ended) = oneshot::channel();
        let cancels = self.cancels.clone();
        let steers = self.steers.clone();
        // A degrade is one fact, the registry's, of this identity (decision 15; docs/adr/ADR-032.md decision 10 (A),
        // M2T20R-01): its next turns use exec and the read-only profile is withheld from it, both read by a prepare in
        // one look; a host fact, so staffing moves the commander and prepare refuses it as unavailable.
        let registry = self.registry.clone();
        let identity = ready.entry.identity();
        let turn = held.ended;
        let supervision = work.assignment.supervision.is_some();
        // Every work turn's bridge lines are read at its end, however it ended (docs/adr/ADR-028.md decision 2); a
        // supervision turn's decisions are its final message's block (docs/adr/ADR-032.md decision 1).
        let bridge = attempt_logs(&self.project, &work.attempt_id).join(BRIDGE);
        let logs = attempt_logs(&self.project, &work.attempt_id);
        let project = self.project.clone();
        let min_free_bytes = self.min_free_bytes;
        let mut stopping = self.stopping.subscribe();
        let keeping = self.keeping.clone();
        let watcher = super::begun::spawn(async move {
            let facts = tokio::select! {
                facts = turn => facts,
                // The host stopped first: the turn runs on and the next host's reconcile settles it; nothing of its end
                // is done here, so nothing of this host writes the project after its stop.
                _ = stopping.wait_for(|stopped| *stopped) => return,
            };
            if let Ok(mut senders) = steers.lock() {
                senders.remove(&id);
            }
            if let Ok(mut cancels) = cancels.lock() {
                cancels.remove(&id);
            }
            // A turn whose task was lost: its end is not known, so the sender goes unsent (the runner settles it).
            let Ok(facts) = facts else {
                return;
            };
            if agent == Agent::Codex && facts.degraded.is_some() {
                registry.exec_degraded(Agent::Codex, identity);
            }
            let mut outcome = outcome(facts);
            if supervision {
                (
                    outcome.observed.messages,
                    outcome.observed.messages_truncated,
                ) = hoh_core::supervise::decision_lines(
                    outcome.observed.final_text.as_deref().unwrap_or_default(),
                );
                // Lines in its bridge file can only come from a write past the read-only profile or another process of
                // the same user: never registered, recorded as such in the turn's end (docs/adr/ADR-032.md decision 1).
                if let Some((bytes, sha256)) = digest_of(&bridge) {
                    outcome.observed.events.push((
                        "bridge-ignored".to_owned(),
                        hoh_core::kinds::ProducedEventKind::SupervisorBridgeIgnored,
                        serde_json::json!({"attempt_id": id, "bytes": bytes, "sha256": sha256}),
                    ));
                }
            } else {
                (
                    outcome.observed.messages,
                    outcome.observed.messages_truncated,
                ) = read_bridge(&bridge);
            }
            // Its raw logs kept as objects, on a blocking thread (docs/adr/ADR-026.md decision 10): one that cannot be
            // kept as an object is registered in place; one that cannot be read is a recorded failure.
            let (logs, kept_in, keeping, kept_for) =
                (logs.clone(), project.clone(), keeping.clone(), id.clone());
            let (rows, failed) = super::begun::spawn_blocking(move || {
                if let Some(KeepingHook(hook)) = &keeping {
                    hook(&kept_for);
                }
                keep_logs_with(&kept_in, &logs, min_free_bytes, None)
            })
            .await
            .unwrap_or_else(|e| {
                (
                    Vec::new(),
                    vec![serde_json::json!({"name": "*", "error": e.to_string()})],
                )
            });
            outcome.observed.artifacts = rows;
            outcome.observed.artifacts_failed = failed;
            keep_diagnostics(&outcome);
            let _ = tx.send(outcome);
        });
        if let Ok(mut watchers) = self.watchers.lock() {
            watchers.retain(|w| !w.is_finished());
            watchers.push(watcher);
        }
        let open = held.open;
        Ok(Started {
            pid: held.pid,
            gate: Gate::new(move || {
                open.send(())
                    .map_err(|()| "the turn ended before its gate opened".to_owned())
            })
            .with_public_stream(receiver),
            ended,
            prompt: Some(record),
            ran: Some(ran),
        })
    }

    fn stop(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            self.stopping.send_replace(true);
            if let Ok(mut senders) = self.steers.lock() {
                senders.clear();
            }
            let watchers = self
                .watchers
                .lock()
                .map(|mut w| std::mem::take(&mut *w))
                .unwrap_or_default();
            // A turn still running ends its watcher at once; one whose end came first finishes keeping its raw logs
            // (a blocking copy), within a bound.
            for mut watcher in watchers {
                if tokio::time::timeout(KEEP_STOP, &mut watcher).await.is_err() {
                    watcher.abort();
                }
            }
        })
    }

    fn steer(
        &self,
        work: &Work,
        input: &hoh_core::persistence::InputRow,
    ) -> oneshot::Receiver<hoh_agents::codex::SteerReceipt> {
        use hoh_agents::codex::{Steer, SteerReceipt};
        let (reply, received) = oneshot::channel();
        let sender = self
            .steers
            .lock()
            .ok()
            .and_then(|s| s.get(&work.attempt_id).cloned());
        let request = Steer {
            input_id: input.input_id.clone(),
            text: input.payload["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            expected_turn: None,
            reply,
        };
        if let Some(sender) = sender {
            if let Err(error) = sender.try_send(request) {
                let _ = error.into_inner().reply.send(SteerReceipt::NotNow);
            }
        } else {
            let _ = request.reply.send(SteerReceipt::NotNow);
        }
        received
    }

    fn cancel(&self, work: &Work) -> bool {
        let held = self
            .cancels
            .lock()
            .ok()
            .and_then(|c| c.get(&work.attempt_id).cloned());
        if let Some(cancel) = &held {
            cancel.notify_one();
        }
        held.is_some()
    }

    fn output_bytes(&self, work: &Work) -> Option<u64> {
        output_bytes(&attempt_logs(&self.project, &work.attempt_id))
    }
}

/// The bridge file of a turn, in its attempt's directory (a Commander turn's outputs, a work turn's TaskResult and messages).
const BRIDGE: &str = "messages.jsonl";

/// How many bytes a turn's process has output so far: the sizes of the raw stdout and stderr copies the adapters keep in
/// its attempt's directory `logs` (`*stdout.jsonl`, `*stderr.log`, written as the bytes come; docs/adr/ADR-022.md
/// decision 19 item 3). `None` when the directory or one of them cannot be read, or it holds none.
fn output_bytes(logs: &Path) -> Option<u64> {
    let mut total: Option<u64> = None;
    for entry in std::fs::read_dir(logs).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with("stdout.jsonl") || name.ends_with("stderr.log") {
            total = Some(
                total
                    .unwrap_or(0)
                    .saturating_add(entry.metadata().ok()?.len()),
            );
        }
    }
    total
}

/// Where the raw logs of attempt `attempt_id` go in the project at `project`.
/// Every regular file of an attempt's log directory `logs` kept as an object of the project at `project`, by name
/// order (docs/adr/ADR-026.md decision 10). A file that cannot be kept as an object (the object directory unwritable,
/// full) is registered where it is, under its own sha256 read in pieces, so it can still be referenced; one that cannot
/// even be read, or a directory that cannot be listed, is returned as a failure (`{name, error}`) to be recorded with
/// the rest, never dropped in silence (M2T09R-01).
#[cfg_attr(not(test), allow(dead_code))]
fn keep_logs(
    project: &Path,
    logs: &Path,
) -> (
    Vec<hoh_core::persistence::ArtifactRow>,
    Vec<serde_json::Value>,
) {
    keep_logs_with(project, logs, hoh_core::space::DEFAULT_MIN_FREE_BYTES, None)
}

/// Fault seam for the real raw-log keeper; publication and errors use the product path unchanged.
#[cfg(debug_assertions)]
pub fn debug_keep_logs_low_space(
    project: &Path,
    logs: &Path,
) -> (
    Vec<hoh_core::persistence::ArtifactRow>,
    Vec<serde_json::Value>,
) {
    keep_logs_with(
        project,
        logs,
        hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        Some(0),
    )
}

fn keep_logs_with(
    project: &Path,
    logs: &Path,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> (
    Vec<hoh_core::persistence::ArtifactRow>,
    Vec<serde_json::Value>,
) {
    let mut failed = Vec::new();
    // Its directory gone, an entry that cannot be read or told apart: each a recorded failure (M2T09R-100).
    let directory = logs.display().to_string();
    let mut files: Vec<PathBuf> = Vec::new();
    match std::fs::read_dir(logs) {
        Ok(entries) => {
            for entry in entries {
                match entry.and_then(|e| e.file_type().map(|t| (e.path(), t))) {
                    Ok((path, kind)) if kind.is_file() => files.push(path),
                    Ok(_) => {}
                    Err(e) => {
                        failed.push(serde_json::json!({"name": directory, "error": e.to_string()}))
                    }
                }
            }
        }
        Err(e) => failed.push(serde_json::json!({"name": directory, "error": e.to_string()})),
    }

    files.sort();
    let mut rows = Vec::new();
    for file in files {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mime = if name.ends_with(".jsonl") {
            "application/x-ndjson"
        } else {
            "text/plain"
        };
        let kept =
            hoh_core::objects::put_file_checked(project, &file, min_free_bytes, available_override)
                .map(|(sha, bytes)| {
                    (
                        hoh_core::objects::relative_path(&sha),
                        sha,
                        bytes,
                        "raw_log",
                    )
                })
                .or_else(|_| {
                    let (sha, bytes) = hoh_core::objects::reserve_in_place(project, &file)?;
                    let path = file
                        .strip_prefix(project)
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|_| file.display().to_string());
                    Ok::<_, String>((path, sha, bytes, "raw_log_in_place"))
                });
        match kept {
            Ok((path, sha256, bytes, kind)) => rows.push(hoh_core::persistence::ArtifactRow {
                path,
                text_kind: sha256.text_classification().map(Into::into),
                sha256,
                bytes,
                mime: mime.to_owned(),
                kind: kind.to_owned(),
                name,
            }),
            Err(error) => failed.push(serde_json::json!({"name": name, "error": error})),
        }
    }
    (rows, failed)
}

/// The bridge file of attempt `attempt_id` in the project at `project`, where a reconcile reads it again
/// (docs/adr/ADR-028.md decisions 2 and 4).
pub fn bridge_of(project: &Path, attempt_id: &str) -> PathBuf {
    attempt_logs(project, attempt_id).join(BRIDGE)
}

/// The files the candidate changed (docs/adr/ADR-028.md decision 14's code source). Blocking.
pub(super) fn code_files(
    project: &Path,
    source: &hoh_core::context::CodeSource,
) -> Result<(Vec<hoh_core::context::CodeFile>, usize), String> {
    let git = |args: &[&str]| super::control::git(project, args);
    let names = git(&[
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        &source.base,
        &source.commit,
    ])?;
    let mut paths: Vec<String> = names
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    paths.sort();
    let total = paths.len();
    Ok((read_at(project, &source.commit, paths), total))
}

/// The files under a work task's `paths` in the workspace's HEAD (docs/adr/ADR-035.md decision 3): HEAD, the first
/// [`CODE_FILES`](hoh_core::context::CODE_FILES) of them by path read at it, and how many there are. Blocking.
pub(super) fn scoped_files(
    project: &Path,
    paths: &[String],
) -> Result<(String, Vec<hoh_core::context::CodeFile>, usize), String> {
    let git = |args: &[&str]| super::control::git(project, args);
    let head = git(&["rev-parse", "--verify", "-q", "HEAD^{commit}"])
        .map_err(|_| "工作区还没有提交".to_owned())?;
    let head = String::from_utf8_lossy(&head).trim().to_owned();
    let mut args = vec![
        "ls-tree",
        "-r",
        "-z",
        "--name-only",
        "--full-tree",
        &head,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    let names = git(&args)?;
    let mut found: Vec<String> = names
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    found.sort();
    found.dedup();
    let total = found.len();
    let files = read_at(project, &head, found);
    Ok((head, files, total))
}

/// The first [`CODE_FILES`](hoh_core::context::CODE_FILES) of `paths` read at `commit`, each up to
/// [`CODE_BYTES`](hoh_core::context::CODE_BYTES) of UTF-8 text, else its path only with why.
fn read_at(project: &Path, commit: &str, paths: Vec<String>) -> Vec<hoh_core::context::CodeFile> {
    use hoh_core::context::{CODE_BYTES, CODE_FILES, CodeFile};
    let git = |args: &[&str]| super::control::git(project, args);
    paths
        .into_iter()
        .take(CODE_FILES)
        .map(|path| {
            let at = format!("{commit}:{path}");
            let text = match git(&["cat-file", "-s", &at]) {
                Err(_) => Err("在候选 commit 中没有这个文件（已删除）".to_owned()),
                Ok(size) => match String::from_utf8_lossy(&size).trim().parse::<u64>() {
                    Ok(size) if size <= CODE_BYTES => {
                        git(&["cat-file", "blob", &at]).and_then(|bytes| {
                            String::from_utf8(bytes).map_err(|_| "不是 UTF-8 文本".to_owned())
                        })
                    }
                    _ => Err(format!("超过 {} KiB", CODE_BYTES / 1024)),
                },
            };
            CodeFile { path, text }
        })
        .collect()
}

#[cfg(test)]
mod tests;

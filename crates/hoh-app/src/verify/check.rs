//! The check driver's pre-check (REQ-052 behaviour 4, failure modes 3, 4 and 6; docs/adr/ADR-027.md decision 6 and
//! principle two): before a check's command runs, everything it would be judged by is checked against the frozen
//! candidate, each difference named.

use crate::host::control::git;
use hoh_core::persistence::{
    AcceptanceRow, ArtifactRow, EvidenceHandle, PersistError, Reader, Recording, RecordingSource,
};
use hoh_core::verification::{
    AcSpec, Evidence, FileRef, Manifest, NamedRef, Planned, Record, Runner, Sealed, outcome,
    plan_shape, rows, valid,
};
use serde_json::Value;
use std::path::Path;

/// A check to run on a frozen candidate, by its producer attempt (a qa or reviewer attempt of the candidate's run).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub candidate_id: String,
    pub check_id: String,
    pub argv: Vec<String>,
    pub producer_attempt_id: String,
}

/// A check cleared to run: its candidate, run and frozen plan entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub sealed: Sealed,
    pub run_id: String,
    pub planned: Planned,
}

/// Why a check did not run.
#[derive(Debug)]
pub enum CheckError {
    /// The pre-check found differences, each named; the command did not run and no record was written.
    Refused(Vec<String>),
    /// The store failed.
    Store(PersistError),
    /// git or a file could not be read.
    Io(String),
    /// What a record's recovery found cannot be made good by trying again: its pending facts do not parse, name another
    /// record, or claim objects that are lost (docs/adr/ADR-028.md decision 11's permanent errors, M2T16D-1251).
    Damaged(String),
}

/// git's `-z` output as its entries.
fn entries(out: &[u8]) -> Vec<String> {
    out.split(|b| *b == 0)
        .filter(|e| !e.is_empty())
        .map(|e| String::from_utf8_lossy(e).into_owned())
        .collect()
}

/// Every way the checkout `checkout` differs from the candidate manifest `m` (REQ-052 behaviours 4 and 5, failure
/// modes 1, 3 and 4): its commit and tree, anything uncommitted, the tracked inventory, each source's bytes, and the
/// specification, environment and test plan digests. The pre-check and the post-check are this one function.
pub(crate) fn differences(checkout: &Path, m: &Manifest) -> Result<Vec<String>, CheckError> {
    // The checkout: the candidate's commit, nothing uncommitted, every source as frozen (failure modes 1 and 4).
    let io = CheckError::Io;
    let mut reasons = Vec::new();
    let git = |args: &[&str]| git(checkout, args).map_err(io);
    let rev = |r: &str| -> Result<String, CheckError> {
        Ok(String::from_utf8_lossy(&git(&["rev-parse", r])?)
            .trim()
            .to_owned())
    };
    let (head, tree) = (rev("HEAD")?, rev("HEAD^{tree}")?);
    if head != m.git_commit || tree != m.git_tree {
        reasons.push(format!(
            "checkout changed: HEAD is {head} (tree {tree}), the candidate's {} (tree {})",
            m.git_commit, m.git_tree
        ));
    }
    for entry in entries(&git(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
    ])?) {
        if let Some(path) = entry.get(3..) {
            reasons.push(format!(
                "worktree dirty: {path} ({})",
                entry.get(..2).unwrap_or("")
            ));
        }
    }
    let tracked: std::collections::BTreeSet<String> =
        entries(&git(&["ls-files", "-z"])?).into_iter().collect();
    let frozen: std::collections::BTreeSet<String> =
        m.source_files.iter().map(|f| f.path.clone()).collect();
    for path in tracked.difference(&frozen) {
        reasons.push(format!(
            "source inventory changed: {path} is tracked but not in the candidate"
        ));
    }
    for path in frozen.difference(&tracked) {
        reasons.push(format!(
            "source inventory changed: {path} is in the candidate but no longer tracked"
        ));
    }
    let now = |path: &str| hoh_core::objects::hash_file(&checkout.join(path)).map(|(sha, _)| sha);
    for f in &m.source_files {
        if now(&f.path).ok().as_deref() != Some(f.sha256.as_str()) {
            reasons.push(format!("source changed: {}", f.path));
        }
    }
    // The specification, environment and test plan as frozen (failure mode 3; the test plan named on its own,
    // AC-052-03 variant 1).
    for (name, file) in [
        ("spec", &m.spec),
        ("environment", &m.environment),
        ("test_plan", &m.test_plan),
    ] {
        if now(&file.path).ok().as_deref() != Some(file.sha256.as_str()) {
            reasons.push(format!("{name}_sha256 mismatch: {}", file.path));
        }
    }
    Ok(reasons)
}

/// Check `request` against its frozen candidate in the checkout `checkout`, HoH's state in `state` (the project's
/// `.hoh/`, whose parent holds the objects): every difference is named, none hides another; the candidate's export
/// and test plan are read from the objects the freeze kept, never from working files that may have changed
/// (decision 4, M2T10D-104).
pub fn pre_check(
    reader: &Reader,
    checkout: &Path,
    state: &Path,
    request: &Request,
) -> Result<Ready, CheckError> {
    pre_check_with(
        reader,
        checkout,
        state,
        request,
        hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        None,
    )
}

fn pre_check_with(
    reader: &Reader,
    checkout: &Path,
    state: &Path,
    request: &Request,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<Ready, CheckError> {
    let io = CheckError::Io;
    let refused = |why: String| CheckError::Refused(vec![why]);
    let id = &request.candidate_id;
    let row = reader
        .candidate(id)
        .map_err(CheckError::Store)?
        .ok_or_else(|| refused(format!("candidate {id} is not frozen in this project")))?;
    let project = state
        .parent()
        .ok_or_else(|| io(format!("{} has no parent", state.display())))?;
    let object = |sha256: &str| hoh_core::objects::get(project, sha256);
    let export = row.source_path.rsplit('/').next().unwrap_or_default();
    let sealed = object(export)
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string()))
        .and_then(|value| Sealed::from_value(&value))
        .map_err(|e| {
            refused(format!(
                "the manifest of candidate {id} cannot be read as frozen: {e}"
            ))
        })?;
    if &sealed.candidate_id != id {
        return Err(refused(format!(
            "manifest identity: the manifest kept for {id} computes {}",
            sealed.candidate_id
        )));
    }
    let m = &sealed.manifest;
    let mut reasons = Vec::new();
    // The producer: a qa or reviewer attempt of the candidate's run (principle two), checked before anything runs.
    let attempt = &request.producer_attempt_id;
    match reader.producer(attempt).map_err(CheckError::Store)? {
        None => reasons.push(format!("PRODUCER_MISSING: there is no attempt {attempt}")),
        Some(p) => {
            if p.run_id != row.run_id {
                reasons.push(format!(
                    "PRODUCER_MISMATCH: attempt {attempt} is of run {}, candidate {id} of run {}",
                    p.run_id, row.run_id
                ));
            }
            if p.role != "qa" && p.role != "reviewer" {
                reasons.push(format!(
                    "PRODUCER_NOT_INDEPENDENT: attempt {attempt} is a {} attempt; only qa and reviewer attempts \
                     produce evidence",
                    p.role
                ));
            }
        }
    }
    let differing = differences(checkout, m)?;
    // The frozen spec and release-policy objects a judgement reads, there before the command runs: one lost is put
    // back from the checkout just found unchanged, or the check is refused (M2T10R-352).
    if differing.is_empty() {
        let policy = m
            .source_files
            .iter()
            .find(|f| f.path == crate::verify::freeze::RELEASE_POLICY);
        for kept in std::iter::once(&m.spec).chain(policy) {
            if !hoh_core::objects::present(project, &kept.sha256)
                && hoh_core::objects::put_file_checked(
                    project,
                    &checkout.join(&kept.path),
                    min_free_bytes,
                    available_override,
                )
                .ok()
                .map(|(sha, _)| sha)
                .as_deref()
                    != Some(kept.sha256.as_str())
            {
                reasons.push(format!(
                    "the frozen object of {} is lost and the checkout does not give it back",
                    kept.path
                ));
            }
        }
    }
    reasons.extend(differing);
    // HoH's own state still ignored and untracked, as the freeze required (decision 3, M2T10R-06).
    let record = format!("evidence/{id}/{}/RECORD", request.check_id);
    let writes = [
        format!("{record}/execution.json"),
        "pending/RECORD.json".to_owned(),
        format!("{record}/stdout.log"),
        format!("{record}/artifacts/test-results.jsonl"),
    ];
    reasons.extend(crate::verify::freeze::state_guard(checkout, state, &writes).map_err(io)?);
    // The check as the frozen plan has it (failure mode 6), read from the plan object.
    let plan: Value = object(&m.test_plan.sha256)
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .map_err(|e| refused(format!("the frozen test plan of {id} cannot be read: {e}")))?;
    // The plan of the locked check-plan schema's shape (principle one rule 1, M2T10R-01).
    reasons.extend(plan_shape(&plan));
    let check = &request.check_id;
    let planned = match plan["checks"].get(check.as_str()) {
        None => {
            reasons.push(format!("check_id {check} is not in the frozen plan"));
            None
        }
        Some(entry) => {
            let strings = |v: &Value| -> Vec<String> {
                v.as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let planned = Planned {
                argv: strings(&entry["argv"]),
                mode: entry["mode"].as_str().unwrap_or_default().to_owned(),
                cwd: entry["cwd"].as_str().unwrap_or(".").to_owned(),
                artifacts: strings(&entry["artifacts"]),
            };
            if request.argv != planned.argv {
                reasons.push(format!(
                    "argv differs from the frozen plan: {:?} is not {:?}",
                    request.argv, planned.argv
                ));
            }
            let inside = std::fs::canonicalize(checkout.join(&planned.cwd))
                .ok()
                .zip(std::fs::canonicalize(checkout).ok())
                .is_some_and(|(cwd, root)| cwd.starts_with(&root) && cwd.is_dir());
            if !inside {
                reasons.push(format!(
                    "cwd {} is not a directory inside the checkout",
                    planned.cwd
                ));
            }
            if !["mock", "live", "product"].contains(&planned.mode.as_str()) {
                reasons.push(format!(
                    "check {check} is planned in mode {}: the product runs mock, live and product checks only \
                     (a bundle check is the bootstrap tools')",
                    planned.mode
                ));
            }
            Some(planned)
        }
    };
    match planned {
        Some(planned) if reasons.is_empty() => Ok(Ready {
            sealed,
            run_id: row.run_id,
            planned,
        }),
        _ => Err(CheckError::Refused(reasons)),
    }
}

/// What a check's run recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct Ran {
    pub record_id: String,
    /// The record's own directory, `.hoh/evidence/<candidate>/<check>/<record>/`.
    pub record_dir: std::path::PathBuf,
    pub outcome: hoh_core::verification::Outcome,
    /// The validity reasons, empty when valid.
    pub reasons: Vec<&'static str>,
}

/// The six variables a check's command gets, as tools/run_check.py sets them (docs/adr/ADR-027.md decision 6).
fn check_env(
    artifacts: &Path,
    request: &Request,
    sealed: &Sealed,
    export: &Path,
    record_id: &str,
) -> Vec<(&'static str, String)> {
    vec![
        ("HOH_EVIDENCE_DIR", artifacts.to_string_lossy().into_owned()),
        ("HOH_CHECK_ID", request.check_id.clone()),
        ("HOH_CANDIDATE_ID", sealed.candidate_id.clone()),
        ("HOH_SPEC_SHA256", sealed.manifest.spec.sha256.clone()),
        ("HOH_CANDIDATE_FILE", export.to_string_lossy().into_owned()),
        ("HOH_CHECK_RECORD_ID", record_id.to_owned()),
    ]
}

/// A fresh record id, a random UUID (as tools/run_check.py's `uuid.uuid4()`).
fn new_record_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty());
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

/// A run's exit code and `timed_out` as the record writes them, from the substrate's two dimensions
/// (docs/adr/ADR-027.md decision 6, M2T10D-700): a cancelled or abandoned run is 130 (run_check's interrupt), whatever
/// the child exited with, so it never claims success; a run past its deadline is timed out; a signal is its negative
/// number (Python's convention, as run_check records it).
fn recorded_exit(
    status: Option<hoh_agents::process::Termination>,
    cause: hoh_agents::process::Cause,
) -> (i64, bool) {
    use hoh_agents::process::{Cause, Termination};
    let code = match status {
        Some(Termination::Code(code)) => i64::from(code),
        Some(Termination::Signal(signal)) => -i64::from(signal),
        None => -9,
    };
    match cause {
        Cause::Cancelled | Cause::Abandoned => (130, false),
        Cause::DeadlineExceeded => (code, true),
        Cause::Exited => (code, false),
    }
}

/// `path` relative to the project root `project`, as records name files.
fn relative_to(project: &Path, path: &Path) -> String {
    path.strip_prefix(project)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// A run's facts, which its judgement cannot get again from the files (docs/adr/ADR-027.md decision 8, recovery
/// protocol): its record and the objects kept of it, the trees before and after, the post-check's differences and the
/// clocks. They are the record's pending file (`.hoh/pending/`) until its evidence is committed; the judgement is never kept
/// with them, it is made on the files as they are when the record is committed (M2T10R-103).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Facts {
    record: Record,
    record_object: ArtifactRow,
    objects: Vec<ArtifactRow>,
    tree_before: Value,
    tree_after: Value,
    integrity: Vec<String>,
    clock: Value,
}

/// The world a record is judged in (docs/adr/ADR-027.md principle one): the store's attempts and candidates, the
/// project's files, the frozen plan and the candidate's release policy.
struct World<'a> {
    reader: &'a Reader,
    project: &'a Path,
    evidence: &'a Path,
    plan: &'a Value,
    policy: Option<Value>,
}

impl hoh_core::verification::Lookup for World<'_> {
    fn producer(&self, attempt_id: &str) -> Option<hoh_core::verification::Producer> {
        self.reader.producer(attempt_id).ok().flatten()
    }

    fn run_of(&self, candidate_id: &str) -> Option<String> {
        self.reader
            .candidate(candidate_id)
            .ok()
            .flatten()
            .map(|c| c.run_id)
    }

    fn sha256_of(&self, path: &str) -> Option<String> {
        hoh_core::objects::hash_file(&self.project.join(path))
            .ok()
            .map(|(sha, _)| sha)
    }

    fn candidate_at(&self, path: &str) -> Option<String> {
        let bytes = hoh_core::objects::read_regular(&self.project.join(path)).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        Sealed::from_value(&value).ok().map(|s| s.candidate_id)
    }

    fn inside(&self, path: &str, dir: &str) -> bool {
        let real = |p: &str| std::fs::canonicalize(self.project.join(p)).ok();
        real(path)
            .zip(real(dir))
            .is_some_and(|(p, d)| p.starts_with(d))
    }

    fn record_id_reused(&self, record_id: &str, record_dir: &str) -> bool {
        // A record directory is named by its record id: another one of the same name is a reuse (rule 19).
        let own = self.project.join(record_dir);
        let mut reused = false;
        for candidate in std::fs::read_dir(self.evidence)
            .into_iter()
            .flatten()
            .flatten()
        {
            for check in std::fs::read_dir(candidate.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let other = check.path().join(record_id);
                reused |= other != own && other.is_dir();
            }
        }
        reused
    }

    fn overlaps(&self, dir: &str) -> bool {
        // Every record directory is `.hoh/evidence/<candidate>/<check>/<record>/`, made new by its run.
        let dir = self.project.join(dir);
        let mut overlapping = false;
        for candidate in std::fs::read_dir(self.evidence)
            .into_iter()
            .flatten()
            .flatten()
        {
            for check in std::fs::read_dir(candidate.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                for record in std::fs::read_dir(check.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    let other = record.path();
                    overlapping |=
                        other != dir && (other.starts_with(&dir) || dir.starts_with(&other));
                }
            }
        }
        overlapping
    }

    fn planned(&self, check_id: &str) -> Option<Planned> {
        self.plan["checks"].get(check_id).map(planned_of)
    }

    fn live_sessions(&self, path: &str) -> Option<Value> {
        let bytes = hoh_core::objects::read_regular(&self.project.join(path)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn policy(&self, check_id: &str) -> hoh_core::verification::PolicyCheck {
        use hoh_core::verification::{Policy, PolicyCheck};
        match &self.policy {
            None => PolicyCheck::NoPolicy,
            Some(policy) => match policy["checks"].get(check_id) {
                None => PolicyCheck::Missing,
                Some(c) => PolicyCheck::Check(Policy {
                    mode: c["mode"].as_str().unwrap_or_default().to_owned(),
                    degradable: c["degradable"] == true,
                    requires_plugins: c["requires_plugins"] == true,
                }),
            },
        }
    }
}

/// A check plan entry as [`Planned`].
fn planned_of(entry: &Value) -> Planned {
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    Planned {
        argv: strings(&entry["argv"]),
        mode: entry["mode"].as_str().unwrap_or_default().to_owned(),
        cwd: entry["cwd"].as_str().unwrap_or(".").to_owned(),
        artifacts: strings(&entry["artifacts"]),
    }
}

/// What joins a check's command, by its pid, to its attempt's cgroup: the error when it could not.
pub type Adopt = Box<dyn FnOnce(u32) -> Result<(), String> + Send>;

/// How a check's command is started beyond what its plan says: variables of its own (a verifier attempt's marker, so
/// the attempt's stop and a reconcile find it, docs/adr/ADR-021.md decision 8d) and what to do with its pid as soon as
/// it exists (join the attempt's cgroup; docs/adr/ADR-028.md decision 7).
#[derive(Default)]
pub struct Launch {
    pub env: Vec<(String, String)>,
    /// Join the command's pid to the attempt's cgroup. With a start gate, failure keeps it closed and records
    /// started=false/127. Without a gate the command already started: cancellation keeps started=true (CR-038).
    pub adopt: Option<Adopt>,
    /// The start gate program (`hoh`, run as `hoh __check-gate`) that holds the command until `adopt` has returned, so
    /// nothing of it runs, nor forks, outside the attempt's cgroup (docs/adr/ADR-028.md decision 7, M3B-201); none:
    /// the command starts directly and `adopt` follows its start.
    pub gate: Option<std::path::PathBuf>,
    /// Called in the commit of the candidate's pending records before the command ([`reconcile`]'s own task), before
    /// it reads them: a test's hold there while the host stops (CR-006); none in the product.
    pub reconciling: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("env", &self.env)
            .field("adopt", &self.adopt.is_some())
            .field("gate", &self.gate)
            .field("reconciling", &self.reconciling.is_some())
            .finish()
    }
}

/// Run `request`'s check on its frozen candidate (REQ-052 behaviours 4 to 8; docs/adr/ADR-027.md decisions 6 to 9):
/// pre-checked (refused before anything runs, no record), run on the process substrate with the six variables and the
/// plan's timeout, post-checked with the same comparison, recorded under `.hoh/evidence/` (a new directory, never
/// overwritten), its outputs kept as objects, judged by principle one and stored as evidence.
pub async fn run(
    store: &hoh_core::persistence::Store,
    checkout: &Path,
    state: &Path,
    request: &Request,
) -> Result<Ran, CheckError> {
    run_with(store, checkout, state, request, Launch::default()).await
}

/// [`run`], its command started as `launch` says (a verifier attempt's check, docs/adr/ADR-028.md decision 7).
pub async fn run_with(
    store: &hoh_core::persistence::Store,
    checkout: &Path,
    state: &Path,
    request: &Request,
    launch: Launch,
) -> Result<Ran, CheckError> {
    let blocking = |e: tokio::task::JoinError| CheckError::Io(format!("the check stopped: {e}"));
    let io = CheckError::Io;
    let handle = store.evidence_handle();
    let (min_free, avail) = (handle.min_free_bytes(), handle.public_available_bytes());
    let project = state
        .parent()
        .ok_or_else(|| io(format!("{} has no parent", state.display())))?
        .to_owned();
    // Before: the pre-check (refused, nothing has run and nothing is left) and the workspace observed.
    let before = {
        let reader = handle.reader().map_err(CheckError::Store)?;
        let (checkout, state, request, project) = (
            checkout.to_owned(),
            state.to_owned(),
            request.clone(),
            project.clone(),
        );
        crate::host::begun::spawn_blocking(move || -> Result<_, CheckError> {
            let ready = pre_check_with(&reader, &checkout, &state, &request, min_free, avail)?;
            let row = reader
                .candidate(&request.candidate_id)
                .map_err(CheckError::Store)?
                .ok_or_else(|| CheckError::Refused(vec!["the candidate went away".to_owned()]))?;
            let plan: Value =
                hoh_core::objects::get(&project, &ready.sealed.manifest.test_plan.sha256)
                    .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
                    .map_err(CheckError::Io)?;
            let timeout = plan["checks"][&request.check_id]["timeout_seconds"]
                .as_f64()
                .unwrap_or(3600.0);
            let tree_before = crate::host::control::workspace(&checkout);
            Ok((ready, tree_before, timeout, project.join(&row.source_path)))
        })
        .await
        .map_err(blocking)??
    };
    let (ready, tree_before, timeout, export) = before;
    // Then the records a crash or a failed commit left without their evidence: a later run never takes their place in
    // the history (M2T10R-05). After the pre-check, which has put back any frozen object a judgement reads (M2T10R-352).
    let mut launch = launch;
    reconcile_with(
        &handle,
        state,
        &request.candidate_id,
        launch.reconciling.take(),
    )
    .await?;
    // The record's own new directory, and its lock.
    let (record_id, record_dir, lock) = {
        let (state, request) = (state.to_owned(), request.clone());
        crate::host::begun::spawn_blocking(move || -> Result<_, CheckError> {
            let record_id = new_record_id();
            let dir = state
                .join("evidence")
                .join(&request.candidate_id)
                .join(&request.check_id);
            std::fs::create_dir_all(&dir)
                .map_err(|e| CheckError::Io(format!("{}: {e}", dir.display())))?;
            let record_dir = dir.join(&record_id);
            // Append-only (behaviour 8): a record directory is made new, never reused.
            std::fs::create_dir(&record_dir)
                .and_then(|()| std::fs::create_dir(record_dir.join("artifacts")))
                .map_err(|e| CheckError::Io(format!("{}: {e}", record_dir.display())))?;
            // The record's lock, taken before the command runs and held to the commit: the finishing task never opens
            // a path the command could have written to lock its record (M2T10R-350).
            let lock = lock_record(&state, &record_id, true)?
                .ok_or_else(|| CheckError::Io("the record's lock was not granted".to_owned()))?;
            Ok((record_id, record_dir, lock))
        })
        .await
        .map_err(blocking)??
    };
    // The run, its post-check and its record are a task of their own: dropping this future cancels the command, never
    // its record (docs/adr/ADR-027.md decision 6, M2T10R-03).
    let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
    let finishing = crate::host::begun::spawn_finishing(finish(
        handle,
        Finish {
            checkout: checkout.to_owned(),
            state: state.to_owned(),
            project,
            request: request.clone(),
            ready,
            tree_before,
            record_id,
            record_dir,
            lock,
            _hold: hold_checkout(checkout),
            timeout,
            export,
            launch,
        },
        cancelled,
    ));
    let ran = finishing.await.map_err(blocking)?;
    drop(cancel);
    ran
}

/// The checkouts whose checks are still finishing in this process, by how many: a run directory one of them reads must
/// outlive its attempt until they end (docs/adr/ADR-028.md decision 8, M2T16R-150).
static IN_FLIGHT: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// A check finishing in `checkout`, held until dropped.
pub(crate) struct CheckoutHold(std::path::PathBuf);

impl Drop for CheckoutHold {
    fn drop(&mut self) {
        if let Ok(mut held) = IN_FLIGHT.lock()
            && let Some(n) = held.get_mut(&self.0)
        {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.0);
            }
        }
    }
}

/// Hold `checkout` as read by a check still finishing (see [`CheckoutHold`]).
pub(crate) fn hold_checkout(checkout: &Path) -> CheckoutHold {
    if let Ok(mut held) = IN_FLIGHT.lock() {
        *held.entry(checkout.to_owned()).or_insert(0) += 1;
    }
    CheckoutHold(checkout.to_owned())
}

/// The checkouts a check still finishing reads.
pub fn checkouts_in_flight() -> std::collections::BTreeSet<std::path::PathBuf> {
    IN_FLIGHT
        .lock()
        .map(|held| held.keys().cloned().collect())
        .unwrap_or_default()
}

/// What the pre-phase hands the finishing task.
struct Finish {
    checkout: std::path::PathBuf,
    state: std::path::PathBuf,
    project: std::path::PathBuf,
    request: Request,
    ready: Ready,
    tree_before: Value,
    record_id: String,
    record_dir: std::path::PathBuf,
    /// The record's lock, held from before the command to the commit.
    lock: RecordLock,
    /// Its checkout held as read until the finishing ends (M2T16R-150).
    _hold: CheckoutHold,
    timeout: f64,
    export: std::path::PathBuf,
    launch: Launch,
}

/// The command on the process substrate, then the post-check, the record, the objects, the judgement and the evidence.
/// Once the command has started this always ends in a record: `cancelled` resolving (its sender dropped) cancels the
/// command and the run is recorded as interrupted; a post-check that fails is recorded as a change it cannot rule out;
/// what the command did to its record directory is recorded as changes (`reclaim`); the run's facts are kept as
/// pending under `.hoh/pending/` before the commit, so a failed commit is recorded by the next run's [`reconcile`]
/// (M2T10R-02, -03, -05, -450).
async fn finish(
    handle: EvidenceHandle,
    f: Finish,
    mut cancelled: tokio::sync::oneshot::Receiver<()>,
) -> Result<Ran, CheckError> {
    use hoh_agents::process::{Config, Escalation, Event, Process};
    let blocking = |e: tokio::task::JoinError| CheckError::Io(format!("the check stopped: {e}"));
    let io = CheckError::Io;
    let Finish {
        checkout,
        state,
        project,
        request,
        ready,
        tree_before,
        record_id,
        record_dir,
        lock,
        _hold,
        timeout,
        export,
        launch,
    } = f;
    let request = &request;
    // The command, on the process substrate (argv only, its own process group, the plan's timeout).
    let artifacts_dir = record_dir.join("artifacts");
    let (stdout, stderr) = (record_dir.join("stdout.log"), record_dir.join("stderr.log"));
    // Started on the wall clock, measured on the monotonic clock (docs/05; docs/adr/ADR-027.md decision 6).
    let started = std::time::SystemTime::now();
    let began = std::time::Instant::now();
    // With an attempt's cgroup to join, the command is held at its start gate until the adoption has returned, so
    // nothing of it runs, nor forks, outside that cgroup (docs/adr/ADR-028.md decision 7, M3B-201); the gate execs it in
    // its own place (the same pid, process group and environment).
    let gated = launch.gate.clone().filter(|_| launch.adopt.is_some());
    let channel = gated
        .as_ref()
        .map(|_| crate::gate::report::Channel::new())
        .transpose()
        .map_err(|e| io(format!("the check's exec report: {e}")))?;
    let (mut exec_report, stdin) = match channel {
        Some((channel, stdin)) => (Some(channel), std::process::Stdio::from(stdin)),
        None => (None, std::process::Stdio::piped()),
    };
    let command = || {
        let mut command = match &gated {
            Some(gate) => {
                let mut command = std::process::Command::new(gate);
                command.arg("__check-gate");
                command.args(&ready.planned.argv);
                command
            }
            None => {
                let mut command = std::process::Command::new(&ready.planned.argv[0]);
                command.args(&ready.planned.argv[1..]);
                command
            }
        };
        command
            .current_dir(checkout.join(&ready.planned.cwd))
            .envs(check_env(
                &artifacts_dir,
                request,
                &ready.sealed,
                &export,
                &record_id,
            ))
            .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        command
    };
    let config = Config {
        deadline: Some(std::time::Duration::from_secs_f64(timeout)),
        stdout_copy: Some(stdout.clone()),
        stderr_copy: Some(stderr.clone()),
        ..Config::default()
    };
    // What HoH made for the run, by identity, before the child exists (M2T10R-501, -600): the output copies are made
    // here, and the substrate opens them again truncating the same files.
    std::fs::write(&stdout, b"").map_err(|e| io(format!("{}: {e}", stdout.display())))?;
    std::fs::write(&stderr, b"").map_err(|e| io(format!("{}: {e}", stderr.display())))?;
    let owned = Owned {
        dir: identity(&record_dir),
        stdout: identity(&stdout),
        stderr: identity(&stderr),
    };
    let spawned = Process::spawn_with_stdin(
        command(),
        config,
        &hoh_core::spawn::Direct::plain(),
        stdin,
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    );
    let (exit_code, timed_out, command_started) = match spawned {
        Ok(mut process) => {
            // An adoption that failed leaves the command outside the attempt's cgroup: it must not run (M3LD-01).
            let refused = launch.adopt.and_then(|adopt| adopt(process.pid()).err());
            // SCM_RIGHTS is sent only after adoption. A failed delivery is a diagnostic failure, never evidence
            // that the checked command did not start. Cancellation still owns and reaps the gate's process group.
            let delivery_error = if refused.is_none() {
                exec_report
                    .as_mut()
                    .and_then(|channel| channel.deliver().err())
            } else {
                None
            };
            let mut cancelling = refused.is_some() || delivery_error.is_some();
            if cancelling {
                process.cancel(Escalation::default());
            }
            let mut report = None;
            loop {
                tokio::select! {
                    event = process.next() => match event {
                        Some(Event::Exit(r)) => report = Some(r),
                        Some(_) => {}
                        None => break,
                    },
                    _ = &mut cancelled, if !cancelling => {
                        cancelling = true;
                        process.cancel(Escalation::default());
                    }
                }
            }
            let report = report
                .ok_or_else(|| io("the check's process ended without its report".to_owned()))?;
            match refused {
                // CR-038: only a closed start gate proves that the command never ran. An ungated
                // command already started; preserve that fact even when adoption fails.
                Some(error) => {
                    use std::io::Write as _;
                    std::fs::OpenOptions::new()
                        .append(true)
                        .open(&stderr)
                        .and_then(|mut file| {
                            writeln!(file, "hoh: the check's cgroup adoption failed: {error}")
                        })
                        .map_err(|e| io(format!("{}: {e}", stderr.display())))?;
                    (127, false, gated.is_none())
                }
                None => {
                    let (exit, timed) = recorded_exit(report.status, report.cause);
                    if let Some(error) = delivery_error {
                        use std::io::Write as _;
                        std::fs::OpenOptions::new()
                            .append(true)
                            .open(&stderr)
                            .and_then(|mut file| {
                                writeln!(
                                    file,
                                    "hoh: cannot deliver gate report descriptor: {error}"
                                )
                            })
                            .map_err(|e| io(e.to_string()))?;
                    }
                    let exec_failed = exec_report
                        .as_ref()
                        .is_some_and(|channel| channel.exec_failed());
                    // Preserve a timeout/cancellation even when the gate reported a failed exec: only a
                    // completed launch failure is safe to classify as NOT_STARTED.
                    (exit, timed, !(exit == 127 && !timed && exec_failed))
                }
            }
        }
        Err(e) => {
            // As run_check does when the command cannot start: 127, the error as its stderr.
            std::fs::write(&stdout, b"").map_err(|e| io(e.to_string()))?;
            std::fs::write(&stderr, e.to_string()).map_err(|e| io(e.to_string()))?;
            (127, false, false)
        }
    };
    let elapsed = began.elapsed();
    let wall_finished = std::time::SystemTime::now();
    // The record's finish is its start plus the monotonic time: interval and duration agree by construction and never
    // run backwards, the duration is the time that passed (a jumped or stepped-back wall clock moves neither); the
    // wall clock's own finish goes to the evidence event (M2T10D-701, -750).
    let finished = started + elapsed;
    // After: the post-check, the record, the objects.
    let facts = {
        let (checkout, request, project, ready) = (
            checkout.to_owned(),
            request.clone(),
            project.clone(),
            ready.clone(),
        );
        let (record_dir, record_id, export, state) = (
            record_dir.clone(),
            record_id.clone(),
            export.clone(),
            state.clone(),
        );
        let (min_free, avail) = (handle.min_free_bytes(), handle.public_available_bytes());
        crate::host::begun::spawn_blocking(move || -> Result<Facts, CheckError> {
            let io = |e: String| CheckError::Io(e);
            // A post-check that cannot run cannot show the source unchanged: that is recorded, never lost (M2T10R-02).
            let mut integrity =
                differences(&checkout, &ready.sealed.manifest).unwrap_or_else(|e| {
                    vec![format!(
                        "post-check failed, so the source cannot be shown unchanged: {}",
                        described(&e)
                    )]
                });
            // The record directory is the command's to write beside its artifacts; once it has ended, the finishing
            // task takes the reserved names back: whatever the command did to them is a change recorded, never an
            // abort (M2T10R-450).
            integrity.extend(reclaim(&record_dir, &owned).map_err(io)?);
            // The record id is new: a pending file there already is one the command wrote (M2T10R-552).
            let planted = pending_path(&state, &record_id);
            if std::fs::symlink_metadata(&planted).is_ok() {
                remove_tree(&planted).map_err(io)?;
                integrity.push("the command wrote HoH's pending file for its record".to_owned());
            }
            let tree_after = crate::host::control::workspace(&checkout);
            let rel = |p: &Path| relative_to(&project, p);
            let file = |p: &Path| -> Result<FileRef, CheckError> {
                Ok(FileRef {
                    path: rel(p),
                    sha256: hoh_core::objects::hash_file(p).map_err(io)?.0,
                })
            };
            let mut artifacts = Vec::new();
            let mut missing = Vec::new();
            for name in &ready.planned.artifacts {
                let f = record_dir.join("artifacts").join(name);
                match std::fs::symlink_metadata(&f) {
                    // An artifact the command left unreadable is not there to be bound (M2T10R-500).
                    Ok(m) if m.file_type().is_file() => match file(&f) {
                        Ok(r) => artifacts.push(NamedRef {
                            name: name.clone(),
                            path: r.path,
                            sha256: r.sha256,
                        }),
                        Err(_) => missing.push(name.clone()),
                    },
                    _ => missing.push(name.clone()),
                }
            }
            let export_ref = file(&export)?;
            let instant = |t| hoh_core::time::rfc3339_millis_utc(t);
            let duration = elapsed.as_secs_f64();
            let m = &ready.sealed.manifest;
            let record = Record {
                schema_version: "1.1".to_owned(),
                record_type: "command_execution".to_owned(),
                record_id: record_id.clone(),
                check_id: request.check_id.clone(),
                candidate_id: ready.sealed.candidate_id.clone(),
                spec_sha256: m.spec.sha256.clone(),
                mode: ready.planned.mode.clone(),
                command: ready.planned.argv.clone(),
                cwd: ready.planned.cwd.clone(),
                started_at: instant(started),
                finished_at: instant(finished),
                duration_seconds: duration,
                started: command_started,
                exit_code,
                timed_out,
                stdout: file(&record_dir.join("stdout.log"))?,
                stderr: file(&record_dir.join("stderr.log"))?,
                candidate_manifest: export_ref,
                source_unchanged: integrity.is_empty(),
                environment_sha256: m.environment.sha256.clone(),
                test_plan_sha256: m.test_plan.sha256.clone(),
                artifacts,
                missing_artifacts: missing,
                producer_attempt_id: request.producer_attempt_id.clone(),
                runner: Runner {
                    tool: "hoh".to_owned(),
                    euid: i64::from(rustix::process::geteuid().as_raw()),
                    boot_id: std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                        .ok()
                        .map(|b| b.trim().to_owned()),
                },
            };
            let bytes = serde_json::to_vec_pretty(&record).map_err(|e| io(e.to_string()))?;
            // The record's files kept as objects (decision 8).
            let keep = |p: &Path, kind: &str, name: &str| -> Result<ArtifactRow, CheckError> {
                let (sha256, bytes) =
                    hoh_core::objects::put_file_checked(&project, p, min_free, avail)
                        .map_err(|e| io(e.to_string()))?;
                Ok(ArtifactRow {
                    path: hoh_core::objects::relative_path(&sha256),
                    text_kind: sha256.text_classification().map(Into::into),
                    sha256,
                    bytes,
                    mime: "application/octet-stream".to_owned(),
                    kind: kind.to_owned(),
                    name: name.to_owned(),
                })
            };
            let mut objects = vec![
                keep(&record_dir.join("stdout.log"), "stdout", "stdout.log")?,
                keep(&record_dir.join("stderr.log"), "stderr", "stderr.log")?,
            ];
            for a in &record.artifacts {
                objects.push(keep(&project.join(&a.path), "artifact", &a.name)?);
            }
            let record_sha = hoh_core::objects::put_checked(&project, &bytes, min_free, avail)
                .map_err(|e| io(e.to_string()))?;
            let record_object = ArtifactRow {
                path: hoh_core::objects::relative_path(&record_sha),
                text_kind: record_sha.text_classification().map(Into::into),
                sha256: record_sha,
                bytes: bytes.len() as u64,
                mime: "application/octet-stream".to_owned(),
                kind: "execution".to_owned(),
                name: "execution.json".to_owned(),
            };
            Ok(Facts {
                record,
                record_object,
                objects,
                tree_before,
                tree_after,
                integrity,
                clock: serde_json::json!({
                    "wall_finished_at": hoh_core::time::rfc3339_millis_utc(wall_finished),
                    "monotonic_seconds": duration,
                }),
            })
        })
        .await
        .map_err(blocking)??
    };
    // Still under the record's lock, taken before the command (M2T10R-150, -350): the pending facts first, then the
    // record file, then the judgement on the files as they are and the commit; from the pending facts on, a crash or a
    // failed commit is finished by the candidate's next run (M2T10R-05).
    let (recording, ran) = {
        let reader = handle.reader().map_err(CheckError::Store)?;
        let (project, state, ready, record_dir) = (
            project.clone(),
            state.clone(),
            ready.clone(),
            record_dir.clone(),
        );
        crate::host::begun::spawn_blocking(move || -> Result<_, CheckError> {
            let text =
                serde_json::to_vec_pretty(&facts).map_err(|e| CheckError::Io(e.to_string()))?;
            write_new(&pending_path(&state, &facts.record.record_id), &text)?;
            let bytes = serde_json::to_vec_pretty(&facts.record)
                .map_err(|e| CheckError::Io(e.to_string()))?;
            write_new(&record_dir.join("execution.json"), &bytes)?;
            let (recording, ran) = judge(
                &reader,
                &Judged {
                    project: &project,
                    state: &state,
                    sealed: &ready.sealed,
                    run_id: &ready.run_id,
                    record_dir: &record_dir,
                    source: RecordingSource::Run,
                    read_as: None,
                },
                &facts,
            )?;
            Ok((recording, ran))
        })
        .await
        .map_err(blocking)??
    };
    handle
        .record_evidence(recording)
        .await
        .map_err(CheckError::Store)?;
    settle(&state, &record_id, lock);
    Ok(ran)
}

/// A verifier attempt's run directory found changed (docs/adr/ADR-028.md decision 8): what its attempt-level record
/// says.
#[derive(Debug, Clone, PartialEq)]
pub struct AttemptChange {
    pub candidate_id: String,
    pub attempt_id: String,
    /// The role's planned check: `independent-qa` or `independent-review`.
    pub check_id: String,
    pub tree_before: Value,
    pub tree_after: Value,
    pub reasons: Vec<String>,
}

/// The command an attempt-level record names: a marker that never runs and is no `hoh` subcommand (M2T16D-162).
pub const ATTEMPT_MARKER: &str = hoh_core::verification::ATTEMPT_MARKER;

/// Record `change` (docs/adr/ADR-028.md decision 8): an execution record of a fixed shape under
/// `.hoh/evidence/<candidate>/<check>/<record>/` (the marker command, exit 1, `source_unchanged` false, empty stdout
/// and stderr, no artifacts, the attempt as its producer), through the same pending facts, judgement and commit as a
/// check's record, so principle one vetoes it (COMMAND_MISMATCH or CHECK_NOT_PLANNED, SOURCE_CHANGED) and the evidence's
/// transaction makes the candidate INVALID with `integrity_violation`; a crash before the commit is recorded by the
/// candidate's next reconciliation. `state` is the project's `.hoh/`.
pub async fn record_attempt_change(
    store: &hoh_core::persistence::Store,
    state: &Path,
    change: &AttemptChange,
) -> Result<Ran, CheckError> {
    let blocking = |e: tokio::task::JoinError| CheckError::Io(format!("the record stopped: {e}"));
    let handle = store.evidence_handle();
    let (min_free, avail) = (handle.min_free_bytes(), handle.public_available_bytes());
    // What a pending record of this candidate left is recorded first, as a check's run does (M2T10R-05).
    reconcile(&handle, state, &change.candidate_id).await?;
    let reader = handle.reader().map_err(CheckError::Store)?;
    let (held, change) = (state.to_owned(), change.clone());
    let (recording, ran, record_id, lock) = crate::host::begun::spawn_blocking(move || -> Result<_, CheckError> {
        let state = held;
        let io = |e: String| CheckError::Io(e);
        let project = state
            .parent()
            .ok_or_else(|| io(format!("{} has no parent", state.display())))?
            .to_owned();
        let id = &change.candidate_id;
        let row = reader
            .candidate(id)
            .map_err(CheckError::Store)?
            .ok_or_else(|| io(format!("candidate {id} is not frozen in this project")))?;
        let export_sha = row.source_path.rsplit('/').next().unwrap_or_default().to_owned();
        let sealed = hoh_core::objects::get(&project, &export_sha)
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string()))
            .and_then(|value| Sealed::from_value(&value))
            .map_err(io)?;
        let plan: Value = hoh_core::objects::get(&project, &sealed.manifest.test_plan.sha256)
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
            .map_err(io)?;
        let record_id = new_record_id();
        let record_dir = state.join("evidence").join(id).join(&change.check_id).join(&record_id);
        std::fs::create_dir_all(record_dir.join("artifacts"))
            .map_err(|e| io(format!("{}: {e}", record_dir.display())))?;
        let lock = lock_record(&state, &record_id, true)?
            .ok_or_else(|| io("the record's lock was not granted".to_owned()))?;
        let (stdout, stderr) = (record_dir.join("stdout.log"), record_dir.join("stderr.log"));
        write_new(&stdout, b"")?;
        write_new(&stderr, b"")?;
        let file = |p: &Path| -> Result<FileRef, CheckError> {
            Ok(FileRef {
                path: relative_to(&project, p),
                sha256: hoh_core::objects::hash_file(p).map_err(io)?.0,
            })
        };
        let keep = |p: &Path, kind: &str, name: &str| -> Result<ArtifactRow, CheckError> {
            let (sha256, bytes) =
                hoh_core::objects::put_file_checked(&project, p, min_free, avail)
                    .map_err(|e| io(e.to_string()))?;
            Ok(ArtifactRow {
                path: hoh_core::objects::relative_path(&sha256),
                text_kind: sha256.text_classification().map(Into::into),
                sha256,
                bytes,
                mime: "application/octet-stream".to_owned(),
                kind: kind.to_owned(),
                name: name.to_owned(),
            })
        };
        let now = std::time::SystemTime::now();
        let m = &sealed.manifest;
        let record = Record {
            schema_version: "1.1".to_owned(),
            record_type: "command_execution".to_owned(),
            record_id: record_id.clone(),
            check_id: change.check_id.clone(),
            candidate_id: sealed.candidate_id.clone(),
            spec_sha256: m.spec.sha256.clone(),
            mode: plan["checks"][&change.check_id]["mode"]
                .as_str()
                .unwrap_or("product")
                .to_owned(),
            command: vec![ATTEMPT_MARKER.to_owned(), change.attempt_id.clone()],
            cwd: ".".to_owned(),
            started_at: hoh_core::time::rfc3339_millis_utc(now),
            finished_at: hoh_core::time::rfc3339_millis_utc(now),
            duration_seconds: 0.0,
            // No check command ran: this synthetic integrity veto is not a test failure (CR-038).
            started: false,
            exit_code: 127,
            timed_out: false,
            stdout: file(&stdout)?,
            stderr: file(&stderr)?,
            candidate_manifest: file(&project.join(&row.source_path))?,
            source_unchanged: false,
            environment_sha256: m.environment.sha256.clone(),
            test_plan_sha256: m.test_plan.sha256.clone(),
            artifacts: Vec::new(),
            missing_artifacts: Vec::new(),
            producer_attempt_id: change.attempt_id.clone(),
            runner: Runner {
                tool: "hoh".to_owned(),
                euid: i64::from(rustix::process::geteuid().as_raw()),
                boot_id: std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                    .ok()
                    .map(|b| b.trim().to_owned()),
            },
        };
        let bytes = serde_json::to_vec_pretty(&record).map_err(|e| io(e.to_string()))?;
        let record_sha = hoh_core::objects::put_checked(&project, &bytes, min_free, avail)
            .map_err(|e| io(e.to_string()))?;
        let facts = Facts {
            record_object: ArtifactRow {
                path: hoh_core::objects::relative_path(&record_sha),
                text_kind: record_sha.text_classification().map(Into::into),
                sha256: record_sha,
                bytes: bytes.len() as u64,
                mime: "application/octet-stream".to_owned(),
                kind: "execution".to_owned(),
                name: "execution.json".to_owned(),
            },
            objects: vec![
                keep(&stdout, "stdout", "stdout.log")?,
                keep(&stderr, "stderr", "stderr.log")?,
            ],
            tree_before: change.tree_before.clone(),
            tree_after: change.tree_after.clone(),
            integrity: change.reasons.clone(),
            clock: serde_json::json!({"wall_finished_at": hoh_core::time::rfc3339_millis_utc(now),
                "monotonic_seconds": 0.0}),
            record,
        };
        // As a check's finish does, under the record's lock: the pending facts, the record file, the judgement.
        let text = serde_json::to_vec_pretty(&facts).map_err(|e| io(e.to_string()))?;
        write_new(&pending_path(&state, &record_id), &text)?;
        write_new(&record_dir.join("execution.json"), &bytes)?;
        let (recording, ran) = judge(
            &reader,
            &Judged {
                project: &project,
                state: &state,
                sealed: &sealed,
                run_id: &row.run_id,
                record_dir: &record_dir,
                source: RecordingSource::Run,
                read_as: None,
            },
            &facts,
        )?;
        Ok((recording, ran, record_id, lock))
    })
    .await
    .map_err(blocking)??;
    handle
        .record_evidence(recording)
        .await
        .map_err(CheckError::Store)?;
    settle(state, &record_id, lock);
    Ok(ran)
}

/// After record `record_id`'s commit: its pending facts and lock file are no longer kept (M2T10R-554). Safe for a
/// reconciliation meanwhile, which passes over a recorded record before reading and again after locking.
fn settle(state: &Path, record_id: &str, lock: RecordLock) {
    let _ = std::fs::remove_file(pending_path(state, record_id));
    let _ = std::fs::remove_file(lock_path(state, record_id));
    drop(lock);
}

/// Where record `record_id`'s pending facts are kept until its evidence is committed (M2T10R-05, -103):
/// `.hoh/pending/<record_id>.json`, HoH's own state outside the record directory the command writes (M2T10R-450); one
/// the command wrote there for its own record is removed as a change (M2T10R-552), and the file goes after the commit
/// (M2T10R-554).
/// The candidates with check records still to be recorded (`.hoh/pending/` under `state`): a verification round waits
/// for them before it closes (docs/adr/ADR-028.md decision 11, M2T16D-601). A pending file that cannot be read names
/// no candidate here; its candidate's reconciliation reports it. Blocking.
pub fn pending_candidates(state: &Path) -> std::collections::BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(state.join("pending")) else {
        return Default::default();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
        .filter_map(|e| hoh_core::objects::read_regular(&e.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter_map(|facts| facts["record"]["candidate_id"].as_str().map(str::to_owned))
        .collect()
}

fn pending_path(state: &Path, record_id: &str) -> std::path::PathBuf {
    state.join("pending").join(format!("{record_id}.json"))
}

/// Remove `p`, whatever it is: a file, a link (never followed), or a directory tree the command may have closed, which
/// is opened up for its owner first (M2T10R-550). Nothing there is nothing to do.
fn remove_tree(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fn open_up(p: &Path) {
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700));
            for entry in std::fs::read_dir(p).into_iter().flatten().flatten() {
                open_up(&entry.path());
            }
        }
    }
    match std::fs::symlink_metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(at(p, e)),
        Ok(m) if m.is_dir() => {
            open_up(p);
            std::fs::remove_dir_all(p).map_err(|e| at(p, e))
        }
        Ok(_) => std::fs::remove_file(p).map_err(|e| at(p, e)),
    }
}

/// A file's or directory's identity: its device and inode.
fn identity(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::symlink_metadata(p)
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

/// What HoH made for a run before its command could touch it: the record directory and the output copies, by identity.
struct Owned {
    dir: Option<(u64, u64)>,
    stdout: Option<(u64, u64)>,
    stderr: Option<(u64, u64)>,
}

/// Take the record directory `dir` back from the command after it ended (M2T10R-450, -500, -501): the directory HoH
/// made, with its owner's access, holding `artifacts/` (the command's own to rebuild), the `stdout.log` and `stderr.log`
/// HoH made, readable, and no `execution.json` but the one the finishing task writes. Whatever the command removed,
/// replaced (also by another of the same kind), locked away or wrote at these names is put right and named as a
/// change. What the command writes into HoH's files in place counts as its output, as it does for run_check.
fn reclaim(dir: &Path, owned: &Owned) -> Result<Vec<String>, String> {
    use std::os::unix::fs::PermissionsExt as _;
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let mut changes = Vec::new();
    let remove = remove_tree;
    // Its owner's access back where the command took it, as a change.
    let grant =
        |p: &Path, needed: u32, what: &str, changes: &mut Vec<String>| -> Result<(), String> {
            let mode = std::fs::symlink_metadata(p)
                .map_err(|e| at(p, e))?
                .permissions()
                .mode();
            if mode & needed != needed {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode | needed))
                    .map_err(|e| at(p, e))?;
                changes.push(format!("the command changed the permissions of {what}"));
            }
            Ok(())
        };
    let is_dir = std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    if is_dir && identity(dir) == owned.dir {
        grant(dir, 0o700, "its record directory", &mut changes)?;
    } else {
        remove(dir)?;
        std::fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
        changes.push("the command removed or replaced its record directory".to_owned());
    }
    let artifacts = dir.join("artifacts");
    match std::fs::symlink_metadata(&artifacts) {
        Ok(m) if m.is_dir() => grant(&artifacts, 0o700, "its artifacts directory", &mut changes)?,
        Ok(_) => {
            remove(&artifacts)?;
            changes.push("the command replaced its artifacts directory".to_owned());
        }
        Err(_) => {}
    }
    std::fs::create_dir_all(&artifacts).map_err(|e| at(&artifacts, e))?;
    for (name, made) in [("stdout.log", owned.stdout), ("stderr.log", owned.stderr)] {
        let p = dir.join(name);
        let file = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file());
        if file && identity(&p) == made {
            grant(&p, 0o600, name, &mut changes)?;
        } else {
            remove(&p)?;
            std::fs::write(&p, b"").map_err(|e| at(&p, e))?;
            changes.push(format!(
                "the command removed or replaced {name} in its record directory"
            ));
        }
    }
    let record = dir.join("execution.json");
    if std::fs::symlink_metadata(&record).is_ok() {
        remove(&record)?;
        changes.push("the command wrote execution.json in its record directory".to_owned());
    }
    Ok(changes)
}

/// What a [`CheckError`] says.
pub(crate) fn described(e: &CheckError) -> String {
    match e {
        CheckError::Refused(reasons) => reasons.join("; "),
        CheckError::Store(e) => e.to_string(),
        CheckError::Io(why) | CheckError::Damaged(why) => why.clone(),
    }
}

/// `bytes` as the new file `path`, whole or not at all: written to a staged name and synced, then linked (never over an
/// existing file, the evidence is append-only), the directory synced (M2T10R-56).
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), CheckError> {
    use std::io::Write as _;
    let at = |e: std::io::Error| CheckError::Io(format!("{}: {e}", path.display()));
    let dir = path
        .parent()
        .ok_or_else(|| CheckError::Io(format!("{} has no parent", path.display())))?;
    std::fs::create_dir_all(dir).map_err(at)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A staged copy of this writer's own, named at random: two writers of one record, in any process or host, never
    // share one, and a writer removes only the copy it made (M2T10R-100, -253).
    let mut random = [0u8; 16];
    rustix::rand::getrandom(&mut random, rustix::rand::GetRandomFlags::empty())
        .map_err(|e| at(e.into()))?;
    let tag: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let staged = dir.join(format!(".{name}.{tag}.staged"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(at)?;
    let written = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        match std::fs::hard_link(&staged, path) {
            Ok(()) => std::fs::File::open(dir)?.sync_all(),
            // Already published: the same bytes are no error, others are.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if hoh_core::objects::read_regular(path).map_err(std::io::Error::other)? == bytes {
                    Ok(())
                } else {
                    Err(std::io::Error::other("it exists with other bytes"))
                }
            }
            Err(e) => Err(e),
        }
    })();
    let _ = std::fs::remove_file(&staged);
    written.map_err(at)
}

/// Where a record is judged: the project, its state, the candidate and its run, the record's directory. No checkout: a
/// judgement reads only bytes bound to the candidate and the record's own files (M2T10R-200, -250).
struct Judged<'a> {
    project: &'a Path,
    state: &'a Path,
    sealed: &'a Sealed,
    run_id: &'a str,
    record_dir: &'a Path,
    /// The check's own run, or a recovery of its pending record (docs/adr/ADR-031.md correction D's write intents).
    source: RecordingSource,
    /// The record as its pending facts hold it, when they were read with a field filled in ([`Evidence::read_as`]).
    read_as: Option<Value>,
}

/// The judgement of a run's facts on its files as they are now (principle one; decisions 8 and 9): its observations
/// read now, its validity, outcome and acceptance rows. The finishing task and the reconciliation both make it, so a
/// record is never recorded with a judgement older than its files (M2T10R-103).
fn judge(reader: &Reader, at: &Judged<'_>, facts: &Facts) -> Result<(Recording, Ran), CheckError> {
    let (project, sealed) = (at.project, at.sealed);
    let record = &facts.record;
    // Observations (decision 8): the result lines; without any, the declared artifacts found with the record's own
    // conclusion. As bytes, line by line, as the gate and the replica read them: a line that is not JSON (not UTF-8,
    // say) stays a line, and is not a result line (rule 1).
    let mut observations = Vec::new();
    if let Some(results) = record
        .artifacts
        .iter()
        .find(|a| a.name == "test-results.jsonl")
    {
        let bytes =
            hoh_core::objects::read_regular(&project.join(&results.path)).unwrap_or_default();
        let blank = |l: &[u8]| l.iter().all(|b| b" \t\n\r\x0b\x0c".contains(b));
        for line in bytes.split(|b| *b == b'\n').filter(|l| !blank(l)) {
            observations.push(
                serde_json::from_slice(line)
                    .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(line).into_owned())),
            );
        }
    }
    if observations.is_empty() {
        observations = hoh_core::verification::fallback(record);
    }
    let e = &Evidence {
        record: record.clone(),
        git_tree: facts.tree_after["head_tree"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        record_dir: relative_to(project, at.record_dir),
        observations,
        read_as: at.read_as.clone(),
    };
    let m = &sealed.manifest;
    let plan: Value = hoh_core::objects::get(project, &m.test_plan.sha256)
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(CheckError::Io)?;
    // The release policy the candidate tracks, as frozen: an object by its digest, never a checkout; one that cannot be
    // read is an error, never no policy (M2T10R-200, -250).
    let policy = match m
        .source_files
        .iter()
        .find(|f| f.path == crate::verify::freeze::RELEASE_POLICY)
    {
        None => None,
        Some(f) => Some(
            hoh_core::objects::get(project, &f.sha256)
                .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
                .map_err(|e| {
                    CheckError::Io(format!(
                        "the candidate's release policy cannot be read as frozen: {e}"
                    ))
                })?,
        ),
    };
    let world = World {
        reader,
        project,
        evidence: &at.state.join("evidence"),
        plan: &plan,
        policy,
    };
    let verdict = valid(e, sealed, &m.spec.sha256, &world);
    let outcome = outcome(e, &verdict, &world);
    let reasons: Vec<&'static str> = verdict
        .as_ref()
        .err()
        .map(|i| i.codes())
        .unwrap_or_default();
    let check_degradable = matches!(
        hoh_core::verification::Lookup::policy(&world, &e.record.check_id),
        hoh_core::verification::PolicyCheck::Check(ref p) if p.degradable
    );
    // The rows need the run's spec to be the candidate's; each AC's TEST is the one the frozen spec declares.
    let mut rows_out = Vec::new();
    if let Some(acceptance) = reader
        .run_acceptance(at.run_id)
        .map_err(CheckError::Store)?
        && acceptance.spec_sha256 == m.spec.sha256
    {
        let spec: Value = hoh_core::objects::get(project, &m.spec.sha256)
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
            .map_err(CheckError::Io)?;
        let declared: std::collections::BTreeMap<String, String> = spec["requirements"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| r["acceptance"].as_array().into_iter().flatten())
            .filter_map(|a| {
                Some((
                    a["id"].as_str()?.to_owned(),
                    a["test_id"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let acs: Vec<AcSpec> = acceptance
            .criteria
            .iter()
            .filter_map(|(ac, check, degradable)| {
                Some(AcSpec {
                    ac_id: ac.clone(),
                    test_id: declared.get(ac)?.clone(),
                    check_id: check.clone(),
                    degradable: *degradable,
                })
            })
            .collect();
        for row in rows(e, &outcome, &acs, check_degradable) {
            let test = acs
                .iter()
                .find(|a| a.ac_id == row.ac_id)
                .map(|a| a.test_id.clone())
                .unwrap_or_default();
            rows_out.push(AcceptanceRow {
                ac_id: row.ac_id,
                spec_id: acceptance.spec_id.clone(),
                status: row.status.code(),
                failing: row.failing,
                reason: if reasons.is_empty() {
                    format!("{test} in check {}", e.record.check_id)
                } else {
                    format!(
                        "{test} in check {}: {}",
                        e.record.check_id,
                        reasons.join(", ")
                    )
                },
            });
        }
    }
    let ran = Ran {
        record_id: e.record.record_id.clone(),
        record_dir: at.record_dir.to_owned(),
        outcome,
        reasons: reasons.clone(),
    };
    Ok((
        Recording {
            record: e.record.clone(),
            record_object: facts.record_object.clone(),
            objects: facts.objects.clone(),
            outcome,
            reasons,
            tree_before: facts.tree_before.clone(),
            tree_after: facts.tree_after.clone(),
            clock: facts.clock.clone(),
            observations: e.observations.clone(),
            rows: rows_out,
            integrity: facts.integrity.clone(),
            source: at.source,
        },
        ran,
    ))
}

/// Where record `record_id`'s lock file is: `.hoh/locks/<record_id>.lock`.
fn lock_path(state: &Path, record_id: &str) -> std::path::PathBuf {
    state.join("locks").join(format!("{record_id}.lock"))
}

/// A record's lock ([`lock_record`]), let go explicitly when dropped: the lock belongs to the open file description,
/// which a child another thread forked holds a copy of until it execs, so closing this descriptor alone could leave
/// the record locked meanwhile and a reconciliation would pass over it (docs/adr/ADR-022.md decision 10, convention
/// v2; as `host::DirLock`).
#[derive(Debug)]
struct RecordLock(std::fs::File);

impl Drop for RecordLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.0, rustix::fs::FlockOperation::Unlock);
    }
}

/// The lock of record `record_id`, `.hoh/locks/<record_id>.lock`: its run holds it from before its command to its
/// commit, so a reconciliation never takes a record a live run is still recording (M2T10R-150, -350, -400); the lock
/// goes with its holder, also when the process dies. Without `wait`, `None` when another holds it.
fn lock_record(
    state: &Path,
    record_id: &str,
    wait: bool,
) -> Result<Option<RecordLock>, CheckError> {
    use rustix::fs::{FlockOperation, Mode, OFlags};
    // HoH's own state, outside the record directory the command writes beside: a command clearing what lies by its
    // artifacts cannot remove it (M2T10R-400).
    let locks = state.join("locks");
    std::fs::create_dir_all(&locks)
        .map_err(|e| CheckError::Io(format!("{}: {e}", locks.display())))?;
    let path = lock_path(state, record_id);
    let at = |e: std::io::Error| CheckError::Io(format!("{}: {e}", path.display()));
    // Opened without blocking and kept only as a regular file, before any lock is asked for (M2T10R-301).
    let fd = rustix::fs::open(
        &path,
        OFlags::CREATE
            | OFlags::WRONLY
            | OFlags::APPEND
            | OFlags::NONBLOCK
            | OFlags::NOFOLLOW
            | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )
    .map_err(|e| at(e.into()))?;
    let file = std::fs::File::from(fd);
    if !file.metadata().map_err(at)?.file_type().is_file() {
        return Err(CheckError::Io(format!(
            "{}: not a regular file",
            path.display()
        )));
    }
    let operation = if wait {
        FlockOperation::LockExclusive
    } else {
        FlockOperation::NonBlockingLockExclusive
    };
    match rustix::fs::flock(&file, operation) {
        Ok(()) => Ok(Some(RecordLock(file))),
        Err(e) if !wait && e == rustix::io::Errno::WOULDBLOCK => Ok(None),
        Err(e) => Err(at(e.into())),
    }
}

/// The directories in `dir`, sorted; none when `dir` does not exist, any other failure an error (M2T10R-102).
fn subdirectories(dir: &Path) -> Result<Vec<std::path::PathBuf>, CheckError> {
    let at = |e: std::io::Error| CheckError::Io(format!("{}: {e}", dir.display()));
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(at(e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(at)?;
        if entry.file_type().map_err(at)?.is_dir() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// Record the evidence of each record of candidate `candidate_id` whose pending facts were never committed (a crash or
/// a failed commit; docs/adr/ADR-027.md decision 8, recovery protocol), judged on its files as they are now. A record
/// whose evidence is recorded is passed over without reading its files (M2T10R-151); one whose lock another holds (a
/// live run, another reconciliation) is left to it (M2T10R-150); a pending file or directory that cannot be read is an
/// error, so the candidate's next run waits rather than take its place in the history (M2T10R-102, -203). The record
/// file a crash left unwritten is written from the record object's bytes, and every object the evidence names is put
/// back when its bytes are still to be had; one that cannot be is left out only from a record judged INVALID
/// (M2T10R-202). It reads no checkout (M2T10R-250). The work is a task of its own that keeps each record's lock until
/// that record's transaction has ended: a caller that stops waiting cancels nothing (M2T10R-201). A check's run does
/// this for its candidate after its pre-check and before its command (M2T10R-352); M2-T16 does it for each candidate
/// when the host starts. Returns how many it recorded.
pub async fn reconcile(
    handle: &EvidenceHandle,
    state: &Path,
    candidate_id: &str,
) -> Result<usize, CheckError> {
    reconcile_with(handle, state, candidate_id, None).await
}

/// [`reconcile`], calling `before` in its own task before it reads the records (a test's hold, [`Launch::reconciling`]).
async fn reconcile_with(
    handle: &EvidenceHandle,
    state: &Path,
    candidate_id: &str,
    before: Option<Box<dyn FnOnce() + Send>>,
) -> Result<usize, CheckError> {
    let (h, state, candidate_id) = (handle.clone(), state.to_owned(), candidate_id.to_owned());
    // A task that finishes what it records once its caller has gone (M2T10R-201): counted, never aborted at the host's
    // stop (docs/adr/ADR-031.md, implementation review round 4, correction 3).
    crate::host::begun::spawn_finishing(async move {
        if let Some(before) = before {
            crate::host::begun::spawn_blocking(before)
                .await
                .map_err(|e| CheckError::Io(format!("the reconciliation stopped: {e}")))?;
        }
        let reader = h.reader().map_err(CheckError::Store)?;
        let (min_free, avail) = (h.min_free_bytes(), h.public_available_bytes());
        let settled = state.clone();
        let found = crate::host::begun::spawn_blocking(move || {
            pending(&reader, &state, &candidate_id, min_free, avail)
        })
        .await
        .map_err(|e| CheckError::Io(format!("the reconciliation stopped: {e}")))??;
        let recorded = found.len();
        for (lock, recording) in found {
            let record_id = recording.record.record_id.clone();
            h.record_evidence(recording)
                .await
                .map_err(CheckError::Store)?;
            settle(&settled, &record_id, lock);
        }
        Ok(recorded)
    })
    .await
    .map_err(|e| CheckError::Io(format!("the reconciliation stopped: {e}")))?
}

/// The uncommitted records of candidate `candidate_id`, each locked and judged, ready to commit (see [`reconcile`]).
fn pending(
    reader: &Reader,
    state: &Path,
    candidate_id: &str,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<Vec<(RecordLock, Recording)>, CheckError> {
    let project = state
        .parent()
        .ok_or_else(|| CheckError::Io(format!("{} has no parent", state.display())))?;
    let mut candidate = None;
    let mut found = Vec::new();
    for check in subdirectories(&state.join("evidence").join(candidate_id))? {
        for record_dir in subdirectories(&check)? {
            let record_id = record_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let recorded = || {
                reader
                    .evidence_outcome(&record_id)
                    .map(|o| o.is_some())
                    .map_err(CheckError::Store)
            };
            if recorded()? {
                // What a crash between a commit and its settling left is swept, without reading it (M2T10R-652).
                let _ = std::fs::remove_file(pending_path(state, &record_id));
                let _ = std::fs::remove_file(lock_path(state, &record_id));
                continue;
            }
            let file = pending_path(state, &record_id);
            let unreadable = |e: String| CheckError::Io(format!("{}: {e}", file.display()));
            match std::fs::symlink_metadata(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(unreadable(e.to_string())),
                Ok(_) => {}
            }
            let Some(lock) = lock_record(state, &record_id, false)? else {
                continue;
            };
            if recorded()? {
                // Committed and settled meanwhile: the lock file this opening made again goes too (M2T10R-601).
                settle(state, &record_id, lock);
                continue;
            }
            let text = hoh_core::objects::read_regular(&file).map_err(unreadable)?;
            let damaged = |e: String| CheckError::Damaged(format!("{}: {e}", file.display()));
            let mut facts: Value =
                serde_json::from_slice(&text).map_err(|e| damaged(e.to_string()))?;
            // Pending facts an older writer left have no `started` (CR-038 decision 1, M3LS-02): read as a command that
            // started, never as one that did not, and judged as written, so RECORD_INVALID rather than never recorded.
            let read_as = match facts.get_mut("record").and_then(Value::as_object_mut) {
                Some(record) if !record.contains_key("started") => {
                    let written = Value::Object(record.clone());
                    record.insert("started".to_owned(), Value::Bool(true));
                    Some(written)
                }
                _ => None,
            };
            let mut facts: Facts =
                serde_json::from_value(facts).map_err(|e| damaged(e.to_string()))?;
            // Bound to its record directory by candidate and check as well as by record id (M2T10R-551).
            let check_id = check
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let r = &facts.record;
            if (
                r.record_id.as_str(),
                r.candidate_id.as_str(),
                r.check_id.as_str(),
            ) != (record_id.as_str(), candidate_id, check_id.as_str())
            {
                return Err(damaged(format!(
                    "it holds record {} of candidate {} and check {}, not the record directory's {record_id} of \
                     {candidate_id} and {check_id}",
                    r.record_id, r.candidate_id, r.check_id
                )));
            }
            let lost = restore(
                project,
                &record_dir,
                &mut facts,
                min_free_bytes,
                available_override,
            )?;
            if candidate.is_none() {
                let row = reader
                    .candidate(candidate_id)
                    .map_err(CheckError::Store)?
                    .ok_or_else(|| {
                        CheckError::Io(format!("candidate {candidate_id} is not frozen here"))
                    })?;
                let export = row.source_path.rsplit('/').next().unwrap_or_default();
                let sealed = hoh_core::objects::get(project, export)
                    .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
                    .and_then(|v| Sealed::from_value(&v))
                    .map_err(CheckError::Io)?;
                candidate = Some((sealed, row.run_id));
            }
            let Some((sealed, run_id)) = candidate.as_ref() else {
                continue;
            };
            let (recording, _) = judge(
                reader,
                &Judged {
                    project,
                    state,
                    sealed,
                    run_id,
                    record_dir: &record_dir,
                    source: RecordingSource::Recovery,
                    read_as,
                },
                &facts,
            )?;
            if !lost.is_empty()
                && recording.outcome.status != hoh_core::verification::Status::Invalid
            {
                return Err(damaged(format!(
                    "objects {} are lost, yet the record still holds",
                    lost.join(", ")
                )));
            }
            found.push((lock, recording));
        }
    }
    Ok(found)
}

/// Put back what a record's evidence names and a crash or a loss took (M2T10R-202): the record file from the record
/// object's bytes (or the record itself, if they hash to it), every object from the record file it was kept of while
/// that still matches its digest. An object that cannot be put back is left out of `facts` and named in the result.
fn restore(
    project: &Path,
    record_dir: &Path,
    facts: &mut Facts,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<Vec<String>, CheckError> {
    let io = CheckError::Io;
    let sha = facts.record_object.sha256.to_string();
    let record_bytes = hoh_core::objects::get(project, &sha)
        .or_else(|_| serde_json::to_vec_pretty(&facts.record).map_err(|e| e.to_string()))
        .map_err(io)?;
    let reserved =
        hoh_core::objects::put_checked(project, &record_bytes, min_free_bytes, available_override)
            .map_err(|e| io(e.to_string()))?;
    if reserved != sha {
        return Err(CheckError::Damaged(format!(
            "{}: the record object {sha} is lost and the record does not give its bytes",
            record_dir.display()
        )));
    }
    facts.record_object.text_kind = reserved.text_classification().map(Into::into);
    facts.record_object.sha256 = reserved;
    // Written where a crash left none; one there must be those bytes, as a regular file, or the record is not the
    // one its evidence would name and the reconciliation refuses it (M2T10R-300).
    let execution = record_dir.join("execution.json");
    match std::fs::symlink_metadata(&execution) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => write_new(&execution, &record_bytes)?,
        _ => {
            let published = hoh_core::objects::read_regular(&execution).map_err(io)?;
            if published != record_bytes {
                return Err(CheckError::Damaged(format!(
                    "{}: the record file is not the record {sha} its evidence names",
                    execution.display()
                )));
            }
        }
    }
    let record = &facts.record;
    let source = |o: &ArtifactRow| -> Option<std::path::PathBuf> {
        match o.kind.as_str() {
            "stdout" => Some(record_dir.join("stdout.log")),
            "stderr" => Some(record_dir.join("stderr.log")),
            "artifact" => record
                .artifacts
                .iter()
                .find(|a| a.name == o.name)
                .map(|a| project.join(&a.path)),
            _ => None,
        }
    };
    let mut lost = Vec::new();
    let mut kept = Vec::new();
    for o in &facts.objects {
        // Keep reuse protected while hashing the existing object and carry the verified put reservation into
        // Recording. A restored JSON digest alone is not a live publication guard.
        let hold = hoh_core::objects::pins::Pins::for_project(project)
            .map_err(|e| io(e.to_string()))?
            .pin(&o.sha256);
        let canonical = project.join(&o.path);
        let input = if hoh_core::objects::present(project, &o.sha256) {
            Some(canonical)
        } else {
            source(o)
        };
        let restored = input.and_then(|file| {
            if !hoh_core::objects::hash_file(&file).is_ok_and(|(sha, _)| sha == o.sha256) {
                return None;
            }
            hoh_core::objects::put_file_checked(project, &file, min_free_bytes, available_override)
                .ok()
                .filter(|(sha, bytes)| sha == &o.sha256 && *bytes == o.bytes)
        });
        drop(hold);
        if let Some((sha, _)) = restored {
            let mut row = o.clone();
            row.text_kind = sha.text_classification().map(Into::into);
            row.sha256 = sha;
            kept.push(row);
        } else {
            lost.push(o.name.clone());
        }
    }
    facts.objects = kept;
    Ok(lost)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoh_agents::process::{Cause, Termination};

    #[test]
    fn a_file_is_published_whole_once_and_again_only_as_the_same_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        // docs/adr/ADR-027.md decision 8, recovery protocol (M2T10R-100): writers of the same record at once each
        // stage their own copy; the file appears whole, the same bytes again are no error, other bytes are refused, and
        // no staged copy is left.
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("execution.json");
        let bytes = vec![b'x'; 1 << 20];
        std::thread::scope(|s| {
            let writers: Vec<_> = (0..8)
                .map(|_| s.spawn(|| write_new(&target, &bytes)))
                .collect();
            for w in writers {
                assert!(matches!(w.join(), Ok(Ok(()))));
            }
        });
        assert_eq!(std::fs::read(&target)?, bytes);
        assert!(write_new(&target, b"other").is_err());
        assert_eq!(std::fs::read(&target)?, bytes);
        let names: Vec<_> = std::fs::read_dir(dir.path())?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()?;
        assert_eq!(names, ["execution.json"]);
        Ok(())
    }

    #[test]
    fn a_records_lock_is_let_go_by_its_drop_whatever_copies_of_its_descriptor_live()
    -> Result<(), Box<dyn std::error::Error>> {
        // A child another thread forked holds a copy of each descriptor until it execs (docs/adr/ADR-022.md decision
        // 10, convention v2): a lock only closed stays held meanwhile, and a reconciliation then passes over its record
        // (seen under load: the reconciliation right after a failed commit recorded nothing). The copy kept here stands
        // in for such a child's.
        let state = tempfile::tempdir()?;
        let take = |wait| lock_record(state.path(), "r1", wait).map_err(|e| format!("{e:?}"));
        let lock = take(true)?.ok_or("not granted")?;
        let copy = lock.0.try_clone()?;
        assert!(take(false)?.is_none(), "held while its holder lives");
        drop(lock);
        assert!(take(false)?.is_some(), "let go by its holder's drop");
        drop(copy);
        Ok(())
    }

    #[test]
    fn a_cancelled_run_never_claims_success_and_a_late_one_is_timed_out() {
        // docs/adr/ADR-027.md decision 6 (M2T10D-700): the substrate's cause and termination are two dimensions.
        assert_eq!(
            recorded_exit(Some(Termination::Code(0)), Cause::Exited),
            (0, false)
        );
        assert_eq!(
            recorded_exit(Some(Termination::Code(101)), Cause::Exited),
            (101, false)
        );
        assert_eq!(
            recorded_exit(Some(Termination::Signal(15)), Cause::Exited),
            (-15, false)
        );
        // Cancelled, even when the child exits 0 on its SIGTERM: an interrupt.
        assert_eq!(
            recorded_exit(Some(Termination::Code(0)), Cause::Cancelled),
            (130, false)
        );
        assert_eq!(
            recorded_exit(Some(Termination::Signal(9)), Cause::Abandoned),
            (130, false)
        );
        assert_eq!(recorded_exit(None, Cause::Cancelled), (130, false));
        assert_eq!(
            recorded_exit(Some(Termination::Signal(15)), Cause::DeadlineExceeded),
            (-15, true)
        );
        assert_eq!(
            recorded_exit(Some(Termination::Code(0)), Cause::DeadlineExceeded),
            (0, true)
        );
    }
}

#[cfg(test)]
mod recovery_reservation_tests {
    use super::*;
    #[test]
    fn restored_pending_facts_reacquire_reservations_for_existing_and_recreated_objects()
    -> Result<(), Box<dyn std::error::Error>> {
        for remove_objects in [false, true] {
            let dir = tempfile::tempdir()?;
            let record_dir = dir.path().join("record");
            std::fs::create_dir(&record_dir)?;
            let stdout = record_dir.join("stdout.log");
            std::fs::write(&stdout, b"pending output")?;
            let (sha, bytes) = hoh_core::objects::put_file_checked(dir.path(), &stdout, 0, None)?;
            let file = FileRef {
                path: "record/stdout.log".into(),
                sha256: sha.to_string(),
            };
            let record = Record {
                schema_version: "1.1".into(),
                record_type: "command_execution".into(),
                record_id: "pending".into(),
                check_id: "fixture".into(),
                candidate_id: format!("CAND-{}", "a".repeat(64)),
                spec_sha256: "a".repeat(64),
                mode: "product".into(),
                command: vec!["fixture".into()],
                cwd: ".".into(),
                started_at: "2026-11-27T00:00:00Z".into(),
                finished_at: "2026-11-27T00:00:01Z".into(),
                duration_seconds: 1.0,
                started: true,
                exit_code: 0,
                timed_out: false,
                stdout: file.clone(),
                stderr: file.clone(),
                candidate_manifest: file,
                source_unchanged: true,
                environment_sha256: "b".repeat(64),
                test_plan_sha256: "c".repeat(64),
                artifacts: vec![],
                missing_artifacts: vec![],
                producer_attempt_id: "attempt".into(),
                runner: Runner {
                    tool: "hoh".into(),
                    euid: 1000,
                    boot_id: None,
                },
            };
            let record_bytes = serde_json::to_vec_pretty(&record)?;
            let record_sha = hoh_core::objects::put_checked(dir.path(), &record_bytes, 0, None)?;
            let facts = Facts {
                record,
                record_object: ArtifactRow {
                    path: hoh_core::objects::relative_path(&record_sha),
                    text_kind: record_sha.text_classification().map(Into::into),
                    sha256: record_sha,
                    bytes: record_bytes.len() as u64,
                    mime: "application/json".into(),
                    kind: "execution".into(),
                    name: "execution.json".into(),
                },
                objects: vec![ArtifactRow {
                    path: hoh_core::objects::relative_path(&sha),
                    text_kind: sha.text_classification().map(Into::into),
                    sha256: sha,
                    bytes,
                    mime: "text/plain".into(),
                    kind: "stdout".into(),
                    name: "stdout.log".into(),
                }],
                tree_before: Value::Null,
                tree_after: Value::Null,
                integrity: vec![],
                clock: Value::Null,
            };
            // A pre-field pending record uses serde, independently of ArtifactRow::from_json.
            let mut historical = serde_json::to_value(&facts)?;
            historical["record_object"]
                .as_object_mut()
                .ok_or("record object")?
                .remove("text_kind");
            historical["objects"][0]
                .as_object_mut()
                .ok_or("stdout object")?
                .remove("text_kind");
            let encoded = serde_json::to_vec(&historical)?;
            drop(facts);
            let mut facts: Facts = serde_json::from_slice(&encoded)?;
            if remove_objects {
                std::fs::remove_file(dir.path().join(&facts.record_object.path))?;
                std::fs::remove_file(dir.path().join(&facts.objects[0].path))?;
            }
            assert!(
                restore(dir.path(), &record_dir, &mut facts, 0, None)
                    .map_err(|e| format!("{e:?}"))?
                    .is_empty()
            );
            let pins = hoh_core::objects::pins::Pins::for_project(dir.path())?;
            assert_eq!(
                pins.count(&facts.record_object.sha256),
                1,
                "record publication reservation survives restore"
            );
            assert_eq!(
                pins.count(&facts.objects[0].sha256),
                1,
                "raw output reservation survives restore, including reuse"
            );
            assert_eq!(facts.objects[0].sha256.text_classification(), Some(true));
            assert_eq!(facts.record_object.json()["text_kind"], "text");
            assert_eq!(facts.objects[0].json()["text_kind"], "text");
        }
        Ok(())
    }
}

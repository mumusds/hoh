//! The Claude Code adapter (REQ-025, docs/13-adapters.md "Claude"): `claude -p --output-format stream-json --verbose`
//! with the prompt on stdin, one process per turn, resumed turns through `--resume <session_id>`. Flags come from the
//! probed `claude --help` text, never from assumptions: partial messages only when wanted and offered, the YOLO
//! profile only with `--dangerously-skip-permissions` (and never as root), and HoH Auto is never mapped to
//! `--permission-mode auto`. stdout and stderr are kept as separate raw files with their sha256; stderr is diagnostic
//! only. The attempt moves through the store (PREPARED -> STARTING -> RUNNING -> SETTLED/FAILED/CANCELLED) and the
//! session row records Claude's own session id.
//!
//! An attempt SETTLES only on a `result` frame with `subtype=success` and `is_error=false` and exit code 0, with its
//! prompt delivered whole and both raw logs complete; a stream that ends before its `result` frame is FAILED
//! (PROTOCOL_INCOMPLETE) even with exit code 0; any other result is FAILED with its subtype kept (also in the
//! `adapter.result` event; `native:<subtype>` when it names one of HoH's reason codes, `adapter::native_code`), or
//! BLOCKED_AUTH when an assistant frame carried Claude's `authentication_failed` error
//! (recorded case `unauthenticated`). A cancel requested before the end is recorded makes the attempt CANCELLED
//! whatever follows (Claude still prints `result(error_during_execution)` and exits 0 after SIGINT, CR-003): every end
//! is committed through the attempt's [`CancelLatch`], so a cancel accepted before that commit wins; a refused
//! frame (PROTOCOL_FRAME_TOO_LARGE) and the deadline (DEADLINE_EXCEEDED) stop the process and fail the turn whatever it
//! prints after. Stopping sends SIGINT, then SIGTERM and SIGKILL to the process group with graces between. Stdin,
//! stdout and the cancel are driven together, so a child that never reads its prompt cannot hold up a cancel.

pub use crate::adapter::{
    AdapterError, AttemptRef, Facts, GateCommand, Held, Observe, Recorded, Refused,
};
use crate::adapter::{
    Observer, Recorder, Replay, Replayed, Stop, Watch, finish, now, offers, sha256_file, step,
};
use crate::frame::{Frame, Skip};
use crate::known;
use crate::process::{Cause, Config, Escalation, Event, Process, Signal, Step, Termination};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::lifecycle::AttemptState;
use hoh_core::persistence::{AttemptFacts, CancelLatch, PersistError, Session, Store};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// The YOLO permission flag; offered by the probed help or the profile is refused.
pub const YOLO_FLAG: &str = "--dangerously-skip-permissions";
/// Live deltas; added only when wanted and offered.
pub const PARTIAL_FLAG: &str = "--include-partial-messages";

/// How to start one turn.
#[derive(Debug, Clone)]
pub struct Launch {
    pub program: PathBuf,
    /// The probed `claude --help` output.
    pub help: String,
    pub cwd: PathBuf,
    /// The launch profile (docs/adr/ADR-032.md decision 2); `Yolo` runs with the agent's own permission bypass.
    pub profile: crate::Profile,
    /// The caller wants live deltas.
    pub partial: bool,
    /// Claude's session id to continue.
    pub resume: Option<String>,
    /// The model to run (`--model`, which the help must offer); `None`: Claude's own default.
    pub model: Option<String>,
    /// Whether this process runs as root (Claude refuses the bypass as root).
    pub root: bool,
    /// What the probe found for this claude (its compat manifest entry); the session row records them, never more
    /// than this help offers (REQ-027).
    pub capabilities: crate::capabilities::Probed,
}

/// Why a turn was not started (`BLOCKED_CAPABILITY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked(pub String);

/// The command line of a turn and the capabilities its session has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argv {
    pub args: Vec<String>,
    /// The session row's capabilities: the probed ones this adapter implements, `partial_messages` and `resume` no
    /// more than the help offers (M1R-01).
    pub capabilities: Value,
}

/// Why this claude's help gives the adapter no way to run a turn at all, or `None`: every turn passes `-p`,
/// `--output-format stream-json` and `--verbose`, so each must be declared, `stream-json` among `--output-format`'s
/// own values. The probe applies the same rule, so doctor never calls a claude compatible that the adapter cannot
/// drive (M1R-03, M1T07R-14).
pub fn interface_missing(help: &str) -> Option<String> {
    if let Some(flag) = ["-p", "--verbose"].into_iter().find(|f| !offers(help, f)) {
        return Some(format!(
            "claude --help offers no {flag} (protocol incompatible)"
        ));
    }
    (!crate::adapter::option_text(help, "--output-format")
        .is_some_and(|t| crate::adapter::has_word(&t, "stream-json")))
    .then(|| {
        "claude --help offers no --output-format stream-json (protocol incompatible)".to_owned()
    })
}

/// The read tools of the read-only workspace profile (docs/adr/ADR-032.md decision 3).
pub const READ_TOOLS: &str = "Read,Grep,Glob";

/// The read-only workspace profile's options, in place of the YOLO flag (docs/adr/ADR-032.md decision 3): only the read
/// tools exist and are pre-approved, every other permission request is denied without a prompt, and only the MCP
/// servers `--mcp-config` names are used (none is named).
pub const READ_ONLY_ARGS: &[&str] = &[
    "--tools",
    READ_TOOLS,
    "--allowedTools",
    READ_TOOLS,
    "--permission-mode",
    "dontAsk",
    "--strict-mcp-config",
];

/// Why this claude's help gives no read-only workspace profile, or `None`: each of its options must be declared and
/// `dontAsk` listed among `--permission-mode`'s values (docs/adr/ADR-032.md decisions 3 and 4; the probe's rule).
pub fn read_only_missing(help: &str) -> Option<String> {
    if let Some(flag) = [
        "--tools",
        "--allowedTools",
        "--permission-mode",
        "--strict-mcp-config",
    ]
    .into_iter()
    .find(|flag| !offers(help, flag))
    {
        return Some(format!(
            "claude --help offers no {flag} for the read-only profile"
        ));
    }
    (!crate::adapter::option_text(help, "--permission-mode")
        .is_some_and(|t| crate::adapter::has_word(&t, "dontAsk")))
    .then(|| {
        "claude --help lists no dontAsk among --permission-mode's values for the read-only profile"
            .to_owned()
    })
}

/// The argv of a turn, or why it cannot start.
pub fn argv(launch: &Launch) -> Result<Argv, Blocked> {
    if let Some(why) = interface_missing(&launch.help) {
        return Err(Blocked(why));
    }
    let partial = offers(&launch.help, PARTIAL_FLAG);
    let resume = offers(&launch.help, "--resume");
    let mut args = vec!["-p", "--output-format", "stream-json", "--verbose"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if launch.partial && partial {
        args.push(PARTIAL_FLAG.to_owned());
    }
    let yolo_builds = offers(&launch.help, YOLO_FLAG) && !launch.root;
    let read_only_builds = read_only_missing(&launch.help).is_none();
    if launch.profile == crate::Profile::ReadOnly {
        // No fallback: without one of its options the turn does not start (ADR-032 decision 2). Not refused as root:
        // only the bypass is (REQ-025 failure mode 4).
        if let Some(why) = read_only_missing(&launch.help) {
            return Err(Blocked(why));
        }
        args.extend(READ_ONLY_ARGS.iter().map(|a| (*a).to_owned()));
    }
    if launch.profile == crate::Profile::Yolo {
        if !offers(&launch.help, YOLO_FLAG) {
            return Err(Blocked(format!(
                "claude --help offers no {YOLO_FLAG} for the YOLO profile"
            )));
        }
        if launch.root {
            return Err(Blocked(format!(
                "{YOLO_FLAG} is refused as root; run HoH as a non-root user of the VM"
            )));
        }
        args.push(YOLO_FLAG.to_owned());
    }
    if let Some(id) = &launch.resume {
        if !resume {
            return Err(Blocked("claude --help offers no --resume".to_owned()));
        }
        args.push("--resume".to_owned());
        args.push(id.clone());
    }
    if let Some(model) = &launch.model {
        if !offers(&launch.help, "--model") {
            return Err(Blocked("claude --help offers no --model".to_owned()));
        }
        args.push("--model".to_owned());
        args.push(model.clone());
    }
    Ok(Argv {
        args,
        // What this adapter implements: events, the result's token usage, resume and deltas where the help offers
        // them, commands under the YOLO profile (docs/adr/ADR-030.md decision 12) and the read-only workspace profile
        // where its argv builds. The row says which profiles the session can start in, whatever this turn's, so a
        // Commander's read-only turn records what its YOLO turns would (ADR-032 decision 4). One prompt on stdin,
        // then stdin closes, so no steer and no dialog (M1T04R-12, -15, -17).
        capabilities: crate::capabilities::of_session(
            &launch.capabilities,
            &[
                ("structured_events", true),
                ("token_usage", true),
                ("resume", resume),
                ("partial_messages", partial),
                (
                    "command_execution",
                    launch.profile != crate::Profile::Plain && yolo_builds,
                ),
                ("read_only_workspace", read_only_builds),
            ],
        ),
    })
}

/// The capabilities a session of this launch has (its row's, docs/adr/ADR-022.md decision 9): what [`argv`] gives, or
/// why no turn can start.
pub fn session_capabilities(launch: &Launch) -> Result<Value, Blocked> {
    argv(launch).map(|argv| argv.capabilities)
}

/// A turn to run.
#[derive(Debug, Clone)]
pub struct Turn {
    pub launch: Launch,
    /// Who starts the agent (docs/adr/ADR-031.md, 设计修正 2): the host's direct spawner, or doctor's gate.
    pub spawner: std::sync::Arc<dyn hoh_core::spawn::Spawner>,
    pub prompt: Vec<u8>,
    /// Directory for stdout.jsonl and stderr.log (created if needed).
    pub logs: PathBuf,
    /// native: SIGINT, then SIGTERM and SIGKILL to the group (docs/13: 10 s / 5 s initially).
    pub escalation: Escalation,
    pub deadline: Option<Duration>,
    /// A test's look at the diagnostics a turn of the runner's mode collects; the product has none.
    pub observe: Option<Observe>,
    /// Bounded public output, separate from lifecycle/cancel control.
    pub public: Option<crate::public_stream::Publisher>,
}

impl Turn {
    /// Claude's cancel plan with the initial graces.
    pub fn default_escalation() -> Escalation {
        Escalation {
            native: Some(Signal::Interrupt),
            native_grace: Duration::from_secs(10),
            term_grace: Duration::from_secs(5),
            ..Escalation::default()
        }
    }
}

/// The `result` frame's verdict fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResultFrame {
    pub subtype: Option<String>,
    pub is_error: Option<bool>,
    /// The final reply (`result`), as Claude reported it.
    pub text: Option<String>,
}

/// What the end of a turn is judged on (see [`verdict`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct Ending<'a> {
    /// The caller asked to cancel before the end was recorded.
    pub cancelled: bool,
    /// A stdout frame was over the frame limit.
    pub too_large: bool,
    /// The turn's deadline stopped the process.
    pub deadline: bool,
    /// A raw log misses bytes: a copy failed or a stream never reached its end.
    pub logs_incomplete: bool,
    /// The prompt could not be written whole to stdin.
    pub prompt_undelivered: bool,
    /// An assistant frame carried Claude's `authentication_failed` error.
    pub auth_failed: bool,
    pub result: Option<&'a ResultFrame>,
    pub exit: Option<Termination>,
}

/// The end state and failure reason of a turn (pure; module docs).
pub fn verdict(e: &Ending<'_>) -> (AttemptState, Option<String>) {
    let failed = |why: &str| (AttemptState::Failed, Some(why.to_owned()));
    if e.cancelled {
        return (AttemptState::Cancelled, None);
    }
    if e.too_large {
        return failed("PROTOCOL_FRAME_TOO_LARGE");
    }
    if e.deadline {
        return failed("DEADLINE_EXCEEDED");
    }
    if e.logs_incomplete {
        return failed("RAW_LOG_INCOMPLETE");
    }
    let Some(result) = e.result else {
        return failed("PROTOCOL_INCOMPLETE");
    };
    match judge(result, e.exit) {
        (AttemptState::Settled, _) if e.prompt_undelivered => failed("PROMPT_NOT_DELIVERED"),
        (AttemptState::Failed, _) if e.auth_failed => failed("BLOCKED_AUTH"),
        judged => judged,
    }
}

/// The failure of a `result` frame that says `is_error` (an API error among them).
const ERROR_RESULT: &str = "is_error";

/// The `result` frame and the exit code alone.
fn judge(result: &ResultFrame, exit: Option<Termination>) -> (AttemptState, Option<String>) {
    let subtype = result.subtype.as_deref().unwrap_or("unknown");
    if subtype != "success" {
        // Claude's own text: never one of HoH's reason codes (docs/adr/ADR-030.md decision 6).
        return (
            AttemptState::Failed,
            Some(crate::adapter::native_code(subtype)),
        );
    }
    if result.is_error != Some(false) {
        return (AttemptState::Failed, Some(ERROR_RESULT.to_owned()));
    }
    match exit {
        Some(Termination::Code(0)) => (AttemptState::Settled, None),
        Some(Termination::Code(code)) => (AttemptState::Failed, Some(format!("exit code {code}"))),
        Some(Termination::Signal(signal)) => {
            (AttemptState::Failed, Some(format!("signal {signal}")))
        }
        None => (AttemptState::Failed, Some("no exit status".to_owned())),
    }
}

/// What a turn did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub state: AttemptState,
    pub failure: Option<String>,
    pub args: Vec<String>,
    /// Claude's session id (init frame).
    pub native_session: Option<String>,
    pub model: Option<String>,
    pub result: Option<ResultFrame>,
    pub exit: Option<Termination>,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
    /// Lines that were not JSON (each also an `adapter.diagnostic` event).
    pub diagnostics: usize,
    pub pid: Option<u32>,
    /// The signals sent to stop the process, with their times (a cancel or the deadline).
    pub steps: Vec<Step>,
    /// The most stdout bytes the frame reader held at once (AC-027-03's probe; at most the frame limit and one read
    /// chunk); `None` when no process was read.
    pub max_buffered: Option<usize>,
}

/// Run one turn as `attempt` (created PREPARED by the caller); a cancel accepted by `cancel` cancels it.
pub async fn run(
    store: &Store,
    attempt: &AttemptRef,
    turn: &Turn,
    cancel: &CancelLatch,
) -> Result<Outcome, AdapterError> {
    use AttemptState::*;
    let (stdout, stderr) = (turn.logs.join("stdout.jsonl"), turn.logs.join("stderr.log"));
    let log_path = Some(turn.logs.to_string_lossy().into_owned());
    let argv = match argv(&turn.launch) {
        Ok(argv) => argv,
        Err(Blocked(detail)) => {
            // Nothing starts; the attempt ends where it is.
            let state = finish(
                store,
                attempt,
                Prepared,
                Failed,
                AttemptFacts {
                    ended_at: now(),
                    failure_reason: Some("BLOCKED_CAPABILITY".to_owned()),
                    ..AttemptFacts::default()
                },
                cancel,
            )
            .await?;
            store
                .attempt_event(
                    &attempt.attempt_id,
                    "blocked",
                    hoh_core::kinds::ProducedEventKind::AdapterBlocked,
                    json!({"reason": "BLOCKED_CAPABILITY", "detail": detail}),
                )
                .await?;
            return Ok(Outcome {
                state,
                failure: (state == Failed).then(|| "BLOCKED_CAPABILITY".to_owned()),
                args: Vec::new(),
                native_session: None,
                model: None,
                result: None,
                exit: None,
                stdout,
                stderr,
                stdout_sha256: String::new(),
                stderr_sha256: String::new(),
                diagnostics: 0,
                pid: None,
                steps: Vec::new(),
                max_buffered: None,
            });
        }
    };
    if let Err(e) = std::fs::create_dir_all(&turn.logs) {
        // Nothing starts without its raw logs; the attempt does not stay PREPARED.
        finish(
            store,
            attempt,
            Prepared,
            Failed,
            AttemptFacts {
                ended_at: now(),
                failure_reason: Some(format!("LOGS: {e}")),
                ..AttemptFacts::default()
            },
            cancel,
        )
        .await?;
        return Err(e.into());
    }
    // The session row exists before the attempt names it.
    store
        .upsert_session(Session {
            session_id: attempt.session_id.clone(),
            agent: "claude".to_owned(),
            role: attempt.role.clone(),
            native_id: turn.launch.resume.clone(),
            native_path: None,
            agent_version: attempt.agent_version.clone(),
            capabilities: argv.capabilities.clone(),
        })
        .await?;
    step(
        store,
        attempt,
        Prepared,
        Starting,
        AttemptFacts {
            session_id: Some(attempt.session_id.clone()),
            started_at: now(),
            raw_log_path: log_path.clone(),
            ..AttemptFacts::default()
        },
    )
    .await?;
    let mut command = Command::new(&turn.launch.program);
    command
        .args(argv.args.iter().map(OsString::from))
        .current_dir(&turn.launch.cwd);
    let mut process = match Process::spawn(
        command,
        config(turn, &stdout, &stderr),
        &*turn.spawner,
        crate::process::InheritedHoh::AgentKeepOnly(crate::process::AGENT_HOH_KEEP),
    ) {
        Ok(p) => p,
        Err(e) => {
            finish(
                store,
                attempt,
                Starting,
                Failed,
                AttemptFacts {
                    ended_at: now(),
                    failure_reason: Some(format!("spawn: {e}")),
                    ..AttemptFacts::default()
                },
                cancel,
            )
            .await?;
            return Err(e.into());
        }
    };
    let pid = process.pid();
    step(
        store,
        attempt,
        Starting,
        Running,
        crate::identity::running_pid(pid),
    )
    .await?;
    let mut recorder = Recorder::Store {
        store,
        attempt,
        agent: "claude",
        capabilities: &argv.capabilities,
    };
    let driven = drive(
        &mut recorder,
        &attempt.attempt_id,
        &mut process,
        turn.prompt.clone(),
        turn.escalation,
        Stop::Latch(cancel),
        &mut Watch::new(None),
    )
    .await?;
    // A cancel accepted from here on still wins: the store commits the end through the latch (M1T03R-03, M1T03R-10).
    let (state, failure) = driven.verdict();
    let state = finish(
        store,
        attempt,
        Running,
        state,
        AttemptFacts {
            ended_at: now(),
            resolved_model: driven.model.clone(),
            failure_reason: failure.clone(),
            cancel_requested: Some(driven.cancelled),
            usage: usage_for_attempt(
                &driven,
                turn.launch.resume.as_deref(),
                &attempt.agent_version,
            ),
            ..AttemptFacts::default()
        },
        cancel,
    )
    .await?;
    let failure = if state == Cancelled { None } else { failure };
    let exit = driven.report.as_ref().and_then(|r| r.status);
    Ok(Outcome {
        state,
        failure,
        args: argv.args,
        native_session: driven.native_session,
        model: driven.model,
        result: driven.result,
        exit,
        stdout_sha256: sha256_file(&stdout)?,
        stderr_sha256: sha256_file(&stderr)?,
        stdout,
        stderr,
        diagnostics: driven.diagnostics,
        pid: Some(pid),
        max_buffered: driven.report.as_ref().map(|r| r.stdout.max_buffered),
        steps: driven.report.map(|r| r.steps).unwrap_or_default(),
    })
}

/// The attempt's usage for the store (hoh-core `consult::bounds::reduce_attempt_usage`, DC-TOKACCT T8 to T10): what it
/// used, and the native block its session's next resume is reduced by. A process that started its session (`resume`:
/// none) used what it printed. One that resumed a session printed the session's running total, which the store reduces
/// by the session's latest attempt; what it used is not known when its frames name another session than it was to
/// resume, or when its Claude (`version`) restarted the totals at a resume, and that is asked first: a process whose
/// requests were refused is no measured 0 either then (T22). Frames that name no session, or two, leave nothing to
/// reduce by: no block then, and no consumption of a resumed or a twice-named session.
fn usage_for_attempt(driven: &Driven, resume: Option<&str>, version: &str) -> Option<Value> {
    let own = || usage_with_estimate(driven.usage.clone(), driven.cost);
    let Some(id) = driven
        .account_session
        .as_deref()
        .filter(|_| !driven.two_sessions)
    else {
        return own().filter(|_| resume.is_none() && !driven.two_sessions);
    };
    let mut native = native_block(id, SCALE, driven.session_tokens, driven.report.as_ref());
    native["total_cost_usd"] = json!(driven.session_cost);
    let mut usage = match resume {
        None => {
            native["baseline"] = json!("none");
            own()
        }
        Some(resumed) if resumed != id || !keeps_totals_at_a_resume(version) => None,
        Some(_) if driven.refused_unused() => own(),
        Some(_) => {
            native["baseline"] = json!("predecessor");
            None
        }
    }
    .unwrap_or_else(|| json!({}));
    usage["native"] = native;
    Some(usage)
}

/// The scale of Claude's running totals (DC-TOKACCT T18): `modelUsage` summed across the models ([`model_usage_tokens`]).
const SCALE: &str = "claude_model_usage";

/// The native block of an attempt's usage (DC-TOKACCT T8), for every adapter whose agent prints running totals of a
/// session: `id`, the native session or thread the agent's own frames named; `tokens`, the running total it printed for
/// it, unreduced, and what that total counts, its `scale`, for only totals of one scale are subtracted (T18); and
/// whether its process exited by itself with status 0 after its last frame, unasked (Claude exits 0 after a SIGINT too).
pub(crate) fn native_block(
    id: &str,
    scale: &str,
    tokens: Option<u64>,
    report: Option<&crate::process::ExitReport>,
) -> Value {
    let clean_exit = report.is_some_and(|r| {
        r.cause == Cause::Exited
            && r.steps.is_empty()
            && r.status == Some(Termination::Code(0))
            && r.stdout.eof
            && r.stdout.error.is_none()
    });
    json!({"id": id, "scale": scale, "total_tokens": tokens, "clean_exit": clean_exit})
}

/// Whether a resumed session's totals go on from its earlier ones: since Claude Code 2.1.277; before, they restarted at
/// zero (DC-TOKACCT T10, BNTK-R-206). `version` is the first line of `claude --version`, `2.1.318 (Claude Code)`; one
/// that is no such version is not known to.
fn keeps_totals_at_a_resume(version: &str) -> bool {
    let mut parts = version
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .split('.')
        .map(str::parse::<u64>);
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch)), None) if (major, minor, patch) >= (2, 1, 277)
    )
}

/// Claude's estimate is diagnostic usage, never a priced attempt cost (ADR-020, M2T19R-64).
fn usage_with_estimate(usage: Option<Value>, cost: Option<f64>) -> Option<Value> {
    match (usage, cost) {
        (Some(Value::Object(mut usage)), Some(cost)) => {
            usage.insert("reported_cost_usd".to_owned(), json!(cost));
            Some(Value::Object(usage))
        }
        (None, Some(cost)) => Some(json!({"reported_cost_usd": cost})),
        (usage, _) => usage,
    }
}

/// `modelUsage` summed across models. Empty, all-zero or not whole numbers is not a cumulative.
/// `cacheCreationEphemeral5m` / `1h` are not added: they repeat cache creation.
fn model_usage_tokens(frame: &Value) -> Option<u64> {
    let mut sum = 0u64;
    for model in frame.get("modelUsage")?.as_object()?.values() {
        for key in [
            "inputTokens",
            "outputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens",
        ] {
            if let Some(count) = model.get(key) {
                sum = sum.checked_add(count.as_u64()?)?;
            }
        }
    }
    (sum > 0).then_some(sum)
}

fn claude_usage_positive(usage: &Value) -> bool {
    [
        "input_tokens",
        "output_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .into_iter()
    .any(|key| {
        usage
            .get(key)
            .and_then(Value::as_f64)
            .is_some_and(|n| n.is_finite() && n > 0.0)
    })
}

/// Whether `frame` reports any use: tokens of a message, a stream event, a result or a subagent, or a cost.
fn reports_use(frame: &Value) -> bool {
    let event = &frame["event"];
    [
        &frame["usage"],
        &frame["message"]["usage"],
        &event["usage"],
        &event["message"]["usage"],
    ]
    .into_iter()
    .any(|usage| claude_usage_positive(usage) || usage["total_tokens"].as_f64() > Some(0.0))
        || model_usage_tokens(frame).is_some()
        || frame["total_cost_usd"].as_f64() > Some(0.0)
}

/// The process settings of `turn`: its escalation, its deadline, its raw logs and the frames over the limit it skips.
fn config(turn: &Turn, stdout: &std::path::Path, stderr: &std::path::Path) -> Config {
    Config {
        escalation: turn.escalation,
        deadline: turn.deadline,
        public: turn
            .public
            .as_ref()
            .map(|p| p.for_mode(crate::public_stream::Mode::Claude)),
        stdout_copy: Some(stdout.to_path_buf()),
        stderr_copy: Some(stderr.to_path_buf()),
        skip: Some(SKIP),
        ..Config::default()
    }
}

/// The records this adapter reads nothing of and that a long session can grow past the frame limit (CR-040): `user`,
/// which carries tool results twice (`message.content` and `tool_use_result`: whole files, images in base64).
fn skippable(head: &[u8]) -> Option<&'static str> {
    crate::frame::by_prefix(head, &[(br#"{"type":"user","#, "user")])
}

/// The frames over the limit a claude turn skips (CR-040).
pub const SKIP: Skip = Skip {
    known: skippable,
    max_length: crate::frame::SKIP_LIMIT,
    watched: None,
};

/// Start one turn in the runner's mode (docs/adr/ADR-022.md decisions 12 to 14): through `gate`, held there until
/// [`Held::open`] is sent, then the prompt on stdin; no attempt state moves and nothing is written to the store, the
/// facts come back for the runner to record. A cancel is native only (SIGINT): the host's ladder decides SIGTERM and
/// SIGKILL. No deadline: the runner's lease bounds the turn.
pub fn start(attempt: &AttemptRef, turn: &Turn, gate: &GateCommand) -> Result<Held, Refused> {
    let argv = argv(&turn.launch).map_err(|Blocked(detail)| Refused {
        code: "BLOCKED_CAPABILITY".to_owned(),
        detail,
    })?;
    std::fs::create_dir_all(&turn.logs).map_err(|e| Refused {
        code: "LOGS".to_owned(),
        detail: e.to_string(),
    })?;
    let (stdout, stderr) = (turn.logs.join("stdout.jsonl"), turn.logs.join("stderr.log"));
    let mut command = Command::new(&gate.program);
    for name in &gate.env_remove {
        command.env_remove(name);
    }
    command
        .args(gate.argv())
        .arg(&turn.launch.program)
        .args(argv.args.iter().map(OsString::from))
        .envs(gate.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&turn.launch.cwd);
    let config = Config {
        deadline: None,
        ..config(turn, &stdout, &stderr)
    };
    let mut process = Process::spawn(
        command,
        config,
        &*turn.spawner,
        crate::process::InheritedHoh::AgentKeepOnly(crate::process::AGENT_HOH_KEEP),
    )
    .map_err(|e| Refused {
        code: "SPAWN".to_owned(),
        detail: e.to_string(),
    })?;
    let pid = process.pid();
    let (open, opened) = tokio::sync::oneshot::channel::<()>();
    let cancel = std::sync::Arc::new(tokio::sync::Notify::new());
    let native = cancel.clone();
    let prompt = turn.prompt.clone();
    let escalation = turn.escalation;
    let raw_log_path = turn.logs.to_string_lossy().into_owned();
    let attempt_id = attempt.attempt_id.clone();
    let observer = Observer::new(&attempt_id, turn.observe.clone());
    let gate = gate.clone();
    let (resume, version) = (turn.launch.resume.clone(), attempt.agent_version.clone());
    let ended = tokio::spawn(async move {
        // Nothing reaches the gate before it is opened; unopened, its input ends and the agent never runs.
        if opened.await.is_err() {
            let report = crate::adapter::close_gate(&mut process).await;
            return Facts::gate_closed(raw_log_path, report.as_ref());
        }
        let mut input = gate.go();
        input.extend_from_slice(&prompt);
        let mut recorder = Recorder::Collect(Vec::new(), observer);
        // The agent's files are re-checked while the turn runs, from the gate's opening (docs/adr/ADR-030.md decision
        // 9): its prompt goes with the go line, so there is no re-check before it.
        let driven = drive(
            &mut recorder,
            &attempt_id,
            &mut process,
            input,
            escalation,
            Stop::Native(&native),
            &mut Watch::new(gate.expect.clone()),
        )
        .await;
        let (recorded, observer) = match recorder {
            Recorder::Collect(recorded, observer) => (recorded, observer),
            Recorder::Store { .. } => (Vec::new(), Observer::default()),
        };
        let Ok(driven) = driven else {
            return Facts::incomplete(raw_log_path, recorded);
        };
        let (state, failure) = driven.verdict();
        let retry_at = driven.retry_at();
        // The agent ended without a frame: its gate may have refused it (docs/adr/ADR-030.md decision 9).
        if state != AttemptState::Cancelled
            && let Some(refused) = crate::adapter::refused_at_gate(
                &gate,
                &raw_log_path,
                driven.report.as_ref(),
                &recorded,
            )
        {
            return observer.refused(refused);
        }
        let usage = usage_for_attempt(&driven, resume.as_deref(), &version);
        Facts {
            state,
            failure,
            native_session: driven.native_session,
            resolved_model: driven.model,
            usage,
            raw_log_path,
            max_buffered: driven.report.as_ref().map(|r| r.stdout.max_buffered),
            group_reaped: driven.report.as_ref().is_some_and(|r| r.group_reaped),
            recorded,
            degraded: None,
            final_text: driven.result.and_then(|r| r.text),
            compat: None,
            retry_at,
        }
    });
    Ok(Held {
        steers: None,
        pid,
        open,
        cancel,
        ended,
    })
}

/// What a cancel does to a Claude turn: the turn's plan in the direct mode, one SIGINT in the runner's.
fn act(stop: &Stop<'_>, process: &Process, escalation: Escalation) {
    if stop.is_native() {
        process.signal_leader(Signal::Interrupt);
    } else {
        process.cancel(escalation);
    }
}

/// What a turn's output and end showed.
struct Driven {
    native_session: Option<String>,
    model: Option<String>,
    result: Option<ResultFrame>,
    usage: Option<Value>,
    cost: Option<f64>,
    /// Largest `modelUsage` sum in this process: the invocation's cumulative tokens.
    session_tokens: Option<u64>,
    /// `total_cost_usd` of the frame that set [`Driven::session_tokens`].
    session_cost: Option<f64>,
    /// The native session the `init` and `result` frames name, and whether they name two: then the totals are no one
    /// session's.
    account_session: Option<String>,
    two_sessions: bool,
    /// A frame reported a use ([`reports_use`]).
    used: bool,
    /// What the frames since the last `result` said of a rate or usage limit: the evidence for the next one (T21).
    evidence: Limit,
    /// The main thread's last assistant frame since the last `result` was an error other than a rate limit.
    failed_otherwise: bool,
    /// `result` frames that are the error of a request the provider refused (DC-TOKACCT T12).
    refusals: usize,
    diagnostics: usize,
    too_large: bool,
    /// Frames over the limit the reader skipped ([`SKIP`]), numbering their events.
    skipped: usize,
    auth_failed: bool,
    cancelled: bool,
    fed: Option<std::io::Result<()>>,
    report: Option<crate::process::ExitReport>,
    /// `result` frames and unknown records seen, numbering their events.
    results: usize,
    unknown_records: usize,
    /// What the frames said about a rate or usage limit.
    limit: Limit,
}

/// What a turn's frames said about a rate or usage limit (M2T07R-256; docs/adr/ADR-022.md decision 16's design
/// correction, rules 1 and 4): the main thread's model, the last rejected `rate_limit_event` of the turn with its scope,
/// and the rate limit of the turn's last main-thread assistant frame. Subagents' frames say nothing about the main
/// thread's limit, either way.
#[derive(Debug, Default)]
struct Limit {
    /// The init frame's model, then each main-thread assistant message's.
    main_model: Option<String>,
    rejected: Option<Rejected>,
    last: Option<LimitError>,
}

/// A rejected `rate_limit_event`: its reset, and the model it was recorded under (none for an account-wide limit:
/// five hours, seven days, overage), which only a main-thread success of the same limit clears.
#[derive(Debug)]
struct Rejected {
    reset: Value,
    account: bool,
    model: Option<String>,
}

/// Limit types of the whole account (rate_limit_info.rateLimitType); any other, or none, is taken as a model's.
const ACCOUNT_LIMITS: [&str; 4] = [
    "five_hour",
    "seven_day",
    "overage",
    "seven_day_overage_included",
];

/// A main-thread assistant frame's `error: "rate_limit"`: whether it has a typed kind (`api_error`, a field Claude
/// marks internal) and, for a usage limit, that kind's own record of when it resets.
#[derive(Debug)]
struct LimitError {
    typed: bool,
    reset: Option<Value>,
}

impl Limit {
    fn see(&mut self, frame: &Value) {
        match frame["type"].as_str() {
            Some("system") if frame["subtype"] == "init" => {
                self.main_model = frame["model"].as_str().map(str::to_owned);
            }
            Some("rate_limit_event") => {
                let info = &frame["rate_limit_info"];
                self.rejected = (info["status"] == "rejected").then(|| {
                    let account = info["rateLimitType"]
                        .as_str()
                        .is_some_and(|t| ACCOUNT_LIMITS.contains(&t));
                    Rejected {
                        reset: info["resetsAt"].clone(),
                        account,
                        model: self.main_model.clone().filter(|_| !account),
                    }
                });
            }
            Some("assistant") if frame["parent_tool_use_id"].is_null() => {
                if frame["error"].is_null() {
                    let model = frame["message"]["model"]
                        .as_str()
                        .filter(|m| *m != "<synthetic>");
                    // A success clears evidence of the limit it shows lifted: an account-wide one, or the one recorded
                    // under this model (rule 4).
                    if self.rejected.as_ref().is_some_and(|r| {
                        r.account || (r.model.is_some() && r.model.as_deref() == model)
                    }) {
                        self.rejected = None;
                    }
                    if let Some(model) = model {
                        self.main_model = Some(model.to_owned());
                    }
                }
                self.last = (frame["error"] == "rate_limit").then(|| {
                    let info = &frame["api_error_params"]["rate_limit_info"];
                    LimitError {
                        typed: frame["api_error"].is_string(),
                        reset: (frame["api_error"] == "usage_limit_reached"
                            && info["status"] == "rejected")
                            .then(|| info["resetsAt"].clone()),
                    }
                });
            }
            _ => {}
        }
    }

    /// When the limit of the turn's last error lifts: the error's own record when it has a typed kind (only a usage
    /// limit lifts by time), else the last rejected `rate_limit_event` (public).
    fn lifts(&self) -> Option<std::time::SystemTime> {
        let reset = match self.last.as_ref()? {
            LimitError { typed: true, reset } => reset.as_ref()?,
            LimitError { typed: false, .. } => &self.rejected.as_ref()?.reset,
        };
        crate::adapter::unix_seconds(reset)
    }
}

impl Driven {
    fn new(cancelled: bool) -> Driven {
        Driven {
            native_session: None,
            model: None,
            result: None,
            usage: None,
            cost: None,
            session_tokens: None,
            session_cost: None,
            account_session: None,
            two_sessions: false,
            used: false,
            failed_otherwise: false,
            refusals: 0,
            diagnostics: 0,
            too_large: false,
            skipped: 0,
            auth_failed: false,
            cancelled,
            fed: None,
            report: None,
            results: 0,
            unknown_records: 0,
            limit: Limit::default(),
            evidence: Limit::default(),
        }
    }

    /// Judge one stdout line and record what it shows.
    async fn on_line(
        &mut self,
        recorder: &mut Recorder<'_>,
        attempt_id: &str,
        line: &[u8],
    ) -> Result<(), PersistError> {
        let Ok(frame) = serde_json::from_slice::<Value>(line) else {
            self.diagnostics += 1;
            return recorder
                .event(
                    &format!("diagnostic-{}", self.diagnostics),
                    ProducedEventKind::AdapterDiagnostic,
                    json!({
                        "reason": "stdout line is not JSON",
                        "bytes": line.len(),
                        "head": String::from_utf8_lossy(&line[..line.len().min(256)]),
                    }),
                )
                .await;
        };
        self.limit.see(&frame);
        self.note_account(&frame);
        let key = known::claude_key(&frame);
        if !known::is_known(known::claude(), key.as_deref()) {
            self.unknown_records += 1;
            recorder
                .event(
                    &format!("unknown-{}", self.unknown_records),
                    ProducedEventKind::AdapterUnknownEvent,
                    known::unknown_event(attempt_id, key.as_deref(), line, &frame),
                )
                .await?;
        }
        match frame["type"].as_str() {
            Some("system") if frame["subtype"] == "init" => {
                self.native_session = crate::public_stream::claude_init_session_of(&frame);
                self.model = frame["model"].as_str().map(str::to_owned);
                if let Some(native) = &self.native_session {
                    recorder.native_session(native).await?;
                }
            }
            Some("assistant") if frame["error"] == "authentication_failed" => {
                self.auth_failed = true;
            }
            Some("result") => {
                let frame_result = ResultFrame {
                    subtype: frame["subtype"].as_str().map(str::to_owned),
                    is_error: frame["is_error"].as_bool(),
                    text: frame["result"].as_str().map(str::to_owned),
                };
                self.note_result_usage(&frame);
                self.results += 1;
                // Kept whatever the end: after a cancel it is only a diagnostic (CR-003).
                recorder
                    .event(
                        &format!("result-{}", self.results),
                        ProducedEventKind::AdapterResult,
                        json!({
                            "subtype": frame_result.subtype,
                            "is_error": frame_result.is_error,
                            "terminal_reason": frame["terminal_reason"],
                            "after_cancel": self.cancelled,
                        }),
                    )
                    .await?;
                self.result = Some(frame_result);
            }
            _ => {}
        }
        Ok(())
    }

    /// What any frame says of the attempt's account beside its totals: the native session it ran on, whether anything
    /// was used, and whether a `result` is the error of a request the provider refused, as [`Limit`] types it: the
    /// turn's last main-thread assistant frame is a rate limit's error, or the turn has a rejected `rate_limit_event`
    /// and that frame no other error. The turn is what came since the `result` before: a refusal types the one result
    /// it came before, not a later failure of something else (T21).
    fn note_account(&mut self, frame: &Value) {
        self.used |= reports_use(frame);
        let result = frame["type"] == "result";
        if (result || (frame["type"] == "system" && frame["subtype"] == "init"))
            && let Some(id) = frame["session_id"].as_str()
        {
            let first = self.account_session.get_or_insert_with(|| id.to_owned());
            self.two_sessions |= first != id;
        }
        if frame["type"] == "assistant" && frame["parent_tool_use_id"].is_null() {
            self.failed_otherwise = !frame["error"].is_null() && frame["error"] != "rate_limit";
        }
        self.evidence.see(frame);
        if result {
            let refused = self.evidence.last.is_some()
                || (self.evidence.rejected.is_some() && !self.failed_otherwise);
            self.refusals += usize::from(refused && frame["is_error"] == true);
            self.evidence.last = None;
            self.evidence.rejected = None;
            self.failed_otherwise = false;
        }
    }

    /// The process did nothing but have its requests refused: every `result` is such an error, each by its own evidence,
    /// and no frame of the process reported a use. That is a measured 0 (DC-TOKACCT T12): the wait for the limit's reset
    /// stays the answer, not a stop for an unknown consumption.
    fn refused_unused(&self) -> bool {
        self.refusals > 0 && self.refusals == self.results && !self.used
    }

    /// One `result`. `modelUsage` summed across models (input, output, cache read, cache
    /// creation; not the ephemeral cache fields, which repeat creation) is this process's
    /// cumulative. The largest sum counts, so a later all-zero error does not replace it and
    /// does not count as 0. With no `modelUsage`, a non-zero `result.usage` is kept
    /// (M2T19R-64). An all-zero object is not a measured zero.
    fn note_result_usage(&mut self, frame: &Value) {
        let cost = frame["total_cost_usd"].as_f64().filter(|n| n.is_finite());
        if let Some(sum) = model_usage_tokens(frame) {
            if self.session_tokens.is_none_or(|prev| sum > prev) {
                self.session_tokens = Some(sum);
                self.session_cost = cost;
            }
            return;
        }
        if self.session_tokens.is_some() {
            return;
        }
        if let Some(usage) = frame.get("usage").filter(|u| u.is_object())
            && claude_usage_positive(usage)
        {
            self.usage = Some(usage.clone());
            self.cost = cost;
            return;
        }
        if self.usage.is_none() && cost.is_some_and(|n| n > 0.0) {
            self.cost = cost;
        }
    }

    /// The process's own total in the totals-only shape `tokens` reads: the cumulative, or the 0 of refused requests.
    /// With neither, the fallback `result.usage` (or none) stays.
    fn materialize_usage(&mut self) {
        if let Some(tokens) = self.session_tokens {
            self.usage = Some(json!({"total": {"totalTokens": tokens}}));
            self.cost = self.session_cost;
        } else if self.refused_unused() {
            self.usage = Some(json!({"total": {"totalTokens": 0}}));
            self.cost = Some(0.0);
        }
    }

    fn verdict(&self) -> (AttemptState, Option<String>) {
        let report = self.report.as_ref();
        let logs_incomplete = report.is_none_or(|r| {
            r.stdout.error.is_some() || r.stderr.error.is_some() || !r.stdout.eof || !r.stderr.eof
        });
        verdict(&Ending {
            cancelled: self.cancelled,
            too_large: self.too_large,
            deadline: report.is_some_and(|r| r.cause == Cause::DeadlineExceeded),
            logs_incomplete,
            prompt_undelivered: !matches!(self.fed, Some(Ok(()))),
            auth_failed: self.auth_failed,
            result: self.result.as_ref(),
            exit: report.and_then(|r| r.status),
        })
    }

    /// When the limit this turn failed on lifts ([`Limit`]): only for a turn FAILED by its result frame's error.
    fn retry_at(&self) -> Option<std::time::SystemTime> {
        let (state, failure) = self.verdict();
        if state == AttemptState::Failed && failure.as_deref() == Some(ERROR_RESULT) {
            self.limit.lifts()
        } else {
            None
        }
    }
}

/// Write `input` and read the turn's output until its process ended, recording what it shows; a cancel from `stop`
/// is acted on as it comes, and `watch`'s re-checks of the agent's files are recorded as they are due.
async fn drive(
    recorder: &mut Recorder<'_>,
    attempt_id: &str,
    process: &mut Process,
    input: Vec<u8>,
    escalation: Escalation,
    stop: Stop<'_>,
    watch: &mut Watch,
) -> Result<Driven, AdapterError> {
    // The input is written while the output and the cancel are watched; the pipe closes when it is written.
    let pipe = process.take_stdin();
    let mut feed = std::pin::pin!(async {
        let mut pipe = pipe.ok_or_else(|| std::io::Error::other("no stdin pipe"))?;
        pipe.write_all(&input).await?;
        pipe.shutdown().await
    });
    let mut driven = Driven::new(stop.requested_now());
    if driven.cancelled {
        act(&stop, process, escalation);
    }
    driven.report = loop {
        // A cancel is seen before output that is ready at the same time, and a re-check that is due before output too
        // (the same branch wakes an idle loop for it).
        let event = tokio::select! {
            biased;
            () = stop.requested(), if !driven.cancelled => {
                driven.cancelled = true;
                act(&stop, process, escalation);
                continue;
            }
            () = watch.due(), if watch.on() => {
                for (key, payload) in watch.check() {
                    recorder
                        .event(&key, ProducedEventKind::AdapterDiagnostic, payload)
                        .await?;
                }
                continue;
            }
            written = &mut feed, if driven.fed.is_none() => {
                driven.fed = Some(written);
                continue;
            }
            event = process.next() => event,
        };
        let line = match event {
            Some(Event::Frame(
                Frame::Line(bytes) | Frame::Partial(bytes) | Frame::Reduced { line: bytes, .. },
            )) => bytes,
            Some(Event::Frame(Frame::TooLarge(refused))) => {
                // Nothing more is framed: end the process rather than wait for it.
                driven.too_large = true;
                process.cancel(escalation);
                recorder
                    .event(
                        "frame-too-large",
                        ProducedEventKind::AdapterDiagnostic,
                        json!({
                            "reason": "PROTOCOL_FRAME_TOO_LARGE",
                            "length": refused.length,
                            "prefix_sha256": refused.prefix_sha256,
                            "head": String::from_utf8_lossy(&refused.head),
                        }),
                    )
                    .await?;
                continue;
            }
            Some(Event::Frame(Frame::Skipped(skipped))) => {
                driven.skipped += 1;
                recorder
                    .event(
                        &format!("frame-skipped-{}", driven.skipped),
                        ProducedEventKind::AdapterDiagnostic,
                        crate::adapter::skipped_frame(&skipped),
                    )
                    .await?;
                continue;
            }
            Some(Event::Exit(report)) => break Some(*report),
            None => break None,
        };
        driven.on_line(recorder, attempt_id, &line).await?;
    };
    if let Some(r) = &driven.report
        && (r.stdout.error.is_some() || r.stderr.error.is_some() || !r.stdout.eof || !r.stderr.eof)
    {
        recorder
            .event(
                "raw-log-incomplete",
                ProducedEventKind::AdapterDiagnostic,
                json!({
                    "reason": "RAW_LOG_INCOMPLETE",
                    "stdout": {"eof": r.stdout.eof, "error": r.stdout.error},
                    "stderr": {"eof": r.stderr.eof, "error": r.stderr.error},
                }),
            )
            .await?;
    }
    driven.materialize_usage();
    Ok(driven)
}

/// A claude turn of the runner's mode driven on `process` (its gate open, a prompt written) with `watch`, its
/// diagnostics shown to `observer`, for the adapters' unit tests: its verdict and what it recorded.
#[cfg(test)]
pub(crate) async fn drive_watched(
    process: &mut Process,
    watch: &mut Watch,
    observer: Observer,
) -> Result<(AttemptState, Option<String>, Vec<Recorded>), AdapterError> {
    let native = tokio::sync::Notify::new();
    let mut recorder = Recorder::Collect(Vec::new(), observer);
    let driven = drive(
        &mut recorder,
        "attempt",
        process,
        b"prompt\n".to_vec(),
        Turn::default_escalation(),
        Stop::Native(&native),
        watch,
    )
    .await?;
    let (state, failure) = driven.verdict();
    let recorded = match recorder {
        Recorder::Collect(recorded, _) => recorded,
        Recorder::Store { .. } => Vec::new(),
    };
    Ok((state, failure, recorded))
}

/// Replay `bytes` (claude's stdout, with the host's cancel where [`crate::adapter::REPLAY_CANCEL`] stands) through this
/// adapter's own judging, no process started (docs/adr/ADR-030.md decision 10): see [`Replayed`]. Every claude version
/// is judged alike (the frame registry built in, [`known::claude`]); `_version` is the tested one's.
pub fn replay(bytes: &[u8], _version: &str) -> Replayed {
    match judged(bytes) {
        Ok((driven, recorded)) => {
            let (state, failure) = driven.verdict();
            Replayed {
                state,
                failure,
                unknown_events: crate::adapter::unknown_events(&recorded),
            }
        }
        Err(unreplayable) => unreplayable,
    }
}

/// Replay a recorded turn (claude's stdout as it was read) through this adapter's own judging with the observations
/// recorded with it, no process started (docs/adr/ADR-032.md design correction 7): `Driven::on_line` over every frame,
/// then `verdict` and `judge` with the recorded prompt delivery, exit status and log completion. Observations the
/// contract does not accept give NOT_OBSERVED ([`crate::observed::parse`]).
pub fn replay_facts(stdout: &[u8], observations: &Value) -> crate::observed::ReplayFacts {
    use crate::observed::{Agent, ReplayFacts};
    let observed = match crate::observed::parse(Agent::Claude, observations) {
        Ok(observed) => observed,
        Err(why) => return ReplayFacts::failed(why),
    };
    let mut recorder = Recorder::Collect(Vec::new(), Observer::default());
    let mut driven = Driven::new(false);
    driven.fed = Some(if observed.prompt_fed == Some(true) {
        Ok(())
    } else {
        Err(std::io::Error::other("the prompt was not fed"))
    });
    for step in crate::adapter::replay_steps(stdout) {
        match step {
            Replay::Cancel => driven.cancelled = true,
            Replay::Frame(line) => {
                match crate::adapter::at_once(driven.on_line(&mut recorder, "replay", &line)) {
                    Some(Ok(())) => {}
                    Some(Err(e)) => return ReplayFacts::failed(format!("REPLAY_INCOMPLETE: {e}")),
                    None => {
                        return ReplayFacts::failed(
                            "REPLAY_INCOMPLETE: the judging waited".to_owned(),
                        );
                    }
                }
            }
        }
    }
    driven.report = Some(crate::observed::exit_report(&observed));
    let (state, failure) = driven.verdict();
    ReplayFacts {
        state,
        failure,
        final_text: driven.result.as_ref().and_then(|r| r.text.clone()),
        native_session: driven.native_session.clone(),
        thread: None,
        turn: None,
        thread_result: None,
        recorded: match recorder {
            Recorder::Collect(recorded, _) => recorded,
            Recorder::Store { .. } => Vec::new(),
        },
        sent: None,
    }
}

/// `bytes` through this adapter's own judging, no process started, ended as a replay ends: what the turn showed and
/// recorded, or the replay's answer when it could not be judged.
fn judged(bytes: &[u8]) -> Result<(Driven, Vec<Recorded>), Replayed> {
    let mut recorder = Recorder::Collect(Vec::new(), Observer::default());
    let mut driven = Driven::new(false);
    driven.fed = Some(Ok(()));
    for step in crate::adapter::replay_steps(bytes) {
        match step {
            // The runner's cancel: one SIGINT to claude, which goes on printing until it exits.
            Replay::Cancel => driven.cancelled = true,
            Replay::Frame(line) => {
                match crate::adapter::at_once(driven.on_line(&mut recorder, "replay", &line)) {
                    Some(Ok(())) => {}
                    Some(Err(e)) => return Err(crate::adapter::unreplayable(&e.to_string())),
                    None => return Err(crate::adapter::unreplayable("the judging waited")),
                }
            }
        }
    }
    driven.report = Some(crate::adapter::replayed_exit());
    driven.materialize_usage();
    let recorded = match recorder {
        Recorder::Collect(recorded, _) => recorded,
        Recorder::Store { .. } => Vec::new(),
    };
    Ok((driven, recorded))
}

#[cfg(test)]
mod tests;

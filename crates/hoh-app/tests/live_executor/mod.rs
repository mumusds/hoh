//! The executor both live drivers run their host with: TEST-053-05's (verification_live.rs) and TEST-014-05's
//! (public_streams_live/driver.rs). The product's executor for every role but the Commander, whose turns a fake answers
//! by recording an assumption (it proposes nothing: no model turn is spent on supervision). And the offline scenario
//! that runs a wrapper of the product's executor against a fake turn with more public parts than the public stream's
//! queue holds ([`drains`]; S2D-RCA-001 to -003). A test binary using it declares `mod common;` and `mod live_executor;`.

#![allow(dead_code)] // each test binary uses a part of it

use hoh_app::host::{Executor, Gate, Outcome, Refusal, Started, Work};
use hoh_core::persistence::SessionStart;
use hoh_core::retry::FailureClass;
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The product's executor for every role but the Commander, whose turns a fake answers by recording an assumption. Every
/// Executor method goes to the product's as it is but the Commander's start and cancel, so a live run's attempts are
/// drained, watched, held at the check gate, steered and stopped as the product's are (S2D-RCA-001, -002, -004).
#[derive(Debug)]
pub struct Live {
    pub product: Arc<dyn Executor>,
    /// The run's specification digest, which the Commander's answers name.
    pub spec: String,
    /// The Commander's turns.
    pub turns: Arc<AtomicU32>,
}

impl Executor for Live {
    fn registry(&self) -> Option<Arc<hoh_app::host::agents::Registry>> {
        self.product.registry()
    }

    fn check_gate(&self) -> Option<std::path::PathBuf> {
        self.product.check_gate()
    }

    fn deliver(&self, work: &Work) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.product.deliver(work)
    }

    fn start(&self, work: &Work) -> Result<Started, Refusal> {
        if work.role == "commander" {
            self.commander(work)
        } else {
            self.product.start(work)
        }
    }

    fn open_session(
        &self,
        start: &SessionStart,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.product.open_session(start)
    }

    fn steer(
        &self,
        work: &Work,
        input: &hoh_core::persistence::InputRow,
    ) -> tokio::sync::oneshot::Receiver<hoh_agents::codex::SteerReceipt> {
        self.product.steer(work, input)
    }

    fn cancel(&self, work: &Work) -> bool {
        work.role != "commander" && self.product.cancel(work)
    }

    fn take_public_stream(&self, work: &Work) -> Option<hoh_agents::public_stream::Receiver> {
        self.product.take_public_stream(work)
    }

    fn release_public_stream(&self, work: &Work) {
        self.product.release_public_stream(work);
    }

    fn local_backpressure(&self, work: &Work) -> (Duration, bool) {
        self.product.local_backpressure(work)
    }

    fn output_bytes(&self, work: &Work) -> Option<u64> {
        self.product.output_bytes(work)
    }

    fn stop(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        self.product.stop()
    }
}

impl Live {
    /// A Commander turn: a process held at its gate that ends at once, its one output a record_assumption decision on
    /// the wake it was given.
    fn commander(&self, work: &Work) -> Result<Started, Refusal> {
        use std::os::unix::process::CommandExt as _;
        let transient = FailureClass::Transient { retry_after: None };
        let refusal = |reason: String| Refusal {
            reason,
            class: transient,
            detail: None,
            details: None,
        };
        self.turns.fetch_add(1, Ordering::SeqCst);
        let input = work
            .assignment
            .supervision
            .clone()
            .ok_or_else(|| refusal("NOT_SUPERVISION".to_owned()))?;
        let message = json!({
            "schema_version": "1.0", "message_id": format!("{}/answer", work.attempt_id), "run_id": work.run_id,
            "task_id": "-", "attempt_id": work.attempt_id, "sender_role": "commander",
            "recipient_role": "runtime", "role_epoch": input.role_epoch, "correlation_id": "c",
            "causation_id": input.wake, "idempotency_key": format!("{}/k", work.attempt_id),
            "expected_revision": input.run_revision, "spec_sha256": self.spec, "candidate_id": null,
            "kind": "decision",
            "payload": {"kind": "record_assumption", "statement": "nothing to change", "basis": "the wake"}
        });
        let messages = vec![json!({"nonce": input.nonce, "message": message}).to_string()];
        let mut child = Command::new("sh")
            .args(["-c", "read -r go; exit 0"])
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .process_group(0)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| refusal(format!("SPAWN: {e}")))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let gate = Gate::new(move || {
            use std::io::Write as _;
            let mut stdin = stdin.ok_or("no stdin")?;
            stdin.write_all(b"go\n").map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        let raw_log_path = format!(
            ".hoh/attempts/{}/raw.jsonl",
            hoh_core::layout::component(&work.attempt_id)
        );
        std::thread::spawn(move || {
            let status = child.wait();
            let until = Instant::now() + Duration::from_secs(5);
            let mut group_gone = hoh_agents::identity::group_empty(pid);
            while !group_gone && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
                group_gone = hoh_agents::identity::group_empty(pid);
            }
            let _ = end.send(Outcome {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: "ended".to_owned(),
                group_gone,
                class: transient,
                observed: hoh_core::persistence::Observed {
                    messages,
                    raw_log_path: Some(raw_log_path),
                    ..Default::default()
                },
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }
}

/// How many assistant text frames the offline turn prints: more public parts than the public stream's queue holds
/// (64 parts, hoh_agents::public_stream::channel) while nothing drains it.
pub const TEXT_FRAMES: usize = 100;
/// The offline attempt's bound: from its task READY to its attempt's end (a fake turn of about 31 KiB).
pub const WRAPPED: Duration = Duration::from_secs(60);
/// The specification digest of a `common::world` run (its s1, `printf('%064d', 1)`), which the fake Commander names.
pub const WORLD_SPEC: &str = "0000000000000000000000000000000000000000000000000000000000000001";

/// A claude turn of the compat suite's `success` recording (its init and its result) whose one assistant text frame is
/// printed [`TEXT_FRAMES`] times, each its own message with its own text: about 31 KiB, which the pipe takes whole, so
/// the fake ends whether its stdout is read or not.
pub fn text_turn() -> R<String> {
    let recorded = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../hoh-agents/src/compat/fixtures/claude/success.jsonl"
    ))?;
    let mut out = String::new();
    for line in recorded.lines() {
        let frame: serde_json::Value = serde_json::from_str(line)?;
        if frame["type"] != "assistant" {
            out.push_str(&format!("{frame}\n"));
            continue;
        }
        for n in 0..TEXT_FRAMES {
            let mut text = frame.clone();
            text["message"]["id"] = json!(format!("msg-s2d0-{n:03}"));
            text["uuid"] = json!(format!("s2d0-{n:03}"));
            text["message"]["content"] =
                json!([{"type": "text", "text": format!("S2D0 public part {n:03}")}]);
            out.push_str(&format!("{text}\n"));
        }
    }
    Ok(out)
}

/// A world whose fake claude prints `turn` for every attempt (its probes answered as `common::world`'s are), every role
/// bound to it.
pub fn text_world(turn: &str) -> R<crate::common::world::World> {
    let world = crate::common::world::World::new()?;
    world.claude(None)?;
    std::fs::write(world.bin().join("claude.d/public.jsonl"), turn)?;
    world.script(
        "claude",
        &world
            .claude_body(None)?
            .replace("$f/success/stdout.jsonl", "$d/public.jsonl"),
    )?;
    world.bind_installed()?;
    Ok(world)
}

/// The end of the developer attempt `S2D0/attempt-1` of a run started in `host` for a READY task `S2D0`, within
/// [`WRAPPED`]: its `state/failure_reason`, how many `public.*` events it committed, its raw stdout copy and its
/// diagnostics file (empty when it wrote none).
async fn wrapped_attempt(
    host: &hoh_app::host::Host,
    project: &Path,
) -> R<(String, u64, String, String)> {
    use crate::common::world::{query, ready, started};
    const ATTEMPT: &str = "S2D0/attempt-1";
    let run = started(host, project, "s2d0").await?;
    ready(project, &run, &[("S2D0", "developer")])?;
    let until = Instant::now() + WRAPPED;
    let state = loop {
        let state = query(
            project,
            &format!(
                "SELECT state || '/' || coalesce(failure_reason, '') FROM attempts WHERE attempt_id = '{ATTEMPT}'"
            ),
        )?;
        if ["SETTLED/", "FAILED/", "CANCELLED/", "UNKNOWN_EFFECT/"]
            .iter()
            .any(|end| state.starts_with(end))
        {
            break state;
        }
        if Instant::now() > until {
            return Err(format!("{ATTEMPT} did not end within {WRAPPED:?}: {state:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let public = query(
        project,
        &format!(
            "SELECT count(*) FROM events WHERE kind LIKE 'public.%' \
             AND json_extract(payload_json, '$.attempt_id') = '{ATTEMPT}'"
        ),
    )?
    .parse()?;
    let logs = hoh_core::layout::attempt_logs(project, ATTEMPT);
    let stdout = std::fs::read_to_string(logs.join("stdout.jsonl")).unwrap_or_default();
    let diagnostics = std::fs::read_to_string(logs.join("diagnostics.jsonl")).unwrap_or_default();
    Ok((state, public, stdout, diagnostics))
}

/// The offline scenario (no live agent): the product's executor of a `common::world` host wrapped by `wrap`, its
/// developer turn a fake claude printing [`TEXT_FRAMES`] assistant text frames and its result ([`text_turn`]). The
/// attempt ends SETTLED within [`WRAPPED`], commits more public.* events than the public stream's queue holds, and its
/// stdout is read to its end: no RAW_LOG_INCOMPLETE diagnostic (stdout eof), and its raw copy is the turn byte for
/// byte.
pub async fn drains(wrap: impl FnOnce(Arc<dyn Executor>) -> Arc<dyn Executor>) -> R {
    let turn = text_turn()?;
    let world = text_world(&turn)?;
    let mut config = world.config();
    let runner = config
        .runner
        .as_mut()
        .ok_or("the world's host has no runner")?;
    runner.executor = wrap(runner.executor.clone());
    let host = crate::common::world::start_when_free(config).await?;
    let outcome = wrapped_attempt(&host, &world.project()).await;
    host.shutdown().await;
    world.stop_fakes()?;
    let (state, public, stdout, diagnostics) = outcome?;
    eprintln!(
        "the wrapped attempt: {state}, {public} public.* events, {} raw stdout bytes",
        stdout.len()
    );
    assert_eq!(
        state, "SETTLED/",
        "the wrapped attempt's end (public.* events: {public}; diagnostics: {diagnostics})"
    );
    assert!(
        public > 64,
        "{public} public.* events: no more than the public stream's queue holds"
    );
    assert!(
        !diagnostics.contains("RAW_LOG_INCOMPLETE"),
        "stdout was not read to its end: {diagnostics}"
    );
    assert!(
        stdout == turn,
        "the raw stdout copy is {} of the turn's {} bytes",
        stdout.len(),
        turn.len()
    );
    Ok(())
}

//! One turn over `codex exec --json`, when the App Server is not there (see the module docs of [`super`]). Its event
//! names start with `exec-`, so they never collide with the App Server's of the same attempt (M1T04R-03).

use super::{
    Ending, Mode, Outcome, Steer, SteerReceipt, Turn, failure_of, hard_stop, hashes,
    interrupt_first, is_text_item, verdict,
};
use crate::adapter::{
    AdapterError, AttemptRef, Observer, Recorder, Replay, Replayed, Stop, Watch, finish, now, step,
};
use crate::frame::Frame;
use crate::known;
use crate::process::{Cause, Config, Event, Process};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::lifecycle::AttemptState;
use hoh_core::persistence::{AttemptFacts, CancelLatch, PersistError, Store};
use serde_json::{Value, json};
use std::process::Command;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

/// CR-041: exec serializes id before type. Only the native compact prefix with a complete id in the head qualifies.
fn reducible(head: &[u8]) -> Option<&'static str> {
    let rest = head.strip_prefix(br#"{"type":"item.completed","item":{"id":""#)?;
    let mut escaped = false;
    for (i, &b) in rest.iter().enumerate() {
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            return rest[i + 1..]
                .starts_with(br#","type":"command_execution","#)
                .then_some("command_execution");
        }
    }
    None
}

pub const REDUCE: crate::frame::Skip = crate::frame::Skip {
    known: reducible,
    max_length: crate::frame::SKIP_LIMIT,
    watched: None,
};

/// The raw log files of an exec turn.
pub(super) fn logs(turn: &Turn) -> (std::path::PathBuf, std::path::PathBuf) {
    (
        turn.logs.join("exec.stdout.jsonl"),
        turn.logs.join("exec.stderr.log"),
    )
}

/// The process settings of an exec turn: interrupt first, the turn's deadline.
pub(super) fn config(turn: &Turn) -> Config {
    let (stdout, stderr) = logs(turn);
    Config {
        escalation: interrupt_first(turn.escalation),
        deadline: turn.deadline,
        public: turn
            .public
            .as_ref()
            .map(|p| p.for_mode(crate::public_stream::Mode::CodexExec)),
        stdout_copy: Some(stdout),
        reduce: Some(REDUCE),
        stderr_copy: Some(stderr),
        ..Config::default()
    }
}

pub(super) async fn run(
    store: &Store,
    attempt: &AttemptRef,
    turn: &Turn,
    args: Vec<String>,
    degraded: String,
    cancel: &CancelLatch,
    steers: &mut mpsc::Receiver<Steer>,
) -> Result<Outcome, AdapterError> {
    use AttemptState::*;
    let (stdout, stderr) = logs(turn);
    let mut command = Command::new(&turn.launch.program);
    command.args(&args).current_dir(&turn.launch.cwd);
    let mut process = match Process::spawn(
        command,
        config(turn),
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
    let capabilities = super::session(attempt, turn, false, None).capabilities;
    let mut recorder = Recorder::Store {
        store,
        attempt,
        agent: "codex",
        capabilities: &capabilities,
    };
    let driven = drive(
        &mut recorder,
        attempt,
        turn,
        &mut process,
        turn.prompt.as_bytes().to_vec(),
        Stop::Latch(cancel),
        steers,
        &mut Watch::new(None),
    )
    .await?;
    let state = finish(
        store,
        attempt,
        Running,
        driven.state,
        AttemptFacts {
            ended_at: now(),
            failure_reason: driven.failure.clone(),
            cancel_requested: Some(driven.cancelled),
            usage: driven.usage.clone(),
            ..AttemptFacts::default()
        },
        cancel,
    )
    .await?;
    let (stdout_sha256, stderr_sha256) = hashes(&stdout, &stderr)?;
    let exit = driven.report.as_ref().and_then(|r| r.status);
    Ok(Outcome {
        failure: if state == Cancelled {
            None
        } else {
            driven.failure
        },
        state,
        mode: Mode::Exec,
        args,
        native_session: driven.thread_id,
        turn_id: None,
        model: None,
        status: driven.status,
        reply: driven.reply,
        exit,
        stdout,
        stderr,
        stdout_sha256,
        stderr_sha256,
        items: driven.items,
        unknown_events: driven.unknown,
        degraded: Some(degraded),
        pid: Some(pid),
        max_buffered: driven.report.as_ref().map(|r| r.stdout.max_buffered),
        steps: driven.report.map(|r| r.steps).unwrap_or_default(),
    })
}

/// What an exec turn showed, and the adapter's verdict.
pub(super) struct Driven {
    pub(super) state: AttemptState,
    pub(super) failure: Option<String>,
    pub(super) cancelled: bool,
    pub(super) thread_id: Option<String>,
    pub(super) usage: Option<Value>,
    pub(super) status: Option<String>,
    pub(super) reply: Option<String>,
    pub(super) items: usize,
    pub(super) unknown: usize,
    pub(super) report: Option<crate::process::ExitReport>,
}

/// What an exec turn's output has shown so far.
#[derive(Default)]
pub(super) struct Seen {
    thread_id: Option<String>,
    usage: Option<Value>,
    status: Option<String>,
    error: Option<Value>,
    reply: Option<String>,
    too_large: bool,
    tool_started: bool,
    auth_hint: bool,
    items: usize,
    unknown: usize,
    diagnostics: usize,
    errors: usize,
    /// A collab-agent tool call was seen: a sub-agent worked on a thread of its own (DC-TOKACCT T11).
    sub_agents: bool,
}

impl Seen {
    /// Judge one stdout line of attempt `id` and record what it shows.
    pub(super) async fn on_line(
        &mut self,
        recorder: &mut Recorder<'_>,
        id: &str,
        line: &[u8],
    ) -> Result<(), PersistError> {
        let Some(frame) = serde_json::from_slice::<Value>(line)
            .ok()
            .filter(Value::is_object)
        else {
            self.diagnostics += 1;
            return recorder
                .event(
                    &format!("exec-diagnostic-{}", self.diagnostics),
                    ProducedEventKind::AdapterDiagnostic,
                    json!({"attempt_id": id, "reason": "stdout line is not a JSON object", "bytes": line.len(),
                           "head": String::from_utf8_lossy(&line[..line.len().min(256)])}),
                )
                .await;
        };
        let kind = frame["type"].as_str().unwrap_or_default();
        self.sub_agents |= frame["item"]["type"] == "collab_tool_call";
        match kind {
            "thread.started" => {
                self.thread_id = frame["thread_id"].as_str().map(str::to_owned);
                if let Some(thread) = &self.thread_id {
                    recorder.native_session(thread).await?;
                }
            }
            "item.started" | "item.completed" => {
                self.items += 1;
                let item = &frame["item"];
                let item_type = item["type"].as_str().unwrap_or_default();
                let mut payload = json!({"attempt_id": id, "method": kind, "threadId": self.thread_id, "turnId": null,
                    "itemId": item["id"], "itemType": item_type});
                if item_type == "command_execution" {
                    payload["aggregated_output"] = item["aggregated_output"].clone();
                }
                recorder
                    .event(
                        &format!("exec-item-{}", self.items),
                        ProducedEventKind::AdapterItem,
                        payload,
                    )
                    .await?;
                if kind == "item.completed" && item_type == "agent_message" {
                    self.reply = item["text"].as_str().map(str::to_owned);
                }
                if kind == "item.started" && !is_text_item(item_type) {
                    self.tool_started = true;
                }
            }
            "turn.completed" => {
                self.status = Some("completed".to_owned());
                self.usage = frame.get("usage").filter(|u| u.is_object()).cloned();
            }
            "turn.failed" => {
                self.status = Some("failed".to_owned());
                self.error = Some(frame["error"].clone()).filter(|e| !e.is_null());
            }
            "error" => {
                self.errors += 1;
                let message = frame["message"].as_str().unwrap_or_default();
                self.auth_hint |= message.contains("unexpected status 401");
                recorder
                    .event(
                        &format!("exec-error-{}", self.errors),
                        ProducedEventKind::AdapterError,
                        json!({"attempt_id": id, "error": {"message": message}}),
                    )
                    .await?;
            }
            // exec's event types (`--json`, the version's registry); any other is kept as an `adapter.unknown_event`.
            _ if known::codex_exec().contains(kind) => {}
            _ => {
                self.unknown += 1;
                recorder
                    .event(
                        &format!("exec-unknown-{}", self.unknown),
                        ProducedEventKind::AdapterUnknownEvent,
                        json!({"attempt_id": id, "method": kind, "key": kind,
                               "frame_sha256": known::frame_sha256(line), "frame": frame}),
                    )
                    .await?;
            }
        }
        Ok(())
    }

    /// The verdict once the process ended (`report`; `None`: it was not seen to end), `cancelled` and whether the
    /// prompt was written whole (`fed`), with what it records.
    pub(super) async fn conclude(
        self,
        recorder: &mut Recorder<'_>,
        id: &str,
        cancelled: bool,
        fed: Option<&std::io::Result<()>>,
        report: Option<crate::process::ExitReport>,
    ) -> Result<Driven, PersistError> {
        use AttemptState::*;
        let logs_incomplete = report.as_ref().is_none_or(|r| {
            r.stdout.error.is_some() || r.stderr.error.is_some() || !r.stdout.eof || !r.stderr.eof
        });
        if logs_incomplete && let Some(r) = &report {
            recorder
                .event(
                    "exec-raw-log-incomplete",
                    ProducedEventKind::AdapterDiagnostic,
                    json!({"attempt_id": id, "reason": "RAW_LOG_INCOMPLETE",
                           "stdout": {"eof": r.stdout.eof, "error": r.stdout.error},
                           "stderr": {"eof": r.stderr.eof, "error": r.stderr.error}}),
                )
                .await?;
        }
        let exit = report.as_ref().and_then(|r| r.status);
        let (state, failure) = match verdict(&Ending {
            cancelled,
            too_large: self.too_large,
            deadline: report
                .as_ref()
                .is_some_and(|r| r.cause == Cause::DeadlineExceeded),
            logs_incomplete,
            failure: None,
            status: self.status.as_deref(),
            error: self.error.as_ref(),
            auth_hint: self.auth_hint,
            tool_started: self.tool_started,
            exit_matters: true,
            exit,
        }) {
            // A prompt not written whole is no success of that prompt.
            (Settled, _) if !matches!(fed, Some(Ok(()))) => {
                (Failed, Some("PROMPT_NOT_DELIVERED".to_owned()))
            }
            judged => judged,
        };
        if self.status.as_deref() == Some("failed") {
            let reason = failure_of(self.error.as_ref(), self.auth_hint);
            recorder
                .event(
                    "exec-turn-failed",
                    ProducedEventKind::AdapterTurnFailed,
                    json!({"attempt_id": id, "status": self.status, "error": self.error,
                           "blocked_reason": (reason == "BLOCKED_AUTH").then_some("BLOCKED_AUTH"),
                           "retry": if reason == "TRANSIENT_EXTERNAL" { "transient" } else { "none" }}),
                )
                .await?;
        }
        Ok(Driven {
            state,
            failure,
            cancelled,
            thread_id: self.thread_id,
            usage: self.usage,
            status: self.status,
            reply: self.reply,
            items: self.items,
            unknown: self.unknown,
            report,
        })
    }
}

/// Write `input` and read one exec turn's output until its process ended, recording what it shows; a cancel from
/// `stop` interrupts it (the direct mode then escalates as the turn's plan says; the runner's sends SIGINT only), and
/// `watch`'s re-checks of the agent's files are recorded as they are due.
#[allow(clippy::too_many_arguments)]
pub(super) async fn drive(
    recorder: &mut Recorder<'_>,
    attempt: &AttemptRef,
    turn: &Turn,
    process: &mut Process,
    input: Vec<u8>,
    stop: Stop<'_>,
    steers: &mut mpsc::Receiver<Steer>,
    watch: &mut Watch,
) -> Result<Driven, AdapterError> {
    let id = &attempt.attempt_id;
    let cancel_now = |process: &Process| {
        if stop.is_native() {
            process.signal_leader(crate::process::Signal::Interrupt);
        } else {
            process.cancel(interrupt_first(turn.escalation));
        }
    };
    let pipe = process.take_stdin();
    let mut feed = std::pin::pin!(async {
        let mut pipe = pipe.ok_or_else(|| std::io::Error::other("no stdin pipe"))?;
        pipe.write_all(&input).await?;
        pipe.shutdown().await
    });
    let mut fed: Option<std::io::Result<()>> = None;
    let mut cancelled = stop.requested_now();
    if cancelled {
        cancel_now(process);
    }
    let mut seen = Seen::default();
    let mut steers_open = true;
    let report = loop {
        let event = tokio::select! {
            biased;
            () = stop.requested(), if !cancelled => {
                cancelled = true;
                cancel_now(process);
                continue;
            }
            // A re-check that is due comes before output (the same branch wakes an idle loop for it).
            () = watch.due(), if watch.on() => {
                for (key, payload) in watch.check() {
                    recorder
                        .event(
                            &format!("exec-{key}"),
                            ProducedEventKind::AdapterDiagnostic,
                            payload,
                        )
                        .await?;
                }
                continue;
            }
            written = &mut feed, if fed.is_none() => {
                fed = Some(written);
                continue;
            }
            steer = steers.recv(), if steers_open => {
                match steer {
                    // exec takes no input mid-turn: the input stays QUEUED for a later turn.
                    Some(s) => { let _ = s.reply.send(SteerReceipt::CapabilityUnsupported); }
                    None => steers_open = false,
                }
                continue;
            }
            event = process.next() => event,
        };
        let line = match event {
            Some(Event::Frame(Frame::Line(bytes) | Frame::Partial(bytes))) => bytes,
            Some(Event::Frame(Frame::Reduced {
                line,
                original,
                provenance: _,
            })) => {
                let mut payload = crate::adapter::skipped_frame(&original);
                payload["reason"] = json!("known item strings truncated");
                payload["attempt_id"] = json!(id);
                recorder
                    .event(
                        &format!("exec-frame-reduced-{}", seen.items),
                        ProducedEventKind::AdapterDiagnostic,
                        payload,
                    )
                    .await?;
                line
            }
            Some(Event::Frame(Frame::TooLarge(refused))) => {
                seen.too_large = true;
                process.cancel(hard_stop(turn.escalation));
                recorder
                    .event(
                        "exec-frame-too-large",
                        ProducedEventKind::AdapterDiagnostic,
                        json!({"attempt_id": id, "reason": "PROTOCOL_FRAME_TOO_LARGE",
                               "length": refused.length, "prefix_sha256": refused.prefix_sha256,
                               "head": String::from_utf8_lossy(&refused.head)}),
                    )
                    .await?;
                continue;
            }
            // exec sets no Skip rule (CR-040), so the reader refuses every frame over the limit; were one skipped, it
            // would still be diagnosed.
            Some(Event::Frame(Frame::Skipped(skipped))) => {
                let mut payload = crate::adapter::skipped_frame(&skipped);
                payload["attempt_id"] = json!(id);
                recorder
                    .event(
                        "exec-frame-skipped",
                        ProducedEventKind::AdapterDiagnostic,
                        payload,
                    )
                    .await?;
                continue;
            }
            Some(Event::Exit(report)) => break Some(*report),
            None => break None,
        };
        seen.on_line(recorder, id, &line).await?;
    };
    let sub_agents = seen.sub_agents;
    let mut driven = seen
        .conclude(recorder, id, cancelled, fed.as_ref(), report)
        .await?;
    driven.usage = exec_usage(
        driven.usage.take(),
        driven.thread_id.as_deref(),
        turn.launch.resume.as_deref(),
        sub_agents,
        driven.report.as_ref(),
    );
    Ok(driven)
}

/// The scale both Codex transports count a thread in (DC-TOKACCT T18): input and output of the thread total together.
/// Exec prints no other, for its usage is the thread total's components without `totalTokens` (codex rust-v0.166.0,
/// codex-rs/exec/src/event_processor_with_jsonl_output.rs:118-129; rust-v0.177.3, :125-136), and they agree with that
/// one until the thread total is rewritten (app_server.rs, `thread_total`).
pub(super) const SCALE: &str = "codex_components";

/// An exec turn's usage for the store (hoh-core `consult::bounds::reduce_attempt_usage`, DC-TOKACCT T8): `usage` is the
/// thread's running total, `thread` the thread it ran on. A fresh turn (`resume`: none) used that total, kept as codex
/// printed it; a resumed one's, which includes the thread's earlier work, is left to the store to reduce, unless it ran
/// on another thread than it was to resume. With a sub-agent (T11) the total does not hold all of the turn's work: exec
/// prints the main thread's (codex rust-v0.177.3, codex-rs/exec/src/lib.rs:2135-2137).
///
/// A rewrite of the thread total (T19; the paths are in app_server.rs, `thread_total`) sets the components to 0 and ends
/// the turn, so exec never prints components that grew again after one (rust-v0.177.3, codex-rs/):
/// - a request over the context window, the turn's or a local compaction's before its answer (core/src/session/turn.rs:
///   2364, :304): `error` and `turn.failed`, with no usage (exec/src/event_processor_with_jsonl_output.rs:584);
/// - a local compaction after the answer (turn.rs:954): `turn.completed` with components 0, as it prints also when no
///   total was reported (event_processor_with_jsonl_output.rs:127), so zeros are no measured 0.
///
/// Both leave no total here: the turn is unknown, and no baseline. A compaction that succeeded shows in nothing exec
/// prints.
fn exec_usage(
    usage: Option<Value>,
    thread: Option<&str>,
    resume: Option<&str>,
    sub_agents: bool,
    report: Option<&crate::process::ExitReport>,
) -> Option<Value> {
    // `cached_input_tokens` is already inside `input_tokens`.
    let total = usage
        .as_ref()
        .filter(|_| !sub_agents)
        .and_then(|usage| {
            let input = usage["input_tokens"].as_u64()?;
            input.checked_add(usage["output_tokens"].as_u64()?)
        })
        .filter(|total| *total > 0);
    let own = usage.filter(|_| total.is_some() && resume.is_none());
    let Some(thread) = thread else {
        return own;
    };
    let mut native = crate::claude::native_block(thread, SCALE, total, report);
    match resume {
        None => native["baseline"] = json!("none"),
        Some(resumed) if resumed == thread => native["baseline"] = json!("predecessor"),
        Some(_) => {}
    }
    let mut usage = own.unwrap_or_else(|| json!({}));
    usage["native"] = native;
    Some(usage)
}

/// Replay `bytes` (exec's stdout, with the host's cancel where [`crate::adapter::REPLAY_CANCEL`] stands) through this
/// transport's own judging, no process started (docs/adr/ADR-030.md decision 10): see [`Replayed`].
pub(super) fn replay(bytes: &[u8]) -> Replayed {
    let mut recorder = Recorder::Collect(Vec::new(), Observer::default());
    let mut seen = Seen::default();
    let mut cancelled = false;
    for step in crate::adapter::replay_steps(bytes) {
        match step {
            // The runner's cancel: one SIGINT to codex.
            Replay::Cancel => cancelled = true,
            Replay::Frame(line) => {
                match crate::adapter::at_once(seen.on_line(&mut recorder, "replay", &line)) {
                    Some(Ok(())) => {}
                    Some(Err(e)) => return crate::adapter::unreplayable(&e.to_string()),
                    None => return crate::adapter::unreplayable("the judging waited"),
                }
            }
        }
    }
    let fed = Ok(());
    let concluded = crate::adapter::at_once(seen.conclude(
        &mut recorder,
        "replay",
        cancelled,
        Some(&fed),
        Some(crate::adapter::replayed_exit()),
    ));
    let driven = match concluded {
        Some(Ok(driven)) => driven,
        Some(Err(e)) => return crate::adapter::unreplayable(&e.to_string()),
        None => return crate::adapter::unreplayable("the judging waited"),
    };
    let recorded = match recorder {
        Recorder::Collect(recorded, _) => recorded,
        Recorder::Store { .. } => Vec::new(),
    };
    Replayed {
        state: driven.state,
        failure: driven.failure,
        unknown_events: crate::adapter::unknown_events(&recorded),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_027_06_m3cx005_only_command_items_carry_aggregated_output()
    -> Result<(), Box<dyn std::error::Error>> {
        for kind in [
            "command_execution",
            "agent_message",
            "file_change",
            "mcp_tool_call",
        ] {
            let mut recorder = Recorder::Collect(Vec::new(), Observer::default());
            let mut seen = Seen::default();
            let frame = json!({"type":"item.completed","item":{"type":kind,"id":"i","aggregated_output":"output"}});
            seen.on_line(&mut recorder, "test", frame.to_string().as_bytes())
                .await?;
            let Recorder::Collect(events, _) = recorder else {
                unreachable!()
            };
            let payload = events
                .iter()
                .find_map(|event| match event {
                    crate::adapter::Recorded::Event { kind, payload, .. }
                        if *kind == hoh_core::kinds::ProducedEventKind::AdapterItem =>
                    {
                        Some(payload)
                    }
                    _ => None,
                })
                .ok_or("item event")?;
            assert_eq!(
                payload.get("aggregated_output"),
                (kind == "command_execution").then(|| &frame["item"]["aggregated_output"]),
                "{kind}"
            );
        }
        Ok(())
    }

    /// 0.166.0 `turn.completed` usage is flat: input_tokens + output_tokens is the thread total.
    /// cached_input_tokens is already inside input, so 14634 + 8 = 14642, not 14634 + 14000 + 8.
    /// A resumed turn hands that total to the store to reduce; it does not count the whole thread.
    #[test]
    fn a_resumed_exec_marks_the_thread_total_for_the_store_to_reduce() {
        let usage = json!({
            "input_tokens": 14634,
            "cached_input_tokens": 14000,
            "output_tokens": 8
        });
        let marked = exec_usage(
            Some(usage),
            Some("thread-1"),
            Some("thread-1"),
            false,
            Some(&crate::adapter::replayed_exit()),
        );
        assert_eq!(
            marked,
            Some(json!({"native": {
                "id": "thread-1", "scale": "codex_components", "total_tokens": 14_642, "clean_exit": true,
                "baseline": "predecessor"
            }})),
            "14634 + 8 = 14642; cached input is not added again"
        );
    }
}

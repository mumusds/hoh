//! One turn over `codex app-server` (see the module docs of [`super`]).
//!
//! Turn-scoped notifications (items, token usage, turn/started, turn/completed) count only for this attempt's thread
//! and turn; those of this thread that come before turn/start is answered wait until this turn's id is known and are
//! dropped if they turn out to be another turn's (M1T04R-01). Once the turn is being stopped or exec is to be used, a
//! late answer moves nothing (M1T04R-02). stdin is written by a task the loop watches: a write failure stops the
//! process (recorded; the stream's end still decides), and the task is aborted, not awaited, once the process has
//! exited (M1T04R-04). A user message item is matched to the first steer of the same text that was sent to this turn
//! and has no item yet (M1T04R-10); the steer is APPLIED when both its item and codex's answer have come, in either
//! order (M1T04R-05). A refused steer gives its item up with it, and an item id
//! counts once (M1T04R-08/09). Notifications of this thread still waiting for an unconfirmed turn are looked at when
//! the stream ends: a tool item among them makes the end UNKNOWN_EFFECT (M1T04R-06).

use super::{
    Ending, METHOD_NOT_FOUND, Mode, Outcome, Steer, SteerReceipt, Turn, app_server_args,
    failure_of, hard_stop, hashes, is_text_item, verdict,
};
use crate::adapter::{
    AdapterError, AttemptRef, Changed, Expect, Observer, Recorded, Replay, Replayed, Stop, Watch,
    finish, now, soft_move, step,
};
use crate::frame::{Frame, Skip, Uniq, unique_keys};
use crate::known;
use crate::process::{Config, Event, Grant, Process, Routing};
use crate::public_stream::hold::Verdict;
use hoh_core::kinds::ProducedEventKind;
use hoh_core::lifecycle::{AttemptState, InputState};
use hoh_core::persistence::{AttemptFacts, CancelLatch, PersistError, Store};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::process::Command;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

pub mod requests;

/// How the App Server part ended.
pub(super) enum End {
    Ended(Box<Outcome>),
    /// Use exec instead (initialize was "method not found" or did not answer); the attempt is still STARTING.
    Degrade(String),
}

/// What a request of ours was.
enum Pending {
    Initialize,
    Thread,
    TurnStart,
    Interrupt,
    Steer(Steer),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Init,
    Thread,
    TurnStart,
    Active,
    Done,
}

/// A completed agentMessage's contribution to the turn's final text (input.applied.answer, supervision decision lines,
/// verifiers' reports): its text only when its display decision lets the text be published whole (CR-054 section 3.4:
/// `moderation` absent or null, moderated false, show), otherwise the notice HoH publishes in its place, never a piece
/// of the text (M4-T11 S2-b' fix 1, review A probe b). On a judged channel only a completion the public stream
/// decided by its display decision comes here ([`Verdict::Decided`], DC-S2BP-ONE-VERDICT); with no channel granted, its
/// display decision alone decides.
fn reply_of(item: &Value) -> Option<String> {
    match crate::public_stream::hold::decision(item.get("moderation")).notice() {
        None => item["text"].as_str().map(str::to_owned),
        Some((notice, _, _)) => Some(notice),
    }
}

/// The why of a judged channel's agentMessage completion that reached the driver without the stream's verdict
/// (DC-S2BP-ONE-VERDICT: no such path is known; it is withheld rather than decided by the driver).
const NO_VERDICT: &str = "no_public_verdict";

/// The normaliser `turn`'s App Server channel runs in the stdout reader (`crate::process`), built as the reader builds
/// it: the one judge of its agentMessage completions (DC-S2BP-ONE-VERDICT). `None` without a channel.
fn normaliser_of(turn: &Turn) -> Option<crate::public_stream::Normalizer> {
    let publisher = turn
        .public
        .as_ref()?
        .for_mode(crate::public_stream::Mode::CodexAppServer);
    Some(crate::public_stream::Normalizer::admitted_coalescing(
        publisher.authorization(),
    ))
}

/// Whether this turn's public stream judges its final answer. Capture before handing the publisher to Process.
pub(super) fn judges(turn: &Turn) -> bool {
    normaliser_of(turn).is_some_and(|n| n.judges())
}

/// A replay's stand-in for the stdout reader's normaliser (DC-S2BP-ONE-VERDICT): `turn`'s channel's normaliser, fed
/// each line as the reader feeds a frame ([`crate::process::normalise`]), its verdict going with the line to the
/// driver; what it would publish goes nowhere.
struct Judge {
    normalizer: Option<crate::public_stream::Normalizer>,
    offset: u64,
    settled: bool,
}

impl Judge {
    fn of(turn: &Turn) -> Judge {
        Judge {
            normalizer: normaliser_of(turn),
            offset: 0,
            settled: false,
        }
    }

    fn line(&mut self, line: &[u8]) -> Option<Verdict> {
        let normalizer = self.normalizer.as_mut()?;
        let (_, verdict) = crate::process::normalise(
            normalizer,
            crate::public_stream::Mode::CodexAppServer,
            &Frame::Line(line.to_vec()),
            self.offset,
            &mut self.settled,
        );
        self.offset += 1;
        verdict
    }
}

/// Our side of the JSON-RPC connection: lines go to a writer task, so writing never holds up the loop.
struct Conn {
    lines: Option<mpsc::UnboundedSender<Vec<u8>>>,
    next_id: i64,
    pending: HashMap<i64, Pending>,
}

impl Conn {
    fn send(&self, message: &Value) {
        if let Some(lines) = &self.lines {
            let mut line = message.to_string().into_bytes();
            line.push(b'\n');
            let _ = lines.send(line);
        }
    }

    /// Send the request `build` gives for the next id ([`requests`]), remembering what it was.
    fn request(&mut self, what: Pending, build: impl FnOnce(i64) -> Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, what);
        self.send(&build(id));
    }

    fn open(&self) -> bool {
        self.lines.is_some()
    }

    /// Whether initialize is still waiting for its answer on an open connection: only then does the handshake timeout
    /// apply. Once initialize is answered, or the turn is closing for any reason (stdin closed: a refusal, the re-check
    /// before the first input, a stop, a cancel), it no longer does (M2T15R-02).
    fn awaiting_initialize(&self) -> bool {
        self.open()
            && self
                .pending
                .values()
                .any(|what| matches!(what, Pending::Initialize))
    }

    /// Close stdin (once the writer has written what is queued).
    fn close(&mut self) {
        self.lines = None;
    }
}

/// A point far enough away to stand for "never".
fn at(when: Option<Instant>) -> Instant {
    when.unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400))
}

/// The user-message text of an item.
fn text_of(item: &Value) -> String {
    item["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("")
}

/// The thread and turn a turn-scoped notification is about; `None` for other notifications.
fn scope_of(method: &str, params: &Value) -> Option<(Option<String>, Option<String>)> {
    let s = |v: &Value| v.as_str().map(str::to_owned);
    match method {
        "item/started" | "item/completed" | "thread/tokenUsage/updated" => {
            Some((s(&params["threadId"]), s(&params["turnId"])))
        }
        "turn/started" | "turn/completed" => {
            Some((s(&params["threadId"]), s(&params["turn"]["id"])))
        }
        _ => None,
    }
}

/// A steer sent with turn/steer, until it is APPLIED or REJECTED.
struct SentSteer {
    input_id: String,
    text: String,
    /// The turn it was aimed at (its expectedTurnId): only a message of that turn can be its.
    target: Option<String>,
    /// The user message item matched to it.
    item: Option<String>,
    /// codex answered the turn/steer (the input is DELIVERED).
    acked: bool,
}

/// All starts of this turn count, even ones the public mapping rejected.
struct Start {
    seq: u64,
    command: bool,
    unique: bool,
    repeated: bool,
}

struct Early {
    method: String,
    frame: Value,
    line: Vec<u8>,
    verdict: Option<Verdict>,
    seq: Option<u64>,
}

mod thread_total {
    //! What a turn added to its thread's running total, and whether that total was set anew in it (DC-TOKACCT T18, T19).
    //!
    //! Codex keeps two running quantities of a thread in its thread total: `totalTokens`, and the components, of which
    //! input and output sum to the same number (cached input is inside the input, reasoning inside the output) until a
    //! rewrite. A rewrite is every path that changes the thread total other than by adding one call's usage: it sets
    //! `totalTokens` to the model's context window and every component to 0, so afterwards the two differ by that window.
    //! The components' sum is the scale consumption is counted in, for `codex exec` prints nothing else.
    //!
    //! Every path that writes the thread total or sends it again, from the Codex sources at the tags rust-v0.166.0 and
    //! rust-v0.177.3 (paths below codex-rs/core/src, lines of the latter), and what this module makes of it:
    //!
    //! | path | notification | here | test (`toolstream_c2a`) |
    //! |---|---|---|---|
    //! | a model call (session/mod.rs:6295-6329) | total and components grow alike | counted | `a_resumed_app_server_turn_stores_its_own_total_and_the_threads` |
    //! | a request over the context window (session/turn.rs:2364, session/mod.rs:6449, protocol/src/protocol.rs:2701), the main turn's or a local compaction's (compact.rs:388), also one after the turn's answer (session/turn.rs:954) | total: the window, components 0; `last`: what the total grew by, or 0, components 0 | rewrite, by the total's shape, and by the growth, when the window is not the total before | `a_rewrite_alone_in_a_resumed_turn_is_unknown`, `a_context_window_rewrite_leaves_the_turn_unknown` |
    //! | the same again, the thread at the same window | total unchanged or lower, components 0 | rewrite, by the total's shape | `a_second_rewrite_to_the_same_window_is_unknown` |
    //! | calls after a rewrite | total and components grow alike | unknown, the turn has a rewrite | `components_that_regrow_past_the_baseline_after_a_rewrite_are_unknown` |
    //! | a rewrite whose notification was not seen, then a call | the difference of the two is not the baseline's | rewrite, by the growth | `a_first_total_off_its_baseline_is_unknown` |
    //! | an installed compaction (session/mod.rs:6366) | total unchanged; `last`: an estimate, components 0 | taken for a rewrite, by `last`'s shape: the compaction's own call may be in no thread total (compact_remote_v2.rs:516) | `a_turn_with_a_compaction_is_unknown` |
    //! | rate limits (session/turn.rs:3909) | the same numbers again | nothing added; right after a rewritten turn it looks like a second rewrite | `a_total_sent_again_adds_nothing` |
    //! | resume, fork: the last total of the rollout (session/mod.rs:1981-2030) | sent before the turn under the earlier turn's id | the baseline, itself no rewrite of this turn | `a_turn_after_a_rewritten_one_counts_its_own_work` |
    //! | the same with no total to restore | none | no baseline: the turn is unknown | `a_resumed_codex_thread_without_a_baseline_is_unknown` |
    //! | a sub-agent's or a reviewer's thread | another thread id | not here: `finish_usage` (T11) | `a_turn_with_a_sub_agent_is_unknown` |
    //!
    //! A rollback writes no total. A rewrite makes a number unknown, never smaller. What `codex exec` prints of these
    //! paths is with `exec_usage` (exec.rs).
    use serde_json::Value;

    /// A thread total.
    #[derive(Clone, Copy)]
    pub(super) struct Total {
        /// Input and output together.
        pub(super) components: u64,
        /// `totalTokens`.
        pub(super) all: u64,
    }

    impl Total {
        /// `None` where a number is missing.
        fn of(breakdown: &Value) -> Option<Total> {
            let input = breakdown["inputTokens"].as_u64()?;
            Some(Total {
                components: input.checked_add(breakdown["outputTokens"].as_u64()?)?,
                all: breakdown["totalTokens"].as_u64()?,
            })
        }

        /// The shape of a rewrite: a total without components.
        fn set(self) -> bool {
            self.components == 0 && self.all > 0
        }

        /// What calls added since `before`: the same to the total and to its components. `None` after a rewrite.
        fn since(self, before: Total) -> Option<u64> {
            let added = self.components.checked_sub(before.components)?;
            (self.all.checked_sub(before.all) == Some(added)).then_some(added)
        }
    }

    /// One `thread/tokenUsage/updated` of the thread.
    pub(super) struct Sample {
        turn: Option<String>,
        /// Its thread total; none where a number is missing.
        total: Option<Total>,
        /// Its thread total's `totalTokens` alone, readable or not beside the components (BNTK-R-400).
        all: Option<u64>,
        /// It shows calls only, no rewrite: neither the total nor `last` has that shape.
        calls: bool,
    }

    impl Sample {
        pub(super) fn of(params: &Value) -> Sample {
            let [total, last] =
                ["total", "last"].map(|which| Total::of(&params["tokenUsage"][which]));
            Sample {
                turn: params["turnId"].as_str().map(str::to_owned),
                total,
                all: params["tokenUsage"]["total"]["totalTokens"].as_u64(),
                calls: [total, last]
                    .iter()
                    .all(|seen| seen.is_some_and(|seen| !seen.set())),
            }
        }
    }

    /// Of the thread's notifications `samples`, in the order they came: what the calls of `turn` added, and the thread
    /// total at its end. The sample before the turn's first is the baseline; a thread that was not `resumed` had 0, and
    /// with neither only the end is known. Each notification of the turn is compared with the one before it, the first
    /// with the baseline, so a rewrite shows without a normal notification before it; then neither is known, and neither
    /// with a notification that lacks a number, for what came between its neighbours is not known.
    pub(super) fn of_turn(
        samples: &[Sample],
        turn: &str,
        resumed: bool,
    ) -> (Option<u64>, Option<Total>) {
        let Some(first) = samples
            .iter()
            .position(|sample| sample.turn.as_deref() == Some(turn))
        else {
            return (None, None);
        };
        let nothing = Total {
            components: 0,
            all: 0,
        };
        let before = match first {
            0 => (!resumed).then_some(nothing),
            first => samples[first - 1].total,
        };
        let mut end = before;
        for sample in &samples[first..] {
            let Some(now) = sample.total.filter(|_| sample.calls) else {
                return (None, None);
            };
            // After this turn starts, an unscoped or foreign repeat adds nothing. Growth
            // without attribution invalidates both consumption and the next baseline.
            if let Some(previous) = end {
                match now.since(previous) {
                    Some(0) => continue,
                    Some(_) if sample.turn.as_deref() == Some(turn) => {}
                    _ => return (None, None),
                }
            }
            end = Some(now);
        }
        let own = end.zip(before).and_then(|(end, before)| end.since(before));
        (own, end)
    }

    /// The thread's `totalTokens` of `turn`'s last notification that has one: the diagnostic `codex_thread_total` (T18).
    /// A notification of another turn or without a turnId is not `turn`'s, wherever it comes (M1T04R-01, PK4A-R-100). A
    /// rewrite, or a notification missing another number, leaves the turn's consumption and its comparable total unknown
    /// ([`of_turn`]), not this (BNTK-R-400); it is never a baseline.
    pub(super) fn last_total(samples: &[Sample], turn: &str) -> Option<u64> {
        samples
            .iter()
            .rev()
            .filter(|sample| sample.turn.as_deref() == Some(turn))
            .find_map(|sample| sample.all)
    }
}

/// Everything one App Server turn knows.
struct State<'a> {
    /// The store in the direct mode; none in the runner's, which records what the turn saw (docs/adr/ADR-022.md
    /// decision 12).
    store: Option<&'a Store>,
    recorded: std::sync::Mutex<Vec<Recorded>>,
    /// Shown each diagnostic the runner's mode collects.
    observer: Observer,
    /// What the gate verified (the runner's mode): re-checked before thread/start, the first input (docs/adr/ADR-030.md
    /// decision 9).
    expect: Option<Expect>,
    /// What that re-check found changed: no input was sent.
    changed: Option<Changed>,
    /// A cancel only interrupts the turn: the host's ladder ends the process (the runner's mode, decision 14).
    native_only: bool,
    exclude_turns: bool,
    attempt: &'a AttemptRef,
    turn: &'a Turn,
    conn: Conn,
    pid: u32,
    phase: Phase,
    running: bool,
    thread_id: Option<String>,
    turn_id: Option<String>,
    /// The thread request's answer (its `result`), as correlated: the thread's effective sandbox for the judge
    /// (docs/adr/ADR-032.md decision 8, E3).
    thread_result: Option<Value>,
    model: Option<String>,
    usage: Option<Value>,
    /// The thread's total as each notification told it, a resumed thread's from before this turn first.
    usage_samples: Vec<thread_total::Sample>,
    /// A collab-agent item was seen: a sub-agent worked on a thread of its own (DC-TOKACCT T11).
    sub_agents: bool,
    /// Every thread a token usage was reported for; one besides this turn's is a sub-agent's (T11).
    usage_threads: BTreeSet<String>,
    status: Option<String>,
    error: Option<Value>,
    reply: Option<String>,
    cancelled: bool,
    deadline: bool,
    too_large: bool,
    /// Frames over the limit the reader skipped ([`SKIP`]), numbering their events.
    skipped: usize,
    tool_started: bool,
    failure: Option<String>,
    degrade: Option<String>,
    stop_at: Option<Instant>,
    stopped: bool,
    interrupted: bool,
    counters: HashMap<&'static str, usize>,
    /// Steers sent and not yet APPLIED or REJECTED, in the order sent.
    sent: Vec<SentSteer>,
    /// User message item ids already looked at.
    seen_items: HashSet<String>,
    /// Whether the turn's App Server channel judges its agentMessage completions (`turn.public` granted, its reviewed
    /// keys readable): then the final text follows the verdict the stdout reader hands on with each completion, the
    /// public stream normaliser's own (DC-S2BP-ONE-VERDICT), and a completion that comes without one is withheld; with
    /// no channel judging, the completion's display decision alone decides.
    judged: bool,
    starts: HashMap<String, Start>,
    starts_overflow: bool,
    thread_unique: bool,
    scope_unique: bool,
    deadline_at: Option<Instant>,
    /// The agentMessage items whose withheld final text was diagnosed (one diagnostic per item).
    withheld: BTreeSet<String>,
    /// The prompt's own user message has been seen (it is matched before any steer).
    prompt_seen: bool,
    /// Turn-scoped notifications of this thread that came before this turn's id was known, with their bytes and the
    /// public stream's verdict on them.
    early: Vec<Early>,
    /// The rate-limit windows codex reported during the turn.
    limits: RateLimits,
}

/// The quotas codex reported during a turn (`account/rateLimits/updated`; M2T07R-256, docs/adr/ADR-022.md decision 16's
/// design correction): by limit id, the model the quota is for (`normalModelSlug`, once reported) and its windows
/// (primary, secondary), each with its used percentage and reset (unix seconds). A sparse update keeps what an earlier
/// one said: a slug, window or reset it leaves out or sends as null clears nothing.
#[derive(Debug, Default)]
struct RateLimits(BTreeMap<String, Quota>);

/// One quota as codex last reported it.
#[derive(Debug, Default)]
struct Quota {
    model: Option<String>,
    windows: BTreeMap<&'static str, Window>,
}

/// One rate-limit window as codex last reported it.
#[derive(Debug, Default)]
struct Window {
    used_percent: Option<i64>,
    resets_at: Option<Value>,
}

impl Window {
    fn used_up(&self) -> bool {
        self.used_percent.is_some_and(|percent| percent >= 100)
    }
}

impl RateLimits {
    fn see(&mut self, params: &Value) {
        let limits = &params["rateLimits"];
        let quota = self
            .0
            .entry(limits["limitId"].as_str().unwrap_or_default().to_owned())
            .or_default();
        if let Some(model) = limits["normalModelSlug"].as_str() {
            quota.model = Some(model.to_owned());
        }
        for side in ["primary", "secondary"] {
            let window = &limits[side];
            if !window.is_object() {
                continue;
            }
            let seen = quota.windows.entry(side).or_default();
            if let Some(percent) = window["usedPercent"].as_i64() {
                seen.used_percent = Some(percent);
            }
            if !window["resetsAt"].is_null() {
                seen.resets_at = Some(window["resetsAt"].clone());
            }
        }
    }

    /// When the quota a turn on `model` (the thread's) failed on lifts (ADR-022 decision 16, design correction rule 1):
    /// only a used-up quota positively identified as applying to the turn counts: the account's own ([`ACCOUNT`] with no
    /// model ever reported) or one whose reported model is `model`; another model's is unrelated. A used-up quota whose
    /// attribution is unknown (another id with no model reported, a model quota with `model` unknown), or more than one
    /// that applies, gives none; so does a used-up window of it without a reset that is an instant. Otherwise the latest
    /// reset of its used-up windows.
    fn lifts(&self, model: Option<&str>) -> Option<std::time::SystemTime> {
        let mut applying = None;
        for (id, quota) in &self.0 {
            if !quota.windows.values().any(Window::used_up) {
                continue;
            }
            let applies = match (quota.model.as_deref(), model) {
                (None, _) if id == ACCOUNT => true,
                (Some(its), Some(model)) => its == model,
                _ => return None,
            };
            if applies && applying.replace(quota).is_some() {
                return None;
            }
        }
        let mut latest = None;
        for window in applying?.windows.values().filter(|w| w.used_up()) {
            let at = crate::adapter::unix_seconds(window.resets_at.as_ref()?)?;
            latest = latest.max(Some(at));
        }
        latest
    }
}

/// The limit id codex reports the account's own quota under (recorded: codex/0.166.0/app-server-turn's live account,
/// and the snapshot `_provider-faults` got from the `x-codex-primary-*` headers).
const ACCOUNT: &str = "codex";

impl State<'_> {
    /// The next number for events named `name-N`.
    fn next(&mut self, name: &'static str) -> usize {
        let n = self.counters.entry(name).or_insert(0);
        *n += 1;
        *n
    }

    async fn event(
        &self,
        name: &str,
        kind: ProducedEventKind,
        mut payload: Value,
    ) -> Result<(), PersistError> {
        payload["attempt_id"] = json!(self.attempt.attempt_id);
        match self.store {
            Some(store) => {
                store
                    .attempt_event(&self.attempt.attempt_id, name, kind, payload)
                    .await
            }
            None => {
                self.observer.collected(kind, &payload);
                if let Ok(mut recorded) = self.recorded.lock() {
                    recorded.push(Recorded::Event {
                        key: name.to_owned(),
                        kind,
                        payload,
                    });
                }
                Ok(())
            }
        }
    }

    async fn diagnostic(&mut self, payload: Value) -> Result<(), PersistError> {
        let n = self.next("diagnostic");
        self.event(
            &format!("diagnostic-{n}"),
            ProducedEventKind::AdapterDiagnostic,
            payload,
        )
        .await
    }

    /// End the process now: close stdin, then SIGTERM and SIGKILL to the group (`None`: a replay, no process).
    fn hard_stop(&mut self, process: Option<&Process>) {
        self.conn.close();
        if !self.stopped {
            if let Some(process) = process {
                process.cancel(hard_stop(self.turn.escalation));
            }
            self.stopped = true;
        }
    }

    /// Stop the turn: interrupt the active turn and give it the native grace; before a turn is active, end the
    /// process.
    fn begin_stop(&mut self, process: Option<&Process>) {
        if self.native_only {
            // Only the agent's own cancel: interrupt an active turn, or close stdin before one is; nothing more.
            if self.phase == Phase::Active && self.conn.open() && !self.interrupted {
                if let (Some(t), Some(u)) = (&self.thread_id, &self.turn_id) {
                    self.conn
                        .request(Pending::Interrupt, |id| requests::turn_interrupt(id, t, u));
                }
            } else {
                self.conn.close();
            }
            self.interrupted = true;
            return;
        }
        if self.phase == Phase::Active && self.conn.open() && !self.interrupted {
            if let (Some(t), Some(u)) = (&self.thread_id, &self.turn_id) {
                self.conn
                    .request(Pending::Interrupt, |id| requests::turn_interrupt(id, t, u));
            }
            self.interrupted = true;
            self.stop_at = Some(Instant::now() + self.turn.escalation.native_grace);
        } else {
            self.hard_stop(process);
        }
    }

    /// Stop the turn after codex refused a request of its handshake (initialize, the thread, turn/start), before any
    /// turn is active: the direct mode ends the process at once ([`State::begin_stop`]); the runner's closes stdin and
    /// gives the process the term grace to exit by itself, then ends it ([`State::close_gently`]), as after the re-check
    /// before the first input. A refusal is the turn's own end: no cancel of the host's follows it (M2T15R-02).
    fn stop_refused(&mut self, process: Option<&Process>) {
        if self.native_only {
            self.close_gently();
        } else {
            self.begin_stop(process);
        }
    }

    /// Close stdin and give the process the term grace to exit by itself.
    fn close_gently(&mut self) {
        self.conn.close();
        if self.stop_at.is_none() || self.interrupted {
            self.stop_at = Some(Instant::now() + self.turn.escalation.term_grace);
        }
    }

    fn send_steer(&mut self, s: Steer) {
        if s.reply.is_closed() {
            return;
        }
        // Only where the schema has turn/steer (the probe's mid_turn_steer); otherwise the input waits for a later
        // turn, as on exec (M1T07R-28, REQ-027).
        if !self.turn.launch.requests.contains(super::STEER_REQUEST) {
            let _ = s.reply.send(SteerReceipt::CapabilityUnsupported);
            return;
        }
        let expected = s.expected_turn.clone().or_else(|| self.turn_id.clone());
        self.sent.push(SentSteer {
            input_id: s.input_id.clone(),
            text: s.text.clone(),
            target: expected.clone(),
            item: None,
            acked: false,
        });
        let (thread, text) = (self.thread_id.clone(), s.text.clone());
        self.conn.request(Pending::Steer(s), |id| {
            requests::turn_steer(id, thread.as_deref(), expected.as_deref(), &text)
        });
    }

    async fn apply(&self, input_id: String) -> Result<(), PersistError> {
        let Some(store) = self.store else {
            return Ok(());
        };
        soft_move(
            store,
            &self.attempt.attempt_id,
            &input_id,
            InputState::Delivered,
            InputState::Applied,
            None,
        )
        .await
        .map(drop)
    }

    /// DC-S2BP-ONE-VERDICT: the turn's final text after the agentMessage completion of `item`, by the public stream
    /// normaliser's verdict on it, taken as it is: [`Verdict::Decided`] -> what its display decision gives
    /// ([`reply_of`]); [`Verdict::Withheld`] -> the unknown decision's notice (CR-054 3.4: unknown -> block), diagnosed
    /// once per item; [`Verdict::Repeated`] (a duplicate) -> nothing changes. A judged channel's completion that came
    /// without a verdict is withheld; with no channel judging, the display decision alone decides.
    async fn final_text(
        &mut self,
        item: &Value,
        verdict: Option<Verdict>,
    ) -> Result<(), PersistError> {
        let verdict = match verdict {
            None if self.judged => Some(Verdict::Withheld(NO_VERDICT)),
            verdict => verdict,
        };
        match verdict {
            None | Some(Verdict::Decided) => self.reply = reply_of(item),
            Some(Verdict::Repeated) => {}
            Some(Verdict::Withheld(why)) => {
                let id = item["id"].as_str().unwrap_or_default().to_owned();
                if self.withheld.insert(id) {
                    let reason = crate::public_stream::hold::FINAL_TEXT_WITHHELD;
                    self.diagnostic(json!({"reason": reason, "why": why, "itemId": item["id"]}))
                        .await?;
                }
                self.reply = Some(crate::public_stream::hold::unknown_notice());
            }
        }
        Ok(())
    }

    /// A notification of this thread and turn, with the public stream's verdict on it ([`Process::next_judged`]).
    async fn on_turn_notification(
        &mut self,
        method: &str,
        frame: &Value,
        line: &[u8],
        verdict: Option<Verdict>,
        seq: Option<u64>,
    ) -> Result<(), PersistError> {
        let params = &frame["params"];
        match method {
            "item/started" | "item/completed" => {
                let n = self.next("item");
                let item = &params["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                let mut payload = json!({"method": method, "threadId": params["threadId"], "turnId": params["turnId"],
                                         "itemId": item["id"], "itemType": kind});
                // The item's own facts, from which the read-only judge enumerates the turn's driver runs and writes
                // (docs/adr/ADR-032.md design correction 7 item 2): never a regex over the stream.
                let facts: &[&str] = match kind {
                    "commandExecution" => &["command", "status", "exitCode", "aggregatedOutput"],
                    "fileChange" => &["status", "changes"],
                    _ => &[],
                };
                for key in facts {
                    payload[*key] = item[*key].clone();
                }
                self.event(
                    &format!("item-{n}"),
                    ProducedEventKind::AdapterItem,
                    payload,
                )
                .await?;
                if method == "item/completed" && kind == "agentMessage" && self.phase < Phase::Done
                {
                    self.final_text(item, verdict).await?;
                }
                if method == "item/started" && !is_text_item(kind) {
                    self.tool_started = true;
                }
                if let Some(id) = item["id"].as_str() {
                    if method == "item/completed" {
                        self.starts.remove(id);
                    } else if let Some(seq) = seq {
                        self.remember_start(id, kind == "commandExecution", seq, line);
                    }
                }
                let id = item["id"].as_str().unwrap_or_default().to_owned();
                if method == "item/started"
                    && kind == "userMessage"
                    && self.seen_items.insert(id.clone())
                {
                    let text = text_of(item);
                    if !self.prompt_seen && text == self.turn.prompt {
                        self.prompt_seen = true;
                    } else if let Some(at) = self.sent.iter().position(|x| {
                        x.item.is_none() && x.text == text && x.target == self.turn_id
                    }) {
                        self.sent[at].item = Some(id);
                        if self.sent[at].acked {
                            let x = self.sent.remove(at);
                            self.apply(x.input_id).await?;
                        }
                    }
                }
            }
            "thread/tokenUsage/updated" => self.usage = Some(params["tokenUsage"].clone()),
            "turn/completed" => {
                self.status = params["turn"]["status"].as_str().map(str::to_owned);
                self.error = Some(params["turn"]["error"].clone()).filter(|e| !e.is_null());
                self.starts.clear();
                self.starts_overflow = false;
                self.phase = Phase::Done;
                self.close_gently();
            }
            _ => {}
        }
        Ok(())
    }

    /// A notification (not a request) from codex, with the public stream's verdict on it.
    async fn on_notification(
        &mut self,
        method: &str,
        frame: &Value,
        line: &[u8],
        verdict: Option<Verdict>,
        seq: Option<u64>,
    ) -> Result<(), PersistError> {
        let params = &frame["params"];
        self.sub_agents |= matches!(
            params["item"]["type"].as_str(),
            Some("collabAgentToolCall" | "subAgentActivity")
        );
        if method == "thread/tokenUsage/updated"
            && let Some(thread) = params["threadId"].as_str()
        {
            self.usage_threads.insert(thread.to_owned());
        }
        // A resumed thread's earlier total too, which is not this turn's notification (DC-TOKACCT T2). What comes before
        // the turn's id is known waits in `early` and is noted when it is replayed: each notification once.
        if method == "thread/tokenUsage/updated"
            && self.turn_id.is_some()
            && params["threadId"].as_str() == self.thread_id.as_deref()
        {
            self.usage_samples.push(thread_total::Sample::of(params));
        }
        if let Some((thread, turn)) = scope_of(method, params) {
            let this_thread = self.thread_id.is_some() && thread == self.thread_id;
            if this_thread && self.turn_id.is_none() && self.phase < Phase::Done {
                self.early.push(Early {
                    method: method.to_owned(),
                    frame: frame.clone(),
                    line: line.to_vec(),
                    verdict,
                    seq,
                });
            } else if this_thread && turn == self.turn_id {
                self.on_turn_notification(method, frame, line, verdict, seq)
                    .await?;
            } else if method != "turn/started" {
                self.diagnostic(
                    json!({"reason": "a notification of another thread or turn", "method": method,
                                       "threadId": thread, "turnId": turn}),
                )
                .await?;
            }
            return Ok(());
        }
        match method {
            "error" => {
                let n = self.next("error");
                self.event(
                    &format!("error-{n}"),
                    ProducedEventKind::AdapterError,
                    json!({"error": params["error"], "willRetry": params["willRetry"],
                           "threadId": params["threadId"], "turnId": params["turnId"]}),
                )
                .await?;
            }
            _ if !self.turn.launch.known.contains(method) => {
                let n = self.next("unknown");
                self.event(
                    &format!("unknown-{n}"),
                    ProducedEventKind::AdapterUnknownEvent,
                    json!({"method": method, "key": method, "frame_sha256": known::frame_sha256(line),
                           "frame": frame}),
                )
                .await?;
            }
            "account/rateLimits/updated" => self.limits.see(params),
            _ => {}
        }
        Ok(())
    }

    /// The attempt's usage for the store (hoh-core `consult::bounds::reduce_attempt_usage`): what this turn added to the
    /// thread, unknown where [`thread_total::of_turn`] cannot tell and with a sub-agent, whose thread is in no total of
    /// this one (DC-TOKACCT T11). Where that is all the thread has used, the object codex sent stays as it is (M1T04R-19);
    /// its other counters are the whole thread's, so any other turn stores its own total alone.
    ///
    /// The native block is for an exec turn that resumes the thread (docs/adr/ADR-022.md decision 15): the components'
    /// sum, the one total both transports print (T18), and beside it the thread's `totalTokens`, which nothing subtracts:
    /// the last one the turn's notifications gave, kept after a rewrite too ([`thread_total::last_total`], BNTK-R-400).
    fn finish_usage(&mut self, report: Option<&crate::process::ExitReport>) {
        let resumed = self.turn.launch.resume.is_some();
        let alone = !self.sub_agents
            && self
                .usage_threads
                .iter()
                .all(|thread| Some(thread) == self.thread_id.as_ref());
        let (own, end, shown) = match self.turn_id.as_deref().filter(|_| alone) {
            Some(turn) => {
                let (own, end) = thread_total::of_turn(&self.usage_samples, turn, resumed);
                let shown = thread_total::last_total(&self.usage_samples, turn);
                (own, end, shown)
            }
            None => (None, None, None),
        };
        let whole = own.is_some() && own == end.map(|end| end.all);
        let usage = match own {
            Some(_) if whole => self.usage.take(),
            own => own.map(|own| json!({ "total": { "totalTokens": own } })),
        };
        self.usage = match &self.thread_id {
            None => usage,
            Some(thread) => {
                let sum = end.map(|end| end.components);
                let mut native =
                    crate::claude::native_block(thread, super::exec::SCALE, sum, report);
                native["codex_thread_total"] = json!(shown);
                if !resumed {
                    native["baseline"] = json!("none");
                }
                let mut usage = usage.unwrap_or_else(|| json!({}));
                usage["native"] = native;
                Some(usage)
            }
        };
    }

    /// A server request: the headless policy answers it at once; one not in the version's registry is also kept as an
    /// `adapter.unknown_event`.
    async fn on_request(
        &mut self,
        method: &str,
        id: Value,
        frame: &Value,
        line: &[u8],
    ) -> Result<(), PersistError> {
        if !known::codex_app_server().contains(method) {
            let n = self.next("unknown");
            self.event(
                &format!("unknown-{n}"),
                ProducedEventKind::AdapterUnknownEvent,
                json!({"method": method, "key": method, "frame_sha256": known::frame_sha256(line),
                       "frame": frame}),
            )
            .await?;
        }
        let n = self.next("server-request");
        let answer = super::headless_answer(method);
        let (reply, recorded) = match answer {
            Ok(result) => (
                json!({"id": id, "result": result}),
                json!({"result": result}),
            ),
            Err((code, message)) => {
                let error = json!({"code": code, "message": message});
                (json!({"id": id, "error": error}), json!({"error": error}))
            }
        };
        self.conn.send(&reply);
        self.event(
            &format!("server-request-{n}"),
            ProducedEventKind::AdapterServerRequest,
            json!({"method": method, "id": id, "answer": recorded}),
        )
        .await
    }

    /// The answer to one of our requests.
    async fn on_response(
        &mut self,
        process: Option<&Process>,
        held: &mut Vec<Steer>,
        frame: &Value,
        line: &[u8],
    ) -> Result<(), PersistError> {
        use AttemptState::*;
        let Some(what) = frame["id"]
            .as_i64()
            .and_then(|n| self.conn.pending.remove(&n))
        else {
            return self
                .diagnostic(json!({"reason": "a response to no request of ours", "frame": frame}))
                .await;
        };
        let refused = frame.get("error").filter(|e| !e.is_null()).cloned();
        let message = refused
            .as_ref()
            .and_then(|e| e["message"].as_str())
            .unwrap_or_default()
            .to_owned();
        // Once the turn is being stopped or exec is to be used, an answer to the handshake moves nothing.
        let settled_elsewhere = self.degrade.is_some() || self.stopped || !self.conn.open();
        match what {
            Pending::Initialize | Pending::Thread | Pending::TurnStart if settled_elsewhere => {
                self.diagnostic(json!({"reason": "an answer after the turn stopped or moved to exec", "frame": frame}))
                    .await?;
            }
            Pending::Initialize => match refused {
                Some(e) if e["code"].as_i64() == Some(METHOD_NOT_FOUND) => {
                    self.degrade = Some(format!("initialize: method not found ({message})"));
                    self.close_gently();
                }
                Some(_) => {
                    self.failure = Some(format!("initialize: {message}"));
                    self.stop_refused(process);
                }
                // Before the first input, the agent's files are still the ones its gate verified (docs/adr/ADR-030.md
                // decision 9, "首个输入之前的再核对"): else nothing more is sent and stdin is closed.
                None if let Some(changed) = self
                    .expect
                    .as_ref()
                    .and_then(|e| crate::adapter::recheck(e).changed()) =>
                {
                    self.failure = Some(crate::adapter::COMPAT_UNVERIFIED.to_owned());
                    let (key, payload) = changed.event();
                    self.event(&key, ProducedEventKind::AdapterDiagnostic, payload)
                        .await?;
                    self.changed = Some(changed);
                    self.close_gently();
                }
                None => {
                    self.conn.send(&requests::initialized());
                    // In the runner's mode the runner recorded RUNNING before the gate opened.
                    if let Some(store) = self.store {
                        step(
                            store,
                            self.attempt,
                            Starting,
                            Running,
                            crate::identity::running_pid(self.pid),
                        )
                        .await?;
                    }
                    self.running = true;
                    self.phase = Phase::Thread;
                    let launch = &self.turn.launch;
                    let (profile, model) = (launch.profile, launch.model.as_deref());
                    match &launch.resume {
                        Some(thread) => self.conn.request(Pending::Thread, |id| {
                            requests::resume(id, profile, model, thread, self.exclude_turns)
                        }),
                        None => self.conn.request(Pending::Thread, |id| {
                            requests::thread_start(id, profile, model)
                        }),
                    }
                }
            },
            Pending::Thread => match refused {
                Some(_) => {
                    let what = if self.turn.launch.resume.is_some() {
                        "thread/resume"
                    } else {
                        "thread/start"
                    };
                    self.failure = Some(format!("{what}: {message}"));
                    self.stop_refused(process);
                }
                None => {
                    let result = &frame["result"];
                    self.thread_unique = unique_keys(line) == Uniq::Unique;
                    self.thread_result = Some(result.clone());
                    self.thread_id = result["thread"]["id"].as_str().map(str::to_owned);
                    self.model = result["model"].as_str().map(str::to_owned);
                    match (self.store, &self.thread_id) {
                        (Some(store), _) => {
                            store
                                .upsert_session(super::session(
                                    self.attempt,
                                    self.turn,
                                    true,
                                    self.thread_id.clone(),
                                ))
                                .await?;
                        }
                        (None, Some(thread)) => {
                            if let Ok(mut recorded) = self.recorded.lock() {
                                recorded.push(Recorded::NativeSession(thread.clone()));
                            }
                        }
                        (None, None) => {}
                    }
                    self.phase = Phase::TurnStart;
                    let (thread, prompt) = (self.thread_id.as_deref(), &self.turn.prompt);
                    self.conn.request(Pending::TurnStart, |id| {
                        requests::turn_start(id, thread, prompt)
                    });
                }
            },
            Pending::TurnStart => match refused {
                Some(_) => {
                    self.failure = Some(format!("turn/start: {message}"));
                    self.stop_refused(process);
                }
                None => {
                    self.turn_id = frame["result"]["turn"]["id"].as_str().map(str::to_owned);
                    self.scope_unique = self.thread_unique && unique_keys(line) == Uniq::Unique;
                    self.phase = Phase::Active;
                    self.event(
                        "turn",
                        ProducedEventKind::AdapterTurn,
                        json!({"threadId": self.thread_id, "turnId": self.turn_id}),
                    )
                    .await?;
                    // What came before this turn's id was known counts now, if it is this turn's.
                    for early in std::mem::take(&mut self.early) {
                        Box::pin(self.on_notification(
                            &early.method,
                            &early.frame,
                            &early.line,
                            early.verdict,
                            early.seq,
                        ))
                        .await?;
                    }
                    for s in held.drain(..) {
                        if self.phase == Phase::Active {
                            self.send_steer(s);
                        } else {
                            let _ = s.reply.send(SteerReceipt::NotNow);
                        }
                    }
                }
            },
            Pending::Interrupt => {}
            Pending::Steer(s) => match refused {
                Some(_) => {
                    // A refused steer gives up the item matched to it.
                    self.sent.retain(|x| x.input_id != s.input_id);
                    // Someone else may have moved the input on; that is recorded, not fatal (M1T05R-01).
                    if let Some(store) = self.store {
                        soft_move(
                            store,
                            &self.attempt.attempt_id,
                            &s.input_id,
                            InputState::Queued,
                            InputState::Rejected,
                            Some(message.clone()),
                        )
                        .await?;
                    }
                    let _ = s.reply.send(SteerReceipt::Rejected { reason: message });
                }
                None => {
                    if let Some(store) = self.store {
                        soft_move(
                            store,
                            &self.attempt.attempt_id,
                            &s.input_id,
                            InputState::Queued,
                            InputState::Delivered,
                            None,
                        )
                        .await?;
                    }
                    let took = frame["result"]["turnId"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| self.turn_id.clone())
                        .unwrap_or_default();
                    // Its user message may have come first.
                    if let Some(at) = self.sent.iter().position(|x| x.input_id == s.input_id) {
                        if self.sent[at].item.is_some() {
                            let x = self.sent.remove(at);
                            self.apply(x.input_id).await?;
                        } else {
                            self.sent[at].acked = true;
                        }
                    }
                    let _ = s.reply.send(SteerReceipt::Delivered { turn_id: took });
                }
            },
        }
        Ok(())
    }
}

impl<'a> State<'a> {
    /// A turn about to send initialize on `lines`: `native_only` in the runner's mode, `cancelled` if a cancel came
    /// before it started.
    fn new(
        store: Option<&'a Store>,
        attempt: &'a AttemptRef,
        turn: &'a Turn,
        lines: mpsc::UnboundedSender<Vec<u8>>,
        pid: u32,
        native_only: bool,
        cancelled: bool,
    ) -> State<'a> {
        State {
            store,
            recorded: std::sync::Mutex::new(Vec::new()),
            observer: Observer::default(),
            expect: None,
            changed: None,
            native_only,
            exclude_turns: true,
            attempt,
            turn,
            conn: Conn {
                lines: Some(lines),
                next_id: 0,
                pending: HashMap::new(),
            },
            pid,
            phase: Phase::Init,
            running: false,
            thread_id: None,
            turn_id: None,
            thread_result: None,
            model: None,
            usage: None,
            usage_samples: Vec::new(),
            sub_agents: false,
            usage_threads: BTreeSet::new(),
            status: None,
            error: None,
            reply: None,
            cancelled,
            deadline: false,
            too_large: false,
            skipped: 0,
            tool_started: false,
            failure: None,
            degrade: None,
            stop_at: None,
            stopped: false,
            interrupted: false,
            counters: HashMap::new(),
            sent: Vec::new(),
            seen_items: HashSet::new(),
            judged: normaliser_of(turn).is_some_and(|n| n.judges()),
            starts: HashMap::new(),
            starts_overflow: false,
            thread_unique: false,
            scope_unique: false,
            deadline_at: None,
            withheld: BTreeSet::new(),
            prompt_seen: false,
            early: Vec::new(),
            limits: RateLimits::default(),
        }
    }

    /// Answer before dispatching the line. The checks are ordered (BR-4.6).
    fn grant(&self, seq: u64, line: &[u8], frame: &Value) -> Grant {
        let refuse = |why| Grant::Refused { seq, why };
        if !self.judged {
            return refuse("not_judged");
        }
        if unique_keys(line) != Uniq::Unique {
            return refuse("duplicate_member");
        }
        if frame["method"] != "item/completed" || frame.get("id").is_some() {
            return refuse("not_a_completion");
        }
        let params = &frame["params"];
        if self.thread_id.is_none()
            || self.turn_id.is_none()
            || self.thread_id.as_deref() != params["threadId"].as_str()
            || self.turn_id.as_deref() != params["turnId"].as_str()
        {
            return refuse("not_this_turn");
        }
        let item = &params["item"];
        let Some(id) = item["id"]
            .as_str()
            .filter(|_| item["type"] == "commandExecution")
        else {
            return refuse("not_a_command");
        };
        if self.phase != Phase::Active
            || !self.conn.open()
            || self.stopped
            || self.interrupted
            || self.cancelled
            || self.too_large
            || self.deadline
            || self
                .deadline_at
                .is_some_and(|deadline| Instant::now() >= deadline)
            || self.degrade.is_some()
        {
            return refuse("turn_not_active");
        }
        if !self.scope_unique {
            return refuse("scope_not_unique");
        }
        let Some(start) = self
            .starts
            .get(id)
            .filter(|s| !self.starts_overflow && s.command && s.unique && !s.repeated)
        else {
            return refuse("no_unique_start");
        };
        Grant::Eligible {
            seq,
            id: id.to_owned(),
            start_seq: start.seq,
        }
    }

    fn remember_start(&mut self, id: &str, command: bool, seq: u64, line: &[u8]) {
        if id.len() > 256 {
            return;
        }
        if let Some(start) = self.starts.get_mut(id) {
            start.repeated = true;
        } else if self.starts.len() == 64 {
            self.starts_overflow = true;
        } else {
            self.starts.insert(
                id.to_owned(),
                Start {
                    seq,
                    command,
                    unique: unique_keys(line) == Uniq::Unique,
                    repeated: false,
                },
            );
        }
    }

    /// Judge one stdout line: a request, a notification or the answer to one of ours (`process`: `None` in a replay).
    async fn on_line(
        &mut self,
        process: Option<&Process>,
        held: &mut Vec<Steer>,
        line: &[u8],
        verdict: Option<Verdict>,
        routing: Routing,
    ) -> Result<(), PersistError> {
        let Ok(frame) = serde_json::from_slice::<Value>(line) else {
            return self
                .diagnostic(
                    json!({"reason": "stdout line is not JSON", "bytes": line.len(),
                           "head": String::from_utf8_lossy(&line[..line.len().min(256)])}),
                )
                .await;
        };
        if let (Some(seq), Some(ask)) = (routing.seq, routing.ask) {
            let _ = ask.send(self.grant(seq, line, &frame));
        }
        match (frame["method"].as_str(), frame.get("id").cloned()) {
            (Some(method), Some(id)) => self.on_request(method, id, &frame, line).await,
            (Some(method), None) => {
                self.on_notification(method, &frame, line, verdict, routing.seq)
                    .await
            }
            (None, _) => self.on_response(process, held, &frame, line).await,
        }
    }

    /// What the turn recorded so far (the runner's mode), taken.
    fn take_recorded(&self) -> Vec<Recorded> {
        self.recorded
            .lock()
            .map(|mut r| std::mem::take(&mut *r))
            .unwrap_or_default()
    }

    /// The end of a turn whose process ended (`report`; `None`: it was not seen to end) and whose stdin is closed:
    /// moved to exec, or its verdict with what it records.
    async fn conclude(
        mut self,
        report: Option<crate::process::ExitReport>,
        held: &mut Vec<Steer>,
    ) -> Result<Drove, PersistError> {
        // Once handed to the stdin writer a steer may have reached Codex. Even a matching userMessage item
        // cannot replace the correlated RPC answer (items are matched by text). Never offer it for blind retry.
        for (_, what) in self.conn.pending.drain() {
            if let Pending::Steer(st) = what {
                if let Some(store) = self.store {
                    soft_move(
                        store,
                        &self.attempt.attempt_id,
                        &st.input_id,
                        InputState::Queued,
                        InputState::Rejected,
                        Some("UNKNOWN_DELIVERY".into()),
                    )
                    .await?;
                }
                let _ = st.reply.send(SteerReceipt::Rejected {
                    reason: "UNKNOWN_DELIVERY".into(),
                });
            }
        }
        let logs_incomplete = report.as_ref().is_none_or(|r| {
            r.stdout.error.is_some() || r.stderr.error.is_some() || !r.stdout.eof || !r.stderr.eof
        });
        // A refused handshake moves the turn to exec only when nothing ranked above a refused request in ADR-012 §3
        // happened: a cancel, a frame too large, the deadline, a raw log cut short (M1R-02); and never once the
        // handshake's answer decided the turn's failure (a refused initialize, the re-check before the first input:
        // docs/adr/ADR-030.md decision 9, M2T15R-02).
        let degrade = self.degrade.clone().filter(|_| {
            !self.cancelled
                && !self.too_large
                && !self.deadline
                && !logs_incomplete
                && self.failure.is_none()
        });
        // The runner has no exec fallback in this Attempt, so return its never-submitted held requests.
        // The legacy store-backed run retains them for its exec fallback's CapabilityUnsupported replies.
        if self.store.is_none() || degrade.is_none() {
            for st in held.drain(..) {
                let _ = st.reply.send(SteerReceipt::NotNow);
            }
        }
        if let Some(reason) = degrade {
            return Ok(Drove::Degrade(Box::new(Degraded {
                reason,
                report,
                recorded: self.take_recorded(),
            })));
        }
        // This thread's notifications still waiting for a turn that was never confirmed: a tool among them may have
        // acted.
        if !self.early.is_empty() {
            let early = std::mem::take(&mut self.early);
            let started: Vec<Value> = early
                .iter()
                .filter(|e| e.method == "item/started")
                .map(|e| e.frame["params"]["item"].clone())
                .collect();
            if started
                .iter()
                .any(|i| !is_text_item(i["type"].as_str().unwrap_or_default()))
            {
                self.tool_started = true;
            }
            self.event(
                "unconfirmed-turn",
                ProducedEventKind::AdapterDiagnostic,
                json!({"reason": "notifications of this thread for a turn never confirmed",
                       "methods": early.iter().map(|e| e.method.clone()).collect::<Vec<_>>(),
                       "items_started": started.iter().map(|i| json!({"id": i["id"], "type": i["type"]})).collect::<Vec<_>>()}),
            )
            .await?;
        }
        if logs_incomplete && let Some(r) = &report {
            self.event(
                "raw-log-incomplete",
                ProducedEventKind::AdapterDiagnostic,
                json!({"reason": "RAW_LOG_INCOMPLETE",
                       "stdout": {"eof": r.stdout.eof, "error": r.stdout.error},
                       "stderr": {"eof": r.stderr.eof, "error": r.stderr.error}}),
            )
            .await?;
        }
        let exit = report.as_ref().and_then(|r| r.status);
        let (state, failure) = verdict(&Ending {
            cancelled: self.cancelled,
            too_large: self.too_large,
            deadline: self.deadline,
            logs_incomplete,
            failure: self.failure.as_deref(),
            status: self.status.as_deref(),
            error: self.error.as_ref(),
            auth_hint: false,
            tool_started: self.tool_started,
            exit_matters: false,
            exit,
        });
        // A turn that failed on a usage or rate limit: when the windows codex reported used up lift.
        let limited = matches!(
            self.error
                .as_ref()
                .and_then(|e| e["codexErrorInfo"].as_str()),
            Some("usageLimitExceeded" | "rateLimitExceeded")
        );
        let retry_at = if state == AttemptState::Failed
            && self.failure.is_none()
            && !self.cancelled
            && !self.too_large
            && !self.deadline
            && !logs_incomplete
            && self.status.as_deref() == Some("failed")
            && limited
        {
            self.limits.lifts(self.model.as_deref())
        } else {
            None
        };
        if self.status.as_deref() == Some("failed") {
            let reason = failure_of(self.error.as_ref(), false);
            self.event(
                "turn-failed",
                ProducedEventKind::AdapterTurnFailed,
                json!({"status": self.status, "error": self.error,
                       "blocked_reason": (reason == "BLOCKED_AUTH").then_some("BLOCKED_AUTH"),
                       "retry": if reason == "TRANSIENT_EXTERNAL" { "transient" } else { "none" }}),
            )
            .await?;
        }
        self.finish_usage(report.as_ref());
        let recorded = self.take_recorded();
        Ok(Drove::Ended(Box::new(Driven {
            state,
            failure,
            running: self.running,
            cancelled: self.cancelled,
            items: self.counters.get("item").copied().unwrap_or(0),
            unknown_events: self.counters.get("unknown").copied().unwrap_or(0),
            thread_id: self.thread_id,
            turn_id: self.turn_id,
            model: self.model,
            usage: self.usage,
            status: self.status,
            reply: self.reply,
            pid: self.pid,
            report,
            recorded,
            changed: self.changed,
            retry_at,
        })))
    }
}

/// The raw log files of an App Server turn.
pub(super) fn logs(turn: &Turn) -> (std::path::PathBuf, std::path::PathBuf) {
    (
        turn.logs.join("app-server.stdout.jsonl"),
        turn.logs.join("app-server.stderr.log"),
    )
}

/// The process settings of an App Server turn: its own ends stop hard, no deadline (the turn's is watched here).
pub(super) fn config(turn: &Turn) -> Config {
    let (stdout, stderr) = logs(turn);
    Config {
        escalation: hard_stop(turn.escalation),
        deadline: None,
        public: turn
            .public
            .as_ref()
            .map(|p| p.for_mode(crate::public_stream::Mode::CodexAppServer)),
        stdout_copy: Some(stdout),
        stderr_copy: Some(stderr),
        skip: Some(SKIP),
        reduce: Some(REDUCE),
        ..Config::default()
    }
}

/// The notifications this adapter reads nothing of and that a long turn can grow past the frame limit (CR-040):
/// `turn/diff/updated`, the turn's whole diff so far.
fn skippable(head: &[u8]) -> Option<&'static str> {
    crate::frame::by_prefix(
        head,
        &[(
            br#"{"method":"turn/diff/updated","params":"#,
            "turn/diff/updated",
        )],
    )
}

/// The frames over the limit an App Server turn skips (CR-040); exec has none.
pub const SKIP: Skip = Skip {
    known: skippable,
    max_length: crate::frame::SKIP_LIMIT,
    watched: None,
};

/// CR-041: native compact JSON prefix, including the item type before its potentially large content.
fn reducible(head: &[u8]) -> Option<&'static str> {
    crate::frame::by_prefix(
        head,
        &[
            (
                br#"{"method":"item/completed","params":{"item":{"type":"commandExecution","#,
                "commandExecution",
            ),
            (
                br#"{"method":"item/completed","params":{"item":{"type":"fileChange","#,
                "fileChange",
            ),
            (
                br#"{"method":"item/started","params":{"item":{"type":"fileChange","#,
                "fileChange",
            ),
        ],
    )
}

pub const REDUCE: Skip = Skip {
    known: reducible,
    max_length: crate::frame::SKIP_LIMIT,
    watched: Some(crate::frame::Watched {
        kind: "commandExecution",
        path: ["params", "item", "aggregatedOutput"],
    }),
};

pub(super) async fn run(
    store: &Store,
    attempt: &AttemptRef,
    turn: &Turn,
    help: &str,
    cancel: &CancelLatch,
    steers: &mut mpsc::Receiver<Steer>,
    held: &mut Vec<Steer>,
) -> Result<End, AdapterError> {
    use AttemptState::*;
    let (stdout, stderr) = logs(turn);
    let args = match app_server_args(help) {
        Ok(args) => args,
        Err(super::Blocked(why)) => return Ok(End::Degrade(why)),
    };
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
    let drove = match drive(
        Some(store),
        attempt,
        turn,
        &mut process,
        Stop::Latch(cancel),
        steers,
        held,
        None,
        &mut Watch::new(None),
        Observer::default(),
        judges(turn),
    )
    .await?
    {
        Drove::Degrade(degraded) => return Ok(End::Degrade(degraded.reason)),
        Drove::Ended(drove) => *drove,
    };
    let state = finish(
        store,
        attempt,
        if drove.running { Running } else { Starting },
        drove.state,
        AttemptFacts {
            ended_at: now(),
            resolved_model: drove.model.clone(),
            failure_reason: drove.failure.clone(),
            cancel_requested: Some(drove.cancelled),
            usage: drove.usage.clone(),
            ..AttemptFacts::default()
        },
        cancel,
    )
    .await?;
    let (stdout_sha256, stderr_sha256) = hashes(&stdout, &stderr)?;
    let exit = drove.report.as_ref().and_then(|r| r.status);
    Ok(End::Ended(Box::new(Outcome {
        failure: if state == Cancelled {
            None
        } else {
            drove.failure
        },
        state,
        mode: Mode::AppServer,
        args,
        native_session: drove.thread_id,
        turn_id: drove.turn_id,
        model: drove.model,
        status: drove.status,
        reply: drove.reply,
        exit,
        stdout,
        stderr,
        stdout_sha256,
        stderr_sha256,
        items: drove.items,
        unknown_events: drove.unknown_events,
        degraded: None,
        pid: Some(drove.pid),
        max_buffered: drove.report.as_ref().map(|r| r.stdout.max_buffered),
        steps: drove.report.map(|r| r.steps).unwrap_or_default(),
    })))
}

/// How an App Server turn's drive ended: moved to exec (the handshake refused, before anything ranked above it), or
/// over with its verdict.
pub(super) enum Drove {
    /// Boxed: an exit report is large (clippy::large_enum_variant).
    Degrade(Box<Degraded>),
    Ended(Box<Driven>),
}

/// An App Server turn moved to exec: why, how its process ended, and what it recorded until then.
pub(super) struct Degraded {
    pub(super) reason: String,
    pub(super) report: Option<crate::process::ExitReport>,
    /// What the turn saw, in the runner's mode (the direct mode wrote it to the store).
    pub(super) recorded: Vec<Recorded>,
}

/// What an App Server turn showed, and the adapter's verdict.
pub(super) struct Driven {
    pub(super) state: AttemptState,
    pub(super) failure: Option<String>,
    pub(super) running: bool,
    pub(super) cancelled: bool,
    pub(super) thread_id: Option<String>,
    pub(super) turn_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) usage: Option<Value>,
    pub(super) status: Option<String>,
    pub(super) reply: Option<String>,
    pub(super) items: usize,
    pub(super) unknown_events: usize,
    pub(super) pid: u32,
    pub(super) report: Option<crate::process::ExitReport>,
    /// What the turn saw, in the runner's mode (the direct mode wrote it to the store).
    pub(super) recorded: Vec<Recorded>,
    /// What its re-check before the first input found changed (docs/adr/ADR-030.md decision 9).
    pub(super) changed: Option<Changed>,
    /// When the limit the turn failed on lifts ([`RateLimits`]).
    pub(super) retry_at: Option<std::time::SystemTime>,
}

/// Drive one App Server turn on `process` until it ended: the handshake, the thread, the turn, its notifications and
/// requests, a cancel from `stop`. `preamble` is written first (the runner's mode: the gate's `go`). With no store
/// (the runner's mode) nothing is written and the turn's events come back with it, each diagnostic shown to
/// `observer` as it is collected. `watch`'s expectation is re-checked before thread/start, and while the turn runs as
/// it is due.
#[allow(clippy::too_many_arguments)]
pub(super) async fn drive(
    store: Option<&Store>,
    attempt: &AttemptRef,
    turn: &Turn,
    process: &mut Process,
    stop: Stop<'_>,
    steers: &mut mpsc::Receiver<Steer>,
    held: &mut Vec<Steer>,
    preamble: Option<Vec<u8>>,
    watch: &mut Watch,
    observer: Observer,
    judged: bool,
) -> Result<Drove, AdapterError> {
    let (lines, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
    if let Some(preamble) = preamble {
        let _ = lines.send(preamble);
    }
    let input = process.take_stdin();
    let mut writer = tokio::spawn(async move {
        let mut input = input.ok_or_else(|| std::io::Error::other("no stdin pipe"))?;
        while let Some(line) = queue.recv().await {
            input.write_all(&line).await?;
        }
        input.shutdown().await
    });
    let mut s = State::new(
        store,
        attempt,
        turn,
        lines,
        process.pid(),
        stop.is_native(),
        stop.requested_now(),
    );
    // The running driver need not retain a Publisher to remember its stream's admission (FLAKE25-R-150).
    s.judged = judged;
    s.observer = observer;
    s.expect = watch.expect().cloned();
    s.conn.request(Pending::Initialize, requests::initialize);
    let handshake_until = Instant::now() + turn.handshake_timeout;
    let deadline_at = turn.deadline.map(|d| Instant::now() + d);
    s.deadline_at = deadline_at;
    let (mut steers_open, mut written) = (true, false);
    if s.cancelled {
        s.begin_stop(Some(process));
    }
    let report = loop {
        let event = tokio::select! {
            biased;
            () = stop.requested(), if !s.cancelled => {
                s.cancelled = true;
                s.begin_stop(Some(process));
                continue;
            }
            // A re-check that is due comes before output (the same branch wakes an idle loop for it).
            () = watch.due(), if watch.on() => {
                for (key, payload) in watch.check() {
                    s.event(&key, ProducedEventKind::AdapterDiagnostic, payload)
                        .await?;
                }
                continue;
            }
            _ = tokio::time::sleep_until(at(deadline_at)), if deadline_at.is_some() && !s.deadline => {
                s.deadline = true;
                s.begin_stop(Some(process));
                continue;
            }
            _ = tokio::time::sleep_until(handshake_until), if s.conn.awaiting_initialize() => {
                s.degrade = Some(format!("initialize did not answer within {:?}", turn.handshake_timeout));
                s.close_gently();
                continue;
            }
            _ = tokio::time::sleep_until(at(s.stop_at)), if s.stop_at.is_some() && !s.stopped => {
                s.hard_stop(Some(process));
                continue;
            }
            result = &mut writer, if !written => {
                written = true;
                // stdin failed while we still had something to say: the protocol is broken.
                let failed = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(e) => Some(e.to_string()),
                };
                // codex can no longer be told anything (it closed stdin or is gone): stop it. The stream's end decides
                // the outcome, so a tool that had started still makes it UNKNOWN_EFFECT.
                if let Some(e) = failed.filter(|_| s.conn.open()) {
                    s.diagnostic(json!({"reason": "stdin failed", "error": e})).await?;
                    s.hard_stop(Some(process));
                }
                continue;
            }
            steer = steers.recv(), if steers_open => {
                match steer {
                    None => steers_open = false,
                    Some(st) if s.phase == Phase::Active && s.conn.open() && !s.interrupted => s.send_steer(st),
                    Some(st) if s.phase < Phase::Active && s.degrade.is_none() && !s.stopped => held.push(st),
                    Some(st) => {
                        let _ = st.reply.send(SteerReceipt::NotNow);
                    }
                }
                continue;
            }
            event = process.next_judged() => event,
        };
        let (event, verdict, routing) = match event {
            Some((event, verdict, routing)) => (Some(event), verdict, routing),
            None => (None, None, Routing::default()),
        };
        let line = match event {
            Some(Event::Frame(Frame::Line(bytes) | Frame::Partial(bytes))) => bytes,
            Some(Event::Frame(Frame::Reduced {
                line,
                original,
                provenance: _,
            })) => {
                let n = s.next("reduced");
                let mut payload = crate::adapter::skipped_frame(&original);
                payload["reason"] = json!("known item strings truncated");
                s.event(
                    &format!("frame-reduced-{n}"),
                    ProducedEventKind::AdapterDiagnostic,
                    payload,
                )
                .await?;
                line
            }
            Some(Event::Frame(Frame::TooLarge(refused))) => {
                s.too_large = true;
                s.hard_stop(Some(process));
                s.event(
                    "frame-too-large",
                    ProducedEventKind::AdapterDiagnostic,
                    json!({"reason": "PROTOCOL_FRAME_TOO_LARGE",
                           "length": refused.length, "prefix_sha256": refused.prefix_sha256,
                           "head": String::from_utf8_lossy(&refused.head)}),
                )
                .await?;
                continue;
            }
            Some(Event::Frame(Frame::Skipped(skipped))) => {
                s.skipped += 1;
                let key = format!("frame-skipped-{}", s.skipped);
                s.event(
                    &key,
                    ProducedEventKind::AdapterDiagnostic,
                    crate::adapter::skipped_frame(&skipped),
                )
                .await?;
                continue;
            }
            Some(Event::Exit(report)) => break Some(*report),
            None => break None,
        };
        s.on_line(Some(process), held, &line, verdict, routing)
            .await?;
    };
    s.conn.close();
    // The process has exited: whatever is left to write goes nowhere, so the writer is not waited for.
    if !written {
        writer.abort();
    }
    Ok(s.conclude(report, held).await?)
}

/// Replay `bytes` (the App Server's stdout, with the host's cancel where [`crate::adapter::REPLAY_CANCEL`] stands)
/// through this transport's own judging as the runner's mode drives `turn`, no process started (docs/adr/ADR-030.md
/// decision 10): see [`Replayed`]. What the turn writes goes nowhere; an initialize the App Server refuses as unknown
/// ends it as the runner's mode does (FAILED, CAPABILITY_UNSUPPORTED).
pub(super) fn replay(bytes: &[u8], turn: &Turn) -> Replayed {
    match drove(bytes, turn) {
        Ok(Drove::Ended(driven)) => Replayed {
            state: driven.state,
            failure: driven.failure,
            unknown_events: driven.unknown_events,
        },
        Ok(Drove::Degrade(_)) => Replayed {
            state: AttemptState::Failed,
            failure: Some("CAPABILITY_UNSUPPORTED".to_owned()),
            unknown_events: 0,
        },
        Err(why) => crate::adapter::unreplayable(&why),
    }
}

/// Replay a recorded App Server turn as the runner's mode drives `turn` (its launch from the recorded observations,
/// docs/adr/ADR-032.md design correction 7 item 2), the process's end as `observed` recorded it: the adapter's facts
/// and every message it wrote, built from the launch alone (initialize; `initialized` and the thread request once
/// initialize is answered; turn/start once the thread request is; server requests answered headless).
pub(super) fn replay_facts(
    bytes: &[u8],
    turn: &Turn,
    observed: &crate::observed::Observed,
) -> crate::observed::ReplayFacts {
    use crate::observed::ReplayFacts;
    let attempt = AttemptRef {
        attempt_id: "replay".to_owned(),
        session_id: "replay".to_owned(),
        role: String::new(),
        agent_version: String::new(),
    };
    let (lines, mut written) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut s = State::new(None, &attempt, turn, lines, 0, true, false);
    s.exclude_turns = observed.codex.as_ref().is_some_and(|c| c.exclude_turns);
    s.conn.request(Pending::Initialize, requests::initialize);
    let mut held = Vec::new();
    let mut judge = Judge::of(turn);
    let mut seq = 0;
    for step in crate::adapter::replay_steps(bytes) {
        match step {
            Replay::Cancel if !s.cancelled => {
                s.cancelled = true;
                s.begin_stop(None);
            }
            Replay::Cancel => {}
            Replay::Frame(line) => {
                let routing = Routing {
                    seq: Some(seq),
                    ask: None,
                };
                seq += 1;
                match crate::adapter::at_once(s.on_line(
                    None,
                    &mut held,
                    &line,
                    judge.line(&line),
                    routing,
                )) {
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
    let thread_result = s.thread_result.clone();
    s.conn.close();
    let drove = match crate::adapter::at_once(
        s.conclude(Some(crate::observed::exit_report(observed)), &mut held),
    ) {
        Some(Ok(drove)) => drove,
        Some(Err(e)) => return ReplayFacts::failed(format!("REPLAY_INCOMPLETE: {e}")),
        None => return ReplayFacts::failed("REPLAY_INCOMPLETE: the judging waited".to_owned()),
    };
    let mut sent = Vec::new();
    while let Ok(line) = written.try_recv() {
        sent.push(serde_json::from_slice(&line).unwrap_or(Value::Null));
    }
    match drove {
        Drove::Ended(driven) => ReplayFacts {
            state: driven.state,
            failure: driven.failure,
            final_text: driven.reply,
            native_session: driven.thread_id.clone(),
            thread: driven.thread_id,
            turn: driven.turn_id,
            thread_result,
            recorded: driven.recorded,
            sent: Some(sent),
        },
        // The runner's mode ends a degraded turn FAILED (CAPABILITY_UNSUPPORTED): no second process within it.
        Drove::Degrade(degraded) => ReplayFacts {
            recorded: degraded.recorded,
            sent: Some(sent),
            ..ReplayFacts::failed(format!("CAPABILITY_UNSUPPORTED: {}", degraded.reason))
        },
    }
}

/// `bytes` through this transport's own judging as the runner's mode drives `turn`, no process started: how the turn
/// ended, or why it could not be judged.
pub(super) fn drove(bytes: &[u8], turn: &Turn) -> Result<Drove, String> {
    let mut judge = Judge::of(turn);
    drove_judged(bytes, turn, |line| judge.line(line))
}

/// [`drove`] with each line's verdict from `verdict` (the replay's [`Judge`]; in a unit test, the stdout reader's own,
/// DC-S2BP-ONE-VERDICT).
pub(super) fn drove_judged(
    bytes: &[u8],
    turn: &Turn,
    verdict: impl FnMut(&[u8]) -> Option<Verdict>,
) -> Result<Drove, String> {
    drove_routed(bytes, turn, verdict, |_, _| None)
}

fn drove_routed(
    bytes: &[u8],
    turn: &Turn,
    mut verdict: impl FnMut(&[u8]) -> Option<Verdict>,
    mut ask: impl FnMut(u64, &mut State<'_>) -> Option<tokio::sync::oneshot::Sender<Grant>>,
) -> Result<Drove, String> {
    let mut seq = 0;
    let attempt = AttemptRef {
        attempt_id: "replay".to_owned(),
        session_id: "replay".to_owned(),
        role: String::new(),
        agent_version: String::new(),
    };
    let (lines, _written) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut s = State::new(None, &attempt, turn, lines, 0, true, false);
    s.conn.request(Pending::Initialize, requests::initialize);
    let mut held = Vec::new();
    for step in crate::adapter::replay_steps(bytes) {
        match step {
            Replay::Cancel if !s.cancelled => {
                s.cancelled = true;
                s.begin_stop(None);
            }
            Replay::Cancel => {}
            Replay::Frame(line) => {
                let verdict = verdict(&line);
                let routing = Routing {
                    seq: Some(seq),
                    ask: ask(seq, &mut s),
                };
                seq += 1;
                match crate::adapter::at_once(s.on_line(None, &mut held, &line, verdict, routing)) {
                    Some(Ok(())) => {}
                    Some(Err(e)) => return Err(e.to_string()),
                    None => return Err("the judging waited".to_owned()),
                }
            }
        }
    }
    s.conn.close();
    match crate::adapter::at_once(s.conclude(Some(crate::adapter::replayed_exit()), &mut held)) {
        Some(Ok(drove)) => Ok(drove),
        Some(Err(e)) => Err(e.to_string()),
        None => Err("the judging waited".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_017_02_handshake_degrade_returns_never_sent_steers() {
        let attempt = AttemptRef {
            attempt_id: "attempt".into(),
            session_id: "session".into(),
            role: "developer".into(),
            agent_version: String::new(),
        };
        let turn = super::super::replay_turn();
        let (lines, _written) = mpsc::unbounded_channel::<Vec<u8>>();
        let mut state = State::new(None, &attempt, &turn, lines, 0, true, false);
        state.degrade = Some("initialize: method not found".into());
        state.conn.close();
        let (reply, mut received) = tokio::sync::oneshot::channel();
        let mut held = vec![Steer {
            input_id: "never-sent".into(),
            text: "steer".into(),
            expected_turn: None,
            reply,
        }];
        assert!(matches!(
            state
                .conclude(Some(crate::adapter::replayed_exit()), &mut held)
                .await,
            Ok(Drove::Degrade(_))
        ));
        assert_eq!(received.try_recv(), Ok(SteerReceipt::NotNow));
        assert!(held.is_empty());
    }

    #[tokio::test]
    async fn a_failure_decided_on_the_handshakes_answer_is_no_degrade() {
        // M2T15R-02 (docs/adr/ADR-030.md decision 9, "首个输入之前的再核对"): a turn whose handshake answer decided its
        // failure (the re-check's COMPAT_UNVERIFIED, a refused initialize) ends with that verdict even if a degrade was
        // also set; a degrade alone still moves the turn to exec. Red before the fix: Degrade.
        let attempt = AttemptRef {
            attempt_id: "attempt".to_owned(),
            session_id: "session".to_owned(),
            role: String::new(),
            agent_version: String::new(),
        };
        let turn = super::super::replay_turn();
        let concluded = |failure: Option<&str>| {
            let (lines, _written) = mpsc::unbounded_channel::<Vec<u8>>();
            let mut s = State::new(None, &attempt, &turn, lines, 0, true, false);
            s.degrade = Some("initialize did not answer within 1s".to_owned());
            s.failure = failure.map(str::to_owned);
            s.conn.close();
            crate::adapter::at_once(
                s.conclude(Some(crate::adapter::replayed_exit()), &mut Vec::new()),
            )
        };
        for failure in [crate::adapter::COMPAT_UNVERIFIED, "initialize: boom"] {
            match concluded(Some(failure)) {
                Some(Ok(Drove::Ended(driven))) => assert_eq!(
                    (driven.state, driven.failure.as_deref()),
                    (AttemptState::Failed, Some(failure))
                ),
                Some(Ok(Drove::Degrade(d))) => panic!("{failure}: degraded ({})", d.reason),
                _ => panic!("{failure}: not concluded"),
            }
        }
        assert!(matches!(concluded(None), Some(Ok(Drove::Degrade(_)))));
    }

    /// The provider-fault recording `case` of codex 0.166.0 (tests/fixtures/protocol/_provider-faults, record_faults.py):
    /// its App Server frames and its meta.json.
    fn fault(case: &str) -> (Vec<Value>, Value) {
        let dir = format!(
            "{}/../../tests/fixtures/protocol/_provider-faults/codex/0.166.0/{case}",
            env!("CARGO_MANIFEST_DIR")
        );
        let frames = std::fs::read_to_string(format!("{dir}/stdout.jsonl"))
            .expect("stdout.jsonl")
            .lines()
            .map(|l| serde_json::from_str(l).expect("frame"))
            .collect();
        let meta = serde_json::from_str(
            &std::fs::read_to_string(format!("{dir}/meta.json")).expect("meta.json"),
        )
        .expect("meta");
        (frames, meta)
    }

    /// `frames` judged as the runner's mode drives a turn: its verdict and when its limit lifts.
    fn judged(frames: &[Value]) -> (AttemptState, Option<std::time::SystemTime>) {
        let bytes: Vec<u8> = frames
            .iter()
            .flat_map(|f| format!("{f}\n").into_bytes())
            .collect();
        match drove(&bytes, &super::super::replay_turn()) {
            Ok(Drove::Ended(driven)) => (driven.state, driven.retry_at),
            Ok(Drove::Degrade(d)) => panic!("degraded: {}", d.reason),
            Err(e) => panic!("not judged: {e}"),
        }
    }

    fn at(secs: u64) -> Option<std::time::SystemTime> {
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
    }

    /// The recorded usage-limit turn with its account/rateLimits/updated frames replaced by `limits` (each a
    /// rateLimits object) and its turn error's codexErrorInfo by `info`.
    fn usage_limit_with(limits: &[Value], info: Value) -> Vec<Value> {
        let (frames, _) = fault("app-server-fault-usage-limit");
        let mut out = Vec::new();
        for mut f in frames {
            if f["method"] == "account/rateLimits/updated" {
                for l in limits {
                    out.push(json!({"method": "account/rateLimits/updated", "params": {"rateLimits": l}}));
                }
                continue;
            }
            if f["method"] == "turn/completed" {
                f["params"]["turn"]["error"]["codexErrorInfo"] = info.clone();
            }
            out.push(f);
        }
        out
    }

    fn window(used: i64, resets_at: Value) -> Value {
        json!({"usedPercent": used, "windowDurationMins": 300, "resetsAt": resets_at})
    }

    #[test]
    fn the_recorded_usage_limit_says_when_it_lifts_and_a_recorded_retry_after_does_not() {
        // M2T07R-256 (REQ-042 behaviour 1): the exhausted window's resetsAt of account/rateLimits/updated is when the
        // usage limit that failed the turn lifts; a 429 or 503 Retry-After codex waited itself reaches no frame.
        let (frames, meta) = fault("app-server-fault-usage-limit");
        let sent = meta["provider"]["requests"][0]["headers"]["x-codex-primary-reset-at"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .expect("the reset sent");
        assert_eq!(judged(&frames), (AttemptState::Failed, at(sent)));
        for case in [
            "app-server-fault-429-retry-after",
            "app-server-fault-503-retry-after",
        ] {
            assert_eq!(
                judged(&fault(case).0),
                (AttemptState::Failed, None),
                "{case}"
            );
        }
    }

    #[test]
    fn only_an_exhausted_window_of_a_limit_failure_says_when() {
        let exhausted = json!({"limitId": "codex", "primary": window(100, json!(2_000)),
                               "secondary": window(40, json!(9_000))});
        let limit = json!("usageLimitExceeded");
        assert_eq!(
            judged(&usage_limit_with(
                std::slice::from_ref(&exhausted),
                limit.clone()
            ))
            .1,
            at(2_000)
        );
        assert_eq!(
            judged(&usage_limit_with(
                std::slice::from_ref(&exhausted),
                json!("rateLimitExceeded")
            ))
            .1,
            at(2_000)
        );
        // A sparse update keeps what an earlier one said (a null window clears nothing).
        let sparse =
            json!({"limitId": "codex", "primary": null, "secondary": window(40, json!(9_500))});
        assert_eq!(
            judged(&usage_limit_with(
                &[exhausted.clone(), sparse],
                limit.clone()
            ))
            .1,
            at(2_000)
        );
        // Every used-up window of the failing quota has to lift: the latest reset of them.
        let both = json!({"limitId": "codex", "primary": window(100, json!(2_000)),
                          "secondary": window(100, json!(9_000))});
        assert_eq!(
            judged(&usage_limit_with(
                std::slice::from_ref(&both),
                limit.clone()
            ))
            .1,
            at(9_000)
        );
        // A window that is not used up, or no update at all, says nothing.
        let partial = json!({"limitId": "codex", "primary": window(99, json!(2_000))});
        assert_eq!(judged(&usage_limit_with(&[partial], limit.clone())).1, None);
        assert_eq!(judged(&usage_limit_with(&[], limit.clone())).1, None);
        // Not a limit failure.
        assert_eq!(
            judged(&usage_limit_with(
                std::slice::from_ref(&exhausted),
                json!("serverOverloaded")
            )),
            (AttemptState::Failed, None)
        );
        assert_eq!(
            judged(&usage_limit_with(
                &[exhausted],
                json!({"responseTooManyFailedAttempts": {"httpStatusCode": 429}})
            ))
            .1,
            None
        );
    }

    /// The recorded usage-limit turn as [`usage_limit_with`], its thread's model (thread/start's answer) taken away.
    fn without_model(mut frames: Vec<Value>) -> Vec<Value> {
        for f in &mut frames {
            if f["id"] == 1 && f["result"].get("model").is_some() {
                f["result"]["model"] = Value::Null;
            }
        }
        frames
    }

    #[test]
    fn the_reset_is_that_of_the_quota_the_turn_failed_on() {
        // RA-01 (M2T07R-256 review): only the quotas that apply to the turn count: the account's own (no model slug)
        // and one whose normalModelSlug is the thread's model (gpt-fake-5 in the recording); another model's quota is
        // unrelated, whatever it says. Where the failing quota cannot be told, there is no reset (full jitter).
        let limit = json!("usageLimitExceeded");
        let account = json!({"limitId": "codex", "primary": window(100, json!(120))});
        let other_model = |reset: Value| json!({"limitId": "codex_other", "normalModelSlug": "gpt-other", "primary": window(100, reset)});
        // An unrelated model's later reset does not win (Codex's probe: T+120 against T+86400) ...
        assert_eq!(
            judged(&usage_limit_with(
                &[account.clone(), other_model(json!(86_400))],
                limit.clone()
            ))
            .1,
            at(120)
        );
        // ... nor does its used-up window without a reset suppress the account's.
        assert_eq!(
            judged(&usage_limit_with(
                &[account.clone(), other_model(Value::Null)],
                limit.clone()
            ))
            .1,
            at(120)
        );
        // Another model's quota alone says nothing about this turn.
        assert_eq!(
            judged(&usage_limit_with(
                &[other_model(json!(86_400))],
                limit.clone()
            ))
            .1,
            None
        );
        // The thread's own model quota alone applies. With the account's used up too there are two candidates, and
        // which one failed the turn cannot be told: none (design correction rule 1; RA-01's "both have to lift" was
        // the wrong expectation).
        let own_model = json!({"limitId": "codex_fake", "normalModelSlug": "gpt-fake-5",
                               "primary": window(100, json!(500))});
        assert_eq!(
            judged(&usage_limit_with(
                std::slice::from_ref(&own_model),
                limit.clone()
            ))
            .1,
            at(500)
        );
        assert_eq!(
            judged(&usage_limit_with(
                &[account.clone(), own_model.clone()],
                limit.clone()
            ))
            .1,
            None
        );
        // Two quotas of the account's own kind used up: which one failed the turn cannot be told.
        let second = json!({"limitId": "codex_second", "primary": window(100, json!(86_400))});
        assert_eq!(
            judged(&usage_limit_with(&[account.clone(), second], limit.clone())).1,
            None
        );
        // With the thread's model unknown, a model quota used up cannot be placed: no reset; the account's alone
        // still applies.
        assert_eq!(
            judged(&without_model(usage_limit_with(
                &[account.clone(), own_model],
                limit.clone()
            )))
            .1,
            None
        );
        assert_eq!(
            judged(&without_model(usage_limit_with(
                std::slice::from_ref(&account),
                limit
            )))
            .1,
            at(120)
        );
    }

    #[test]
    fn a_quota_of_unknown_attribution_gives_no_reset() {
        // RA-100 (M2T07R-256 review round 2; design correction rule 1): a quota is the account's only as limitId
        // `codex` with no model ever reported, and the thread's model's only by its (merged) normalModelSlug. A sparse
        // update that leaves the slug out proves neither, so a used-up quota so reported makes the reset unknown.
        let limit = json!("usageLimitExceeded");
        let own_model = json!({"limitId": "codex_fake", "normalModelSlug": "gpt-fake-5",
                               "primary": window(100, json!(120))});
        let unknown = json!({"limitId": "codex_x", "primary": window(100, json!(86_400))});
        // Codex's probes: the active model's T+120 and an unidentified T+86400; the unidentified one alone.
        assert_eq!(
            judged(&usage_limit_with(
                &[own_model.clone(), unknown.clone()],
                limit.clone()
            ))
            .1,
            None
        );
        assert_eq!(
            judged(&usage_limit_with(
                std::slice::from_ref(&unknown),
                limit.clone()
            ))
            .1,
            None
        );
        // A slug reported once is kept by a later sparse update of the same limit.
        let earlier = json!({"limitId": "codex_fake", "normalModelSlug": "gpt-fake-5",
                             "primary": window(40, json!(500))});
        let sparse = json!({"limitId": "codex_fake", "primary": window(100, json!(500))});
        assert_eq!(
            judged(&usage_limit_with(&[earlier, sparse], limit.clone())).1,
            at(500)
        );
        // `codex` that reports a model is that model's quota, not the account's.
        let named = json!({"limitId": "codex", "normalModelSlug": "gpt-other", "primary": window(100, json!(120))});
        assert_eq!(judged(&usage_limit_with(&[named], limit)).1, None);
    }

    #[test]
    fn a_reset_that_is_no_instant_or_a_turn_that_did_not_fail_on_it_says_nothing() {
        for resets_at in [
            json!(0),
            json!(-5),
            json!(1.5),
            json!("2000"),
            json!(null),
            json!(u64::MAX),
        ] {
            let l = json!({"limitId": "codex", "primary": window(100, resets_at.clone())});
            assert_eq!(
                judged(&usage_limit_with(&[l], json!("usageLimitExceeded"))).1,
                None,
                "{resets_at}"
            );
        }
        let exhausted = json!({"limitId": "codex", "primary": window(100, json!(2_000))});
        // A turn that completed after all.
        let mut completed = usage_limit_with(
            std::slice::from_ref(&exhausted),
            json!("usageLimitExceeded"),
        );
        for f in &mut completed {
            if f["method"] == "turn/completed" {
                f["params"]["turn"]["status"] = json!("completed");
                f["params"]["turn"]["error"] = Value::Null;
            }
        }
        assert_eq!(judged(&completed), (AttemptState::Settled, None));
        // A stream cut short before turn/completed.
        let mut cut = usage_limit_with(&[exhausted], json!("usageLimitExceeded"));
        cut.retain(|f| f["method"] != "turn/completed");
        assert_eq!(judged(&cut).1, None);
    }
}

#[cfg(test)]
mod toolstream_c2a {
    //! G1-G12 (except G6) are New-interface (TEST-011-05). Behavioural partners:
    //! process::toolstream_c2a::test_011_05_candidate_reaches_driver_before_its_public_parts
    //! and slice E's E1. Replay raw lines, including duplicates that a Value would erase.

    use super::*;
    use crate::frame::{Uniq, unique_keys};
    use crate::process::Grant;
    use crate::process::toolstream_c2a::{self as reader, START};
    use tokio::sync::oneshot;

    const INIT: &str = r#"{"id":0,"result":{}}"#;
    const THREAD: &str = r#"{"id":1,"result":{"thread":{"id":"T"}}}"#;
    const TURN: &str = r#"{"id":2,"result":{"turn":{"id":"U"}}}"#;
    const END: &str = r#"{"method":"turn/completed","params":{"threadId":"T","turn":{"id":"U","status":"completed"}}}"#;
    const DONE: &str = r#"{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"X"},"threadId":"T","turnId":"U"}}"#;

    use crate::public_stream::{MergeWindow, WindowSink};
    use std::sync::{Arc, Mutex};
    #[derive(Debug, Default)]
    struct Counts(Mutex<Vec<MergeWindow>>);
    impl WindowSink for Counts {
        fn record(&self, w: MergeWindow) {
            self.0.lock().unwrap().push(w);
        }
    }

    fn commentary() -> [Value; 3] {
        [
            json!({"method":"item/started","params":{"threadId":"T","turnId":"U","item":{"type":"agentMessage","phase":"commentary","text":"","id":"M"}}}),
            json!({"method":"item/agentMessage/delta","params":{"threadId":"T","turnId":"U","itemId":"M","delta":"hi\n"}}),
            json!({"method":"item/completed","params":{"threadId":"T","turnId":"U","item":{"type":"agentMessage","phase":"commentary","text":"hi\n","id":"M"}}}),
        ]
    }

    #[tokio::test]
    async fn test_015_05_replay_judge_never_logs_again() {
        let log = Arc::new(Counts::default());
        let (mut publisher, receiver) = reader::v2();
        publisher.observe_windows(log.clone());
        let frames = commentary();
        let wire = frames.each_ref().map(Value::to_string).join("\n") + "\n";
        let (_, parts) =
            crate::process::read_stdout_for_test(wire.as_bytes(), publisher, Some(receiver)).await;
        assert!(parts.iter().any(|p| p.text == "hi\n" && p.complete));
        assert_eq!(log.0.lock().unwrap().len(), 1);
        let (mut replay, _receiver) = reader::v2();
        replay.observe_windows(log.clone());
        let mut turn = super::super::replay_turn();
        turn.public = Some(replay);
        for _ in 0..2 {
            let mut judge = Judge::of(&turn);
            let verdicts = frames
                .each_ref()
                .map(|f| judge.line(f.to_string().as_bytes()));
            assert_eq!(verdicts[2], Some(Verdict::Decided));
        }
        assert_eq!(log.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_015_05_closed_queue_stops_observing_but_keeps_judging() {
        let log = Arc::new(Counts::default());
        let (mut publisher, receiver) = reader::v2();
        publisher.observe_windows(log.clone());
        drop(receiver);
        let frames = commentary();
        let wire = frames.each_ref().map(Value::to_string).join("\n") + "\n";
        let (report, frames, _) =
            crate::process::read_stdout_report_for_test(wire.as_bytes(), publisher, None).await;
        assert_eq!(report.public_gap, Some(0));
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[2].1, Some(Verdict::Decided));
        assert!(log.0.lock().unwrap().is_empty());
    }

    fn eligible(seq: u64, start_seq: u64) -> Grant {
        Grant::Eligible {
            seq,
            id: "X".into(),
            start_seq,
        }
    }

    fn refused(seq: u64, why: &'static str) -> Grant {
        Grant::Refused { seq, why }
    }

    // Ask even for lines the reader would never propose. This isolates the driver's
    // own checks, especially the ones the reducer also enforces (e.g. duplicate id).
    fn replay(
        lines: &[&str],
        asks: &[u64],
        mut before: impl FnMut(u64, &mut State<'_>),
    ) -> (Box<Driven>, Vec<Grant>) {
        let mut turn = super::super::replay_turn();
        let (publisher, _receiver) = reader::v2();
        turn.public = Some(publisher);
        let mut judge = Judge::of(&turn);
        let mut answers = Vec::new();
        let result = drove_routed(
            lines.join("\n").as_bytes(),
            &turn,
            |line| judge.line(line),
            |seq, state| {
                before(seq, state);
                asks.contains(&seq).then(|| {
                    let (ask, answer) = oneshot::channel();
                    answers.push(answer);
                    ask
                })
            },
        )
        .expect("replay completed");
        let Drove::Ended(driven) = result else {
            panic!("unexpected degrade")
        };
        assert_eq!(answers.len(), asks.len());
        (
            driven,
            answers
                .into_iter()
                .map(|mut answer| answer.try_recv().expect("driver answered"))
                .collect(),
        )
    }

    fn grants(lines: &[&str], asks: &[u64]) -> Vec<Grant> {
        replay(lines, asks, |_, _| {}).1
    }

    fn one(start: &str, completion: &str) -> Grant {
        grants(&[INIT, THREAD, TURN, start, completion], &[4]).remove(0)
    }

    // TS-C2A-R-100: only the peer is scripted. The stdout reader must get
    // drive's answer to its own ask for the reduced command completion.
    #[tokio::test]
    async fn test_011_05_drive_answers_the_readers_ask() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let frames = dir.path().join("frames.jsonl");
        let requests = dir.path().join("requests.json");
        std::fs::write(
            &frames,
            [INIT, THREAD, TURN, START, &reader::completion("X"), END].join("\n"),
        )?;
        std::fs::write(
            &requests,
            r#"{"0":"initialize","1":"thread/start","2":"turn/start"}"#,
        )?;
        let mut peer = Command::new("python3");
        peer.arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fakes/app_server.py"
        ))
        .arg(frames)
        .arg(requests)
        .arg(dir.path().join("peer"));

        let (publisher, _receiver) = reader::v2();
        let turn = Turn {
            logs: dir.path().to_owned(),
            public: Some(publisher),
            ..super::super::replay_turn()
        };
        let mut process = Process::spawn(
            peer,
            Config {
                deadline: Some(Duration::from_secs(45)),
                ..config(&turn)
            },
            &hoh_core::spawn::Direct::plain(),
            crate::process::InheritedHoh::PlainInheritUnchanged,
        )?;
        let attempt = AttemptRef {
            attempt_id: "attempt".into(),
            session_id: "session".into(),
            role: "developer".into(),
            agent_version: String::new(),
        };
        let (_, mut steers) = mpsc::channel(1);
        let drove = drive(
            None,
            &attempt,
            &turn,
            &mut process,
            Stop::Native(&tokio::sync::Notify::new()),
            &mut steers,
            &mut Vec::new(),
            None,
            &mut Watch::new(None),
            Observer::default(),
            judges(&turn),
        )
        .await?;
        let Drove::Ended(driven) = drove else {
            panic!("unexpected degrade")
        };
        assert_eq!(driven.state, AttemptState::Settled);
        let stdout = driven.report.expect("process exit").stdout;
        assert_eq!(
            stdout.reread_granted, 1,
            "reader refusals: {:?}",
            stdout.reread_refused_by_reason
        );
        assert!(!stdout.reread_refused_by_reason.contains_key("dropped_ask"));
        Ok(())
    }

    // G1
    #[test]
    fn test_011_05_grant_ignores_unsolicited_responses() {
        let t9 = r#"{"id":90,"result":{"thread":{"id":"T9"}}}"#;
        let u9 = r#"{"id":91,"result":{"turn":{"id":"U9"}}}"#;
        let other = DONE.replace("\"T\"", "\"T9\"").replace("\"U\"", "\"U9\"");
        let (driven, answers) = replay(
            &[INIT, t9, u9, THREAD, TURN, t9, u9, START, &other, DONE],
            &[8, 9],
            |seq, state| {
                if seq == 3 {
                    assert!(state.thread_id.is_none() && state.turn_id.is_none());
                }
            },
        );
        assert_eq!(driven.thread_id.as_deref(), Some("T"));
        assert_eq!(driven.turn_id.as_deref(), Some("U"));
        assert_eq!(answers, [refused(8, "not_this_turn"), eligible(9, 7)]);
    }

    // G2
    #[test]
    fn test_011_05_grant_refuses_after_an_error_turn_start() {
        let error = r#"{"id":2,"error":{"message":"no"},"result":{"turn":{"id":"U"}}}"#;
        let (driven, answers) = replay(&[INIT, THREAD, error, START, DONE], &[4], |_, _| {});
        assert!(driven.turn_id.is_none());
        assert_eq!(answers, [refused(4, "not_this_turn")]);
    }

    // G3
    #[test]
    fn test_011_05_grant_refuses_after_termination() {
        let (driven, answers) = replay(&[INIT, THREAD, TURN, START, DONE], &[4], |seq, s| {
            if seq == 2 {
                s.begin_stop(None);
            }
        });
        assert!(driven.turn_id.is_none());
        assert_eq!(answers, [refused(4, "not_this_turn")]);
        assert_eq!(
            grants(&[INIT, THREAD, TURN, START, END, DONE], &[5]),
            [refused(5, "turn_not_active")]
        );
        for case in 0..8 {
            let (_, answers) = replay(&[INIT, THREAD, TURN, START, DONE, END], &[4], |seq, s| {
                if seq == 4 {
                    match case {
                        0 => s.begin_stop(None),
                        1 => s.stopped = true,
                        2 => s.cancelled = true,
                        3 => s.too_large = true,
                        4 => s.deadline = true,
                        5 => s.conn.close(),
                        6 => s.degrade = Some("closing".into()),
                        _ => s.phase = Phase::Done,
                    }
                } else if seq == 5 {
                    // After the answer, let the replay conclude without an exec fallback.
                    s.degrade = None;
                }
            });
            assert_eq!(answers, [refused(4, "turn_not_active")], "case {case}");
        }
    }

    // G4
    #[test]
    fn test_011_05_grant_ignores_a_second_response_with_an_answered_id() {
        let u1 = TURN.replace("\"U\"", "\"U1\"");
        let u2 = TURN.replace("\"U\"", "\"U2\"");
        let first = START.replace("\"U\"", "\"U1\"");
        let second = DONE.replace("\"U\"", "\"U2\"");
        let done = DONE.replace("\"U\"", "\"U1\"");
        let (driven, answers) = replay(
            &[INIT, THREAD, &u1, &u2, &first, &second, &done],
            &[5, 6],
            |_, _| {},
        );
        assert_eq!(driven.turn_id.as_deref(), Some("U1"));
        assert_eq!(answers, [refused(5, "not_this_turn"), eligible(6, 4)]);
    }

    // G5
    #[tokio::test]
    async fn test_011_05_grant_refuses_a_repeated_start_of_another_type() {
        let file = START
            .replace("commandExecution", "fileChange")
            .replace(r#""command":"ls""#, r#""changes":[]"#);
        for (a, b) in [
            (file.as_str(), START),
            (START, file.as_str()),
            (START, START),
        ] {
            assert_eq!(
                grants(&[INIT, THREAD, TURN, a, b, DONE], &[5]),
                [refused(5, "no_unique_start")]
            );
        }
        reader::no_ask(&[&file, START]).await;
    }

    // G7
    #[test]
    fn test_011_05_grant_refuses_a_start_with_a_duplicate_turn_id() {
        let start = START.replace(r#""turnId":"U""#, r#""turnId":"U0","turnId":"U""#);
        assert_eq!(one(&start, DONE), refused(4, "no_unique_start"));
    }

    // G8
    #[test]
    fn test_011_05_grant_refuses_escaped_duplicate_keys() {
        let start = START.replace(r#""turnId":"U""#, r#""turnId":"U0","\u0074urnId":"U""#);
        let done = DONE.replace(r#""id":"X""#, r#""id":"Y","\u0069d":"X""#);
        assert_eq!(one(&start, DONE), refused(4, "no_unique_start"));
        assert_eq!(one(START, &done), refused(4, "duplicate_member"));
        assert_eq!(
            unique_keys(br#"{"a":[{"x":0,"\u0078":1}]}"#),
            Uniq::Duplicate
        );
        assert_eq!(
            unique_keys(br#"[{"x":null},{"x":true},42,1.5,"value"]"#),
            Uniq::Unique
        );
        for (n, expected) in [(64, Uniq::Unique), (65, Uniq::TooComplex)] {
            assert_eq!(
                unique_keys(format!("{}0{}", "[".repeat(n), "]".repeat(n)).as_bytes()),
                expected
            );
        }
        for (n, expected) in [(1024, Uniq::Unique), (1025, Uniq::TooComplex)] {
            let keys = (0..n)
                .map(|i| format!(r#""{i}":0"#))
                .collect::<Vec<_>>()
                .join(",");
            assert_eq!(unique_keys(format!("{{{keys}}}").as_bytes()), expected);
        }
    }

    // G9
    #[test]
    fn test_011_05_grant_refuses_duplicate_item_type_or_id_in_the_completion() {
        for (key, extra) in [("item", "{}"), ("type", "\"fileChange\""), ("id", "\"Y\"")] {
            let member = format!("\"{key}\":");
            let done = DONE.replace(&member, &format!("{member}{extra},{member}"));
            assert_eq!(one(START, &done), refused(4, "duplicate_member"), "{key}");
        }
    }

    // G10
    #[test]
    fn test_011_05_grant_refuses_a_duplicate_member_in_the_scope_responses() {
        let thread = THREAD.replace(r#""thread":"#, r#""thread":{},"thread":"#);
        let turn = TURN.replace(r#""turn":"#, r#""turn":{},"turn":"#);
        for (t, u) in [(&*thread, TURN), (THREAD, &*turn)] {
            assert_eq!(
                grants(&[INIT, t, u, START, DONE], &[4]),
                [refused(4, "scope_not_unique")]
            );
        }
    }

    // G11. R-503: this checks the driver's table. G16 covers the reader's.
    #[tokio::test]
    async fn test_011_05_grant_states_and_invalidation() {
        let (_, answers) = replay(
            &[
                INIT,
                THREAD,
                START,
                TURN,
                DONE,
                DONE,
                &START.replace('X', "Y"),
                END,
                DONE,
            ],
            &[4, 5, 8],
            |seq, s| match seq {
                4 => assert_eq!(s.starts.len(), 1, "replayed early start"),
                5 => assert!(s.starts.is_empty(), "completion consumed X"),
                7 => assert!(s.starts.contains_key("Y")),
                8 => assert!(s.starts.is_empty(), "turn end cleared Y"),
                _ => {}
            },
        );
        assert_eq!(
            answers,
            [
                eligible(4, 2),
                refused(5, "no_unique_start"),
                refused(8, "turn_not_active")
            ]
        );
        assert_eq!(one(START, DONE), eligible(4, 3));
        let (_, answers) = replay(&[INIT, THREAD, TURN, START, DONE], &[4], |seq, s| {
            if seq == 4 {
                s.judged = false;
            }
        });
        assert_eq!(answers, [refused(4, "not_judged")]);
        assert_eq!(one(START, START), refused(4, "not_a_completion"));
        assert_eq!(
            one(START, &DONE.replace("commandExecution", "fileChange")),
            refused(4, "not_a_command")
        );

        for (id, ok) in [("x".repeat(256), true), ("x".repeat(257), false)] {
            let answer = one(&START.replace('X', &id), &DONE.replace('X', &id));
            if ok {
                assert_eq!(
                    answer,
                    Grant::Eligible {
                        seq: 4,
                        id,
                        start_seq: 3
                    }
                );
            } else {
                assert_eq!(answer, refused(4, "no_unique_start"));
            }
        }
        let ids: Vec<_> = (0..64)
            .map(|i| START.replace('X', &format!("y{i}")))
            .collect();
        let mut lines = vec![INIT, THREAD, TURN, START];
        lines.extend(ids.iter().map(String::as_str));
        lines.extend([DONE, END, DONE]);
        let (_, answers) = replay(&lines, &[68], |seq, s| {
            if seq == 68 {
                assert_eq!(s.starts.len(), 64);
                assert!(s.starts_overflow);
            }
            if seq == 70 {
                assert!(!s.starts_overflow && s.starts.is_empty());
            }
        });
        assert_eq!(answers, [refused(68, "no_unique_start")]);
        reader::binding_and_invalidation().await;
    }

    // G12. Prove that the reader proposes both frames. Only the driver knows
    // the scope, including whether this completion will be buffered in early.
    #[tokio::test]
    async fn test_011_05_grant_routes_by_driver_state_not_by_the_normaliser() {
        let other = DONE.replace("\"T\"", "\"other\"");
        assert_eq!(one(START, &other), refused(4, "not_this_turn"));
        assert_eq!(
            grants(&[INIT, THREAD, START, DONE, TURN], &[3]),
            [refused(3, "not_this_turn")]
        );
        reader::proposes_without_scope().await;
    }

    fn usage_total(usage: &Option<Value>) -> Option<f64> {
        usage
            .as_ref()
            .and_then(|u| u.pointer("/total/totalTokens"))
            .and_then(Value::as_f64)
    }

    /// A usage notification: the thread total's `totalTokens` and its input and output together, then the same of `last`.
    fn usage_line(thread: &str, turn: &str, total: [u64; 2], last: [u64; 2]) -> Value {
        let breakdown = |[total, components]: [u64; 2]| {
            json!({"totalTokens": total, "inputTokens": components, "cachedInputTokens": 0,
                   "cacheWriteInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0})
        };
        json!({
            "method": "thread/tokenUsage/updated",
            "params": {
                "threadId": thread,
                "turnId": turn,
                "tokenUsage": {"total": breakdown(total), "last": breakdown(last), "modelContextWindow": 258400}
            }
        })
    }

    /// The notification after a model call. As in every recorded one, the total is its input and output together
    /// (tests/fixtures/protocol/codex: 12 frames of 4 versions).
    fn token_line(thread: &str, turn: &str, total: u64) -> Value {
        usage_line(thread, turn, [total, total], [1, 1])
    }

    fn drove_lines(resume: Option<&str>, lines: &[Value]) -> Result<Option<Value>, String> {
        let mut turn = super::super::replay_turn();
        turn.launch.resume = resume.map(str::to_owned);
        let bytes = lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        match drove(bytes.as_bytes(), &turn)? {
            Drove::Ended(driven) => Ok(driven.usage),
            Drove::Degrade(why) => Err(format!("degraded: {}", why.reason)),
        }
    }

    fn handshake(thread: &str, turn: &str, before: Option<Value>, during: &[Value]) -> Vec<Value> {
        let mut lines = vec![
            json!({"id": 0, "result": {}}),
            json!({"id": 1, "result": {"thread": {"id": thread}, "model": "gpt-6-astra"}}),
        ];
        if let Some(before) = before {
            lines.push(before);
        }
        lines.push(json!({"id": 2, "result": {"turn": {"id": turn}}}));
        lines.extend(during.iter().cloned());
        lines.push(json!({
            "method": "turn/completed",
            "params": {"threadId": thread, "turn": {"id": turn, "status": "completed", "error": null}}
        }));
        lines
    }

    /// BNTK-R-101. Live pair live-20261117T101410Z try-1 (reviewer codex-resume-totals): the
    /// thread total before this attempt's first new turn is 324744, and the attempt ends at
    /// 713484. This attempt's own work is 713484 - 324744 = 388740. Two attempts of one task are
    /// 324744 + 388740 = 713484. Today the second attempt stores the thread total, so the task
    /// sums to 324744 + 713484 = 1038228 and a later task on the same thread counts 713484.
    ///
    /// The protocol fixture app-server-resume is the same shape with recorded frames: line 7 is
    /// total 14642 on the previous turn, before turn/started; line 22 ends at 29314. This
    /// attempt is 29314 - 14642 = 14672.
    #[test]
    fn a_resumed_codex_thread_counts_only_this_attempts_tokens() {
        let thread = "thread-live";
        let first = drove_lines(
            None,
            &handshake(
                thread,
                "turn-1",
                None,
                &[token_line(thread, "turn-1", 324744)],
            ),
        )
        .expect("fresh turn");
        let second = drove_lines(
            Some(thread),
            &handshake(
                thread,
                "turn-2",
                Some(token_line(thread, "turn-1", 324744)),
                &[token_line(thread, "turn-2", 713484)],
            ),
        )
        .expect("resumed turn");
        let first_total = usage_total(&first);
        let second_total = usage_total(&second);
        assert_eq!(
            second_total,
            Some(388_740.0),
            "the second task on this thread counted {second_total:?}; its own work is 713484 - 324744 = 388740"
        );
        let summed = first_total.unwrap_or(0.0) + second_total.unwrap_or(0.0);
        assert_eq!(
            summed, 713_484.0,
            "two attempts of one task counted {summed}; 324744 + 388740 = 713484, not 324744 + 713484 = 1038228"
        );
    }

    /// The recorded app-server-resume stdout: line 7 is total 14642 on the previous turn, before
    /// turn/started; line 22 ends at total 29314. This attempt is 29314 - 14642 = 14672.
    #[test]
    fn a_recorded_resumed_thread_counts_the_new_turns_delta() {
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/protocol/codex/0.166.0/app-server-resume/stdout.jsonl"
        ));
        let mut turn = super::super::replay_turn();
        turn.launch.resume = Some("01a1a3ff-0661-7af2-b012-07f03f3c06dc".to_owned());
        let usage = match drove(fixture.as_bytes(), &turn).expect("fixture judged") {
            Drove::Ended(driven) => driven.usage,
            Drove::Degrade(why) => panic!("fixture degraded: {}", why.reason),
        };
        assert_eq!(
            usage_total(&usage),
            Some(14_672.0),
            "app-server-resume counted {:?}; 29314 - 14642 = 14672",
            usage_total(&usage)
        );
    }

    /// BNTK-R-102. No recording of the ContextWindowExceeded rewrite is in the fixtures or the
    /// review evidence. Synthetic, from the path the review names (codex rust-v0.177.3:
    /// protocol.rs `fill_to_context_window`, session/turn.rs `ContextWindowExceeded`,
    /// session/mod.rs `set_total_tokens_full` then `send_token_count_event`): the thread total
    /// climbs 300000 then 400000, then the notification rewrites it to the window 258400, every
    /// component 0, with `last` max(258400 - 400000, 0) = 0. What the turn used is not known after a
    /// rewrite (DC-TOKACCT T19, which replaces the 400000 of T2): neither 400000 nor 258400.
    #[test]
    fn a_context_window_rewrite_leaves_the_turn_unknown() {
        let thread = "thread-window";
        let usage = drove_lines(
            None,
            &handshake(
                thread,
                "turn-w",
                None,
                &[
                    token_line(thread, "turn-w", 300_000),
                    token_line(thread, "turn-w", 400_000),
                    usage_line(thread, "turn-w", [258_400, 0], [0, 0]),
                ],
            ),
        )
        .expect("window turn");
        assert_eq!(
            usage,
            Some(json!({"native": with_total(fresh_block(thread, None), 258_400)}))
        );
    }

    /// The native block of a turn that ran on `thread` and left it at `at` tokens, its components' sum and its total alike.
    fn block(thread: &str, at: Option<u64>) -> Value {
        json!({"id": thread, "scale": "codex_components", "total_tokens": at, "codex_thread_total": at, "clean_exit": true})
    }

    /// The same of a turn that started the thread, marked so for the store (hoh-core `consult::bounds`).
    fn fresh_block(thread: &str, at: Option<u64>) -> Value {
        let mut native = block(thread, at);
        native["baseline"] = json!("none");
        native
    }

    /// `native` with the thread's `totalTokens` its turn's notifications last gave, the diagnostic a rewrite leaves
    /// (BNTK-R-400).
    fn with_total(mut native: Value, total: u64) -> Value {
        native["codex_thread_total"] = json!(total);
        native
    }

    /// BNTK-R-400, T18. A rewrite leaves what the turn used and its comparable total (the components' sum) unknown, but
    /// not the diagnostic beside them: `codex_thread_total` is the thread's `totalTokens` of the turn's last notification
    /// that has one. A fresh turn rewritten to the window after 400000 (258400); a resumed one whose one notification is
    /// the rewrite (258400); calls after a rewrite (408400); a last notification without its total (300, the one before).
    #[test]
    fn bntk_r400_a_rewrite_keeps_the_threads_last_readable_total() {
        let thread = "thread-window";
        let shown = |mut native: Value, total: u64| {
            native["codex_thread_total"] = json!(total);
            json!({ "native": native })
        };
        let mut missing = token_line(thread, "turn-2", 400);
        missing["params"]["tokenUsage"]["total"]["totalTokens"] = Value::Null;
        let mut got = Vec::new();
        for (what, resume, before, during, want) in [
            (
                "fresh, rewritten after 400000",
                None,
                None,
                vec![
                    token_line(thread, "turn-2", 300_000),
                    token_line(thread, "turn-2", 400_000),
                    usage_line(thread, "turn-2", [258_400, 0], [0, 0]),
                ],
                shown(fresh_block(thread, None), 258_400),
            ),
            (
                "resumed, the rewrite alone",
                Some(thread),
                Some(token_line(thread, "turn-1", 500_000)),
                vec![usage_line(thread, "turn-2", [258_400, 0], [0, 0])],
                shown(block(thread, None), 258_400),
            ),
            (
                "resumed, calls after the rewrite",
                Some(thread),
                Some(token_line(thread, "turn-1", 100_000)),
                vec![
                    usage_line(thread, "turn-2", [258_400, 0], [158_400, 0]),
                    usage_line(thread, "turn-2", [408_400, 150_000], [150_000; 2]),
                ],
                shown(block(thread, None), 408_400),
            ),
            (
                "fresh, the last total missing",
                None,
                None,
                vec![
                    token_line(thread, "turn-2", 100),
                    token_line(thread, "turn-2", 300),
                    missing,
                ],
                shown(fresh_block(thread, None), 300),
            ),
        ] {
            let usage = drove_lines(resume, &handshake(thread, "turn-2", before, &during))
                .expect("a turn")
                .expect("a usage");
            if usage != want {
                got.push((what, usage, want));
            }
        }
        assert!(got.is_empty(), "the thread's last readable total: {got:#?}");
    }

    /// PK4A-R-100: a turn resumed on `thread` at 500000 (turn-1's total, sent before the turn). `early` comes before the
    /// answer to turn/start, so it waits for the turn's id and is replayed in its order; `during` comes after it.
    fn resumed_at_500000(thread: &str, early: &[Value], during: &[Value]) -> Option<Value> {
        let mut lines = handshake(
            thread,
            "turn-2",
            Some(token_line(thread, "turn-1", 500_000)),
            during,
        );
        let answer = lines
            .iter()
            .position(|line| line["id"] == 2)
            .expect("the answer to turn/start");
        lines.splice(answer..answer, early.iter().cloned());
        drove_lines(Some(thread), &lines).expect("a turn")
    }

    /// PK4A-R-150: a late notification can repeat the same counters, but cannot
    /// establish growth for this turn or the next turn's subtractable baseline.
    #[test]
    fn pk4c_unattributed_growth_after_the_first_turn_sample_is_unknown() {
        let thread = "thread-window";
        let own = token_line(thread, "turn-2", 510_000);
        let known = json!({"total":{"totalTokens":10_000}, "native":block(thread, Some(510_000))});
        let unknown = json!({"native":with_total(block(thread, None), 510_000)});
        assert_eq!(
            resumed_at_500000(thread, &[], std::slice::from_ref(&own)),
            Some(known.clone())
        );
        let mut wrong = Vec::new();
        for total in [500_000, 510_000, 530_000] {
            for scoped in [true, false] {
                let mut late = token_line(thread, "turn-1", total);
                if !scoped {
                    late["params"]
                        .as_object_mut()
                        .expect("params")
                        .remove("turnId");
                }
                let pair = [own.clone(), late];
                for split in 0..=pair.len() {
                    let got = resumed_at_500000(thread, &pair[..split], &pair[split..]);
                    let want = if total == 510_000 { &known } else { &unknown };
                    if got.as_ref() != Some(want) {
                        wrong.push((total, scoped, split, got));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "unattributed usage: {wrong:?}");
    }

    /// PK4A-R-100, M1T04R-01, BNTK-R-400. A usage notification counts for this thread and this turn only, and so does
    /// the diagnostic `codex_thread_total`. After this turn's rewrite to the window, 258400, turn-1's 500000 sent again,
    /// or a notification of the thread at 500000 without a turnId, is not this turn's last total: neither after the
    /// answer to turn/start nor when it and the rewrite come before that answer and are replayed in their order. What
    /// the turn used and its comparable total stay unknown.
    #[test]
    fn pk4a_r100_another_turns_late_total_is_not_this_turns_diagnostic() {
        let thread = "thread-window";
        let rewrite = usage_line(thread, "turn-2", [258_400, 0], [0, 0]);
        let earlier = token_line(thread, "turn-1", 500_000);
        let mut unscoped = earlier.clone();
        unscoped["params"]
            .as_object_mut()
            .expect("params")
            .remove("turnId");
        let want = Some(json!({"native": with_total(block(thread, None), 258_400)}));
        let mut got = Vec::new();
        for (what, late) in [("turn-1's total again", &earlier), ("no turnId", &unscoped)] {
            let after = [rewrite.clone(), late.clone()];
            for (when, usage) in [
                (
                    "after the answer to turn/start",
                    resumed_at_500000(thread, &[], &after),
                ),
                ("early, replayed", resumed_at_500000(thread, &after, &[])),
            ] {
                if usage != want {
                    got.push((what, when, usage));
                }
            }
        }
        assert!(
            got.is_empty(),
            "another turn's total as this turn's: {got:#?}"
        );
    }

    /// PK4A-R-100, the controls of the test above. With nothing after the rewrite the diagnostic is 258400; a later
    /// notification of this turn, calls of 150000 after the rewrite, makes it 408400. turn-1's 500000 or a notification
    /// without a turnId that comes before this turn's first, both early, is before the turn and leaves it 258400.
    #[test]
    fn pk4a_r100_this_turns_last_total_is_the_diagnostic() {
        let thread = "thread-window";
        let rewrite = usage_line(thread, "turn-2", [258_400, 0], [0, 0]);
        let later = usage_line(thread, "turn-2", [408_400, 150_000], [150_000; 2]);
        let earlier = token_line(thread, "turn-1", 500_000);
        let mut unscoped = earlier.clone();
        unscoped["params"]
            .as_object_mut()
            .expect("params")
            .remove("turnId");
        let mut got = Vec::new();
        for (what, early, during, total) in [
            (
                "nothing after the rewrite",
                vec![],
                vec![rewrite.clone()],
                258_400,
            ),
            (
                "this turn's later total",
                vec![],
                vec![rewrite.clone(), later],
                408_400,
            ),
            (
                "turn-1's total again before the rewrite, early",
                vec![earlier, rewrite.clone()],
                vec![],
                258_400,
            ),
            (
                "no turnId before the rewrite, early",
                vec![unscoped, rewrite],
                vec![],
                258_400,
            ),
        ] {
            let usage = resumed_at_500000(thread, &early, &during);
            let want = Some(json!({"native": with_total(block(thread, None), total)}));
            if usage != want {
                got.push((what, usage, want));
            }
        }
        assert!(got.is_empty(), "this turn's last readable total: {got:#?}");
    }

    /// BNTK-R-300 (the reviewer's rv3_window), T19. The turn's one notification is the rewrite: codex rust-v0.177.3
    /// protocol.rs:2701-2715 `fill_to_context_window` sets the thread total to the window, 258400, with every component 0,
    /// and `last` to max(258400 - the earlier total, 0). The thread stood at 500000 (`last` 0), at 100000 (258400 - 100000
    /// = 158400) and at the window (0). Nothing says what the turn used, and 258400 is no sum of the thread's work.
    #[test]
    fn a_rewrite_alone_in_a_resumed_turn_is_unknown() {
        let thread = "thread-window";
        let mut known = Vec::new();
        for (earlier, last) in [(500_000, 0), (100_000, 158_400), (258_400, 0)] {
            let mut lines = handshake(
                thread,
                "turn-2",
                Some(token_line(thread, "turn-1", earlier)),
                &[usage_line(thread, "turn-2", [258_400, 0], [last, 0])],
            );
            let turn = &mut lines.last_mut().expect("turn/completed")["params"]["turn"];
            turn["status"] = json!("failed");
            turn["error"] =
                json!({"message": "overflow", "codexErrorInfo": "contextWindowExceeded"});
            let usage = drove_lines(Some(thread), &lines).expect("a failed turn");
            if usage != Some(json!({"native": with_total(block(thread, None), 258_400)})) {
                known.push((earlier, usage));
            }
        }
        assert!(known.is_empty(), "known after a rewrite: {known:?}");
    }

    /// T19. A second rewrite to the same window: the difference between the total and its components, 258400, does not
    /// change. The thread was rewritten before this turn and stood at 258400 (components 0), or went on from there by a
    /// call of 14672 to 273072 (components 14672); then it is at 258400, components 0, and `last` is 0 both times.
    #[test]
    fn a_second_rewrite_to_the_same_window_is_unknown() {
        let thread = "thread-window";
        let mut known = Vec::new();
        for (earlier, last) in [([258_400, 0], [0, 0]), ([273_072, 14_672], [14_672; 2])] {
            let usage = drove_lines(
                Some(thread),
                &handshake(
                    thread,
                    "turn-2",
                    Some(usage_line(thread, "turn-1", earlier, last)),
                    &[usage_line(thread, "turn-2", [258_400, 0], [0, 0])],
                ),
            )
            .expect("window turn");
            if usage != Some(json!({"native": with_total(block(thread, None), 258_400)})) {
                known.push((earlier, usage));
            }
        }
        assert!(known.is_empty(), "known after a rewrite: {known:?}");
    }

    /// T19. After a rewrite the components start again at 0, so a later sum above the earlier one says nothing: 100000
    /// before the turn, a rewrite to 258400 (`last` 158400), then calls of 150000 in all to 408400 with components 150000.
    /// The turn used 150000 and what the refused request followed, not 150000 - 100000 = 50000, nor 408400 - 100000 =
    /// 308400. Synthetic: no recording has a rewrite.
    #[test]
    fn components_that_regrow_past_the_baseline_after_a_rewrite_are_unknown() {
        let thread = "thread-window";
        let usage = drove_lines(
            Some(thread),
            &handshake(
                thread,
                "turn-2",
                Some(token_line(thread, "turn-1", 100_000)),
                &[
                    usage_line(thread, "turn-2", [258_400, 0], [158_400, 0]),
                    usage_line(thread, "turn-2", [408_400, 150_000], [150_000; 2]),
                ],
            ),
        )
        .expect("window turn");
        assert_eq!(
            usage,
            Some(json!({"native": with_total(block(thread, None), 408_400)}))
        );
    }

    /// T19. A rewrite shows in the totals alone when its own notification was not seen. The thread stood at 100000: after a
    /// rewrite to the window and calls of 150000 it is at 408400 with components 150000, 258400 apart where they agreed;
    /// set anew to 90000, both below where they were, it did not grow by calls either.
    #[test]
    fn a_first_total_off_its_baseline_is_unknown() {
        let thread = "thread-window";
        let mut known = Vec::new();
        for total in [[408_400, 150_000], [90_000, 90_000]] {
            let usage = drove_lines(
                Some(thread),
                &handshake(
                    thread,
                    "turn-2",
                    Some(token_line(thread, "turn-1", 100_000)),
                    &[usage_line(thread, "turn-2", total, [10_000; 2])],
                ),
            )
            .expect("window turn");
            if usage != Some(json!({"native": with_total(block(thread, None), total[0])})) {
                known.push((total, usage));
            }
        }
        assert!(known.is_empty(), "known after a rewrite: {known:?}");
    }

    /// T19 (c), T18. The turn after a rewritten one: the thread is restored at 258400, components 0, which is the earlier
    /// turn's rewrite and not this one's. One call of 14672 takes it to 273072 and its components to 14672: the turn used
    /// 14672 - 0 = 14672, and the thread's comparable total is 14672.
    #[test]
    fn a_turn_after_a_rewritten_one_counts_its_own_work() {
        let thread = "thread-window";
        let usage = drove_lines(
            Some(thread),
            &handshake(
                thread,
                "turn-2",
                Some(usage_line(thread, "turn-1", [258_400, 0], [158_400, 0])),
                &[usage_line(thread, "turn-2", [273_072, 14_672], [14_672; 2])],
            ),
        )
        .expect("resumed turn");
        let mut native = block(thread, Some(14_672));
        native["codex_thread_total"] = json!(273_072);
        assert_eq!(
            usage,
            Some(json!({"total": {"totalTokens": 14_672}, "native": native}))
        );
    }

    /// T19. New rate limits send the thread's numbers again (codex rust-v0.177.3 session/turn.rs:3909): 14642 restored, then
    /// in the turn 29314 twice, the same call's `last` beside both: 29314 - 14642 = 14672, once.
    #[test]
    fn a_total_sent_again_adds_nothing() {
        let thread = "thread-limits";
        let again = usage_line(thread, "turn-2", [29_314; 2], [14_672; 2]);
        let usage = drove_lines(
            Some(thread),
            &handshake(
                thread,
                "turn-2",
                Some(token_line(thread, "turn-1", 14_642)),
                &[again.clone(), again],
            ),
        )
        .expect("a turn");
        assert_eq!(
            usage,
            Some(json!({"total": {"totalTokens": 14_672}, "native": block(thread, Some(29_314))}))
        );
    }

    /// T19 (b). An installed compaction reports the unchanged thread total, 100000, with a `last` of an estimate alone,
    /// here 12000 and components 0 (codex rust-v0.177.3 session/mod.rs:6366-6409 `recompute_token_usage`), a rewrite's
    /// `last`. The compaction's own call may be in no thread total (compact_remote_v2.rs:516-558), so 140000 at the end is
    /// not what the turn used: unknown.
    #[test]
    fn a_turn_with_a_compaction_is_unknown() {
        let thread = "thread-compacted";
        let usage = drove_lines(
            None,
            &handshake(
                thread,
                "turn-1",
                None,
                &[
                    token_line(thread, "turn-1", 100_000),
                    usage_line(thread, "turn-1", [100_000; 2], [12_000, 0]),
                    token_line(thread, "turn-1", 140_000),
                ],
            ),
        )
        .expect("compacted turn");
        assert_eq!(
            usage,
            Some(json!({"native": with_total(fresh_block(thread, None), 140_000)}))
        );
    }

    /// T19 (a). A usage notification without the numbers shows nothing of the thread's total between its neighbours.
    #[test]
    fn a_turn_with_an_unreadable_total_is_unknown() {
        let thread = "thread-unreadable";
        let mut unreadable = token_line(thread, "turn-1", 200);
        unreadable["params"]["tokenUsage"]["total"]["outputTokens"] = Value::Null;
        let lines = [
            token_line(thread, "turn-1", 100),
            unreadable,
            token_line(thread, "turn-1", 300),
        ];
        let usage = drove_lines(None, &handshake(thread, "turn-1", None, &lines)).expect("a turn");
        assert_eq!(
            usage,
            Some(json!({"native": with_total(fresh_block(thread, None), 300)}))
        );
    }

    /// The first notifications of a turn can come before the answer to turn/start that names it, and are judged again
    /// then: each counts once, in its order. 14642 before the turn, 29314 in it: 14672.
    #[test]
    fn notifications_before_the_turn_is_known_count_once() {
        let thread = "thread-early";
        let mut lines = handshake(
            thread,
            "turn-2",
            Some(token_line(thread, "turn-1", 14_642)),
            &[],
        );
        lines.insert(3, token_line(thread, "turn-2", 29_314));
        assert_eq!(lines[4]["id"], 2, "the answer to turn/start comes after it");
        let usage = drove_lines(Some(thread), &lines).expect("a turn");
        assert_eq!(
            usage,
            Some(json!({"total": {"totalTokens": 14_672}, "native": block(thread, Some(29_314))}))
        );
    }

    /// T14, T19. A resumed thread at 500000 repeats its total in the new turn, then the request that overflows the context
    /// window rewrites it to the window, 258400. The turn has no total, and neither has the block. No such row is a refused
    /// request's (hoh-core `consult::bounds`), a 0 which Claude alone reports and with its cost, 0 too. Synthetic, as above.
    #[test]
    fn a_rewrite_to_below_the_threads_earlier_total_is_no_refusal() {
        let thread = "thread-window";
        let usage = drove_lines(
            Some(thread),
            &handshake(
                thread,
                "turn-2",
                Some(token_line(thread, "turn-1", 500_000)),
                &[
                    token_line(thread, "turn-2", 500_000),
                    usage_line(thread, "turn-2", [258_400, 0], [0, 0]),
                ],
            ),
        )
        .expect("window turn")
        .expect("a usage");
        assert_eq!(
            usage,
            json!({"native": with_total(block(thread, None), 258_400)})
        );
    }

    /// T2. A resumed thread that never reports its earlier total is unknown, not the whole total
    /// seen after the new turn starts.
    #[test]
    fn a_resumed_codex_thread_without_a_baseline_is_unknown() {
        let thread = "thread-nobase";
        let usage = drove_lines(
            Some(thread),
            &handshake(
                thread,
                "turn-n",
                None,
                &[token_line(thread, "turn-n", 713484)],
            ),
        )
        .expect("resumed without a prior total");
        assert_eq!(
            usage,
            Some(json!({"native": block(thread, Some(713_484))})),
            "a resumed thread with no baseline has no consumption, only the thread's total for its next resume"
        );
    }

    /// The `item/completed` of `item` in a turn of the main thread.
    fn item_line(thread: &str, turn: &str, item: Value) -> Value {
        json!({
            "method": "item/completed",
            "params": {"threadId": thread, "turnId": turn, "item": item}
        })
    }

    /// BNTK-R-202, T11 (DC-TOKACCT Amendment 1). A sub-agent works on a thread of its own: the main thread's total does
    /// not include it, so the attempt's consumption is unknown. Synthetic: no recording has a sub-agent. The items are
    /// `collabAgentToolCall` and `subAgentActivity` of the recorded 0.177.3 schema (ServerNotification.json ThreadItem);
    /// the other thread's report is a `thread/tokenUsage/updated` with its own `threadId`, before or after the main
    /// thread's. The main thread's total is 100, the other's 900.
    #[test]
    fn a_turn_with_a_sub_agent_is_unknown() {
        let (thread, other) = ("thread-main", "thread-sub");
        let main = || token_line(thread, "turn-1", 100);
        let mut known = Vec::new();
        for (what, lines) in [
            (
                "a collab-agent tool call",
                vec![
                    item_line(
                        thread,
                        "turn-1",
                        json!({"type": "collabAgentToolCall", "id": "c1", "tool": "spawnAgent",
                               "status": "completed", "senderThreadId": thread,
                               "receiverThreadIds": [other], "agentsStates": {}, "prompt": "look"}),
                    ),
                    main(),
                ],
            ),
            (
                "a sub-agent's activity",
                vec![
                    item_line(
                        thread,
                        "turn-1",
                        json!({"type": "subAgentActivity", "id": "s1", "kind": "started",
                               "agentThreadId": other, "agentPath": "root/look"}),
                    ),
                    main(),
                ],
            ),
            (
                "another thread's usage before the main thread's",
                vec![token_line(other, "turn-sub", 900), main()],
            ),
            (
                "another thread's usage after the main thread's",
                vec![main(), token_line(other, "turn-sub", 900)],
            ),
        ] {
            let usage = drove_lines(None, &handshake(thread, "turn-1", None, &lines))
                .expect("a settled turn");
            if let Some(total) = usage_total(&usage) {
                known.push((what, total));
            }
        }
        assert_eq!(known, [], "counted although a sub-agent ran");
        let alone = drove_lines(None, &handshake(thread, "turn-1", None, &[main()]))
            .expect("a settled turn");
        assert_eq!(usage_total(&alone), Some(100.0), "no sub-agent");
    }

    /// BNTK-R-204, T8. The recorded resumed turn's stored usage: its own total (29314 - 14642 = 14672) in the totals-only
    /// shape, and the native block. The object codex sent has inputTokens 29298 beside it, which contradicts 14672.
    #[test]
    fn a_resumed_app_server_turn_stores_its_own_total_and_the_threads() {
        let thread = "01a1a3ff-0661-7af2-b012-07f03f3c06dc";
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/protocol/codex/0.166.0/app-server-resume/stdout.jsonl"
        ));
        let mut turn = super::super::replay_turn();
        turn.launch.resume = Some(thread.to_owned());
        let usage = match drove(fixture.as_bytes(), &turn).expect("fixture judged") {
            Drove::Ended(driven) => driven.usage,
            Drove::Degrade(why) => panic!("fixture degraded: {}", why.reason),
        };
        assert_eq!(
            usage,
            Some(json!({
                "total": {"totalTokens": 14672},
                "native": block(thread, Some(29_314)),
            }))
        );
    }
}

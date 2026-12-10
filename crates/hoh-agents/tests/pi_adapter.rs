//! M1-T05 Pi adapter against a fake `pi --mode rpc` replaying recorded pi 1.5.0 traffic (TEST-026-01..03,
//! tests/fakes/pi_rpc.py), and pi 1.6.0's in one test (PI16). The adapter's results are checked in the store it wrote
//! and in the records it hands to its subscriber.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;

use common::{R, World, probed};
use hoh_agents::adapter::AttemptRef;
use hoh_agents::clock::{Clock, SystemClock, Timer};
use hoh_agents::identity::group_empty;
use hoh_agents::pi::{self, Launch, Outcome, SettledBy, Turn};
use hoh_agents::process::{Escalation, Termination};
use hoh_core::lifecycle::{AttemptState, InputState};
use hoh_core::persistence::{CancelLatch, CancelReceipt, NewInput};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/pi/1.5.0"
);
const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/pi_rpc.py");
/// The recorded pi 1.6.0 traffic (PI16).
const FIXTURES_1_6_0: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/pi/1.6.0"
);
/// The provider-fault recordings of pi (tests/fixtures/protocol/_provider-faults, record_faults.py).
const FAULTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/_provider-faults/pi"
);

fn read(path: impl AsRef<Path>) -> R<String> {
    Ok(std::fs::read_to_string(path)?)
}

/// A clock that never moves; it counts the timers armed on it.
#[derive(Debug, Default)]
struct FrozenClock {
    timers: AtomicUsize,
}

impl Clock for FrozenClock {
    fn sleep(&self, _: Duration) -> Timer {
        self.timers.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

/// A recorded case: the records pi wrote and the type of each command, in order.
/// sha256 (lowercase hex).
fn hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Clone)]
struct Case {
    frames: Vec<Value>,
    commands: Vec<(String, String)>,
}

impl Case {
    fn load(name: &str) -> R<Case> {
        Case::load_at(FIXTURES, name)
    }

    /// The case `name` recorded under `root` (one pi version's fixtures).
    fn load_at(root: &str, name: &str) -> R<Case> {
        let frames = read(format!("{root}/{name}/stdout.jsonl"))?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<Value>, _>>()?;
        let mut commands = Vec::new();
        for line in read(format!("{root}/{name}/stdin.txt"))?.lines() {
            let Ok(c) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let (Some(id), Some(kind)) = (c["id"].as_str(), c["type"].as_str()) {
                commands.push((id.to_owned(), kind.to_owned()));
            }
        }
        Ok(Case { frames, commands })
    }

    fn position(&self, kind: &str) -> R<usize> {
        Ok(self
            .frames
            .iter()
            .position(|f| f["type"] == kind)
            .ok_or(format!("no {kind}"))?)
    }

    fn response(&self, id: &str) -> R<usize> {
        Ok(self
            .frames
            .iter()
            .position(|f| f["type"] == "response" && f["id"] == id)
            .ok_or(format!("no response {id}"))?)
    }

    /// The case with the recorded get_state answer of rpc-prompt in front (cases recorded without one).
    fn with_state(mut self) -> R<Case> {
        let prompt = Case::load("rpc-prompt")?;
        let state = prompt.frames[prompt.response("s1")?].clone();
        self.frames.insert(0, state);
        self.commands
            .insert(0, ("s1".to_owned(), "get_state".to_owned()));
        Ok(self)
    }
}

trait Fakes {
    fn fake(&self, name: &str, case: &Case) -> R<PathBuf>;
    fn launch(&self, program: &Path, session: &str) -> R<Launch>;
    fn turn(&self, program: &Path, logs: &str) -> R<Turn>;
    async fn attempt(&self, id: &str) -> R<AttemptRef>;
}

impl Fakes for World {
    /// A fake `pi` replaying `case`; every invocation records its argv.
    fn fake(&self, name: &str, case: &Case) -> R<PathBuf> {
        let d = self.dir.path().join(name);
        std::fs::create_dir_all(&d)?;
        let frames: String = case.frames.iter().map(|f| format!("{f}\n")).collect();
        std::fs::write(d.join("frames.jsonl"), frames)?;
        let commands: serde_json::Map<String, Value> = case
            .commands
            .iter()
            .map(|(id, kind)| (id.clone(), json!(kind)))
            .collect();
        std::fs::write(d.join("commands.json"), serde_json::to_vec(&commands)?)?;
        let script = d.join("pi");
        std::fs::write(
            &script,
            format!(
                "#!/bin/bash\nd='{d}'\nprintf '%s\\n' \"$@\" > \"$d/argv.$$\"\nread -r s < /proc/$$/stat; printf '%s\\n' \"$s\" > \"$d/stat\"\n\
                 exec python3 '{FAKE}' \"$d/frames.jsonl\" \"$d/commands.json\" \"$d/log\" -- \"$@\"\n",
                d = d.display()
            ),
        )?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        Ok(script)
    }

    fn launch(&self, program: &Path, session: &str) -> R<Launch> {
        Ok(Launch {
            program: program.to_path_buf(),
            help: read(format!("{FIXTURES}/help.txt"))?,
            cwd: self.dir.path().to_path_buf(),
            session_dir: self.dir.path().join(".hoh/pi-sessions").join(session),
            session_id: format!("01a1-hoh-{session}"),
            skills: Vec::new(),
            resume: false,
            provider: None,
            model: None,
            settled_event: true,
            profile: hoh_agents::Profile::Yolo,
            // What `probe()` finds for the recorded pi 1.5.0 help.
            capabilities: probed(&[("structured_events", true), ("resume", true)]),
        })
    }

    fn turn(&self, program: &Path, logs: &str) -> R<Turn> {
        Ok(Turn {
            launch: self.launch(program, "S1")?,
            prompt: "Reply with exactly HOH_SAMPLE_OK and nothing else.".to_owned(),
            input_id: None,
            logs: self.dir.path().join(logs),
            escalation: Escalation {
                native_grace: Duration::from_secs(2),
                term_grace: Duration::from_secs(1),
                ..Turn::default_escalation()
            },
            deadline: None,
            clock: Arc::new(SystemClock),
            events: None,
            observe: None,
            public: None,
            spawner: hoh_core::spawn::Direct::shared(),
        })
    }

    async fn attempt(&self, id: &str) -> R<AttemptRef> {
        self.attempt_in("pi", id, "S1", "1.5.0").await
    }
}

fn argvs(fake: &Path) -> R<Vec<Vec<String>>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(fake.parent().ok_or("no dir")?)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("argv."))
        {
            out.push(read(path)?.lines().map(str::to_owned).collect());
        }
    }
    Ok(out)
}

fn received(fake: &Path) -> R<Vec<Value>> {
    Ok(
        read(fake.parent().ok_or("no dir")?.join("log/received.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
    )
}

fn sent(fake: &Path) -> R<Vec<Value>> {
    Ok(read(fake.parent().ok_or("no dir")?.join("log/sent.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn events(world: &World, kind: &str) -> R<Vec<Value>> {
    Ok(world
        .store
        .reader()?
        .events("R")?
        .into_iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect())
}

/// A count from the store, read with Python's sqlite3 (test code).
fn count(world: &World, sql: &str) -> R<i64> {
    let out = std::process::Command::new("python3")
        .args(["-c", "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute(sys.argv[2]).fetchone()[0])"])
        .arg(world.dir.path().join(".hoh/state.db"))
        .arg(sql)
        .output()?;
    Ok(String::from_utf8(out.stdout)?.trim().parse()?)
}

async fn run(world: &World, attempt: &AttemptRef, turn: &Turn) -> R<Outcome> {
    Ok(pi::run(&world.store, attempt, turn, &CancelLatch::new()).await?)
}

fn value_of(value: Value, path: &[&str]) -> Value {
    path.iter().fold(value, |v, k| v[*k].clone())
}

/// The session row records what the probe found: a pi whose help offers no session resume makes a session without
/// resume, and this adapter offers no mid-turn steer and no UI dialogs whatever was probed (M1R-01, REQ-027).
#[tokio::test]
async fn the_session_has_the_capabilities_the_probe_found() -> R {
    let world = World::new()?;
    let fake = world.fake("probed", &Case::load("rpc-prompt")?)?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.capabilities = probed(&[
        ("structured_events", true),
        ("resume", false),
        ("mid_turn_steer", true),
        ("ui_dialogs", true),
        ("token_usage", true),
    ]);
    let attempt = world.attempt("A1").await?;
    assert_eq!(
        run(&world, &attempt, &turn).await?.state,
        AttemptState::Settled
    );
    let caps = world
        .store
        .reader()?
        .session("S1")?
        .ok_or("no session")?
        .capabilities;
    for (name, value) in [
        ("structured_events", true),
        ("resume", false),
        ("mid_turn_steer", false),
        ("ui_dialogs", false),
        // The adapter records no token usage (M1T04R-16).
        ("token_usage", false),
    ] {
        assert_eq!(caps[name], json!(value), "{name}: {caps}");
    }
    // Whether pi emits agent_settled is the adapter's own setting, not a probed capability (M1T04R-13).
    assert!(caps.get("agent_settled").is_none(), "{caps}");
    let granted = hoh_core::decision::granted_capabilities(&caps);
    assert!(
        !granted.contains("resume") && !granted.contains("mid_turn_steer"),
        "{granted:?}"
    );
    Ok(())
}

#[tokio::test]
async fn test_026_01_framing_is_exact_and_agent_start_comes_first() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    // Separators, Chinese and an emoji inside JSON strings; agent_start before the prompt's response; one record in
    // three writes, two in one write; 10 MiB of stderr.
    let tricky = |text: &str| json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": text}});
    let prompt_answer = case.response("p1")?;
    let agent_start = case.frames.remove(case.position("agent_start")?);
    case.frames.insert(
        prompt_answer,
        json!({"hoh_wait": {"command": "prompt", "count": 1}}),
    );
    case.frames.insert(prompt_answer + 1, agent_start);
    case.frames
        .insert(prompt_answer + 1, json!({"hoh_stderr": 10 << 20}));
    let turn_start = case.position("turn_start")?;
    let pair = [
        case.frames.remove(turn_start),
        case.frames.remove(turn_start),
    ];
    case.frames.insert(turn_start, json!({"hoh_batch": pair}));
    let end = case.position("agent_end")?;
    case.frames
        .insert(end, tricky("line\u{2028}separator 中文 😀"));
    case.frames
        .insert(end + 1, tricky("paragraph\u{2029}separator"));
    let end = case.position("agent_end")?;
    let agent_end = case.frames.remove(end);
    case.frames
        .insert(end, json!({"hoh_split": [agent_end, 3]}));
    let fake = world.fake("framing", &case)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    turn.events = Some(tx);
    let outcome =
        tokio::time::timeout(Duration::from_secs(30), run(&world, &attempt, &turn)).await??;
    assert_eq!(
        (outcome.state, outcome.settled_by),
        (AttemptState::Settled, Some(SettledBy::AgentSettled))
    );
    let mut parsed = Vec::new();
    while let Ok(record) = rx.try_recv() {
        parsed.push(record);
    }
    // Frame for frame what the fake wrote, separators kept inside their frames.
    assert_eq!(parsed, sent(&fake)?);
    assert_eq!(outcome.parse_errors, 0);
    let deltas: Vec<String> = parsed
        .iter()
        .filter_map(|r| {
            r["assistantMessageEvent"]["delta"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert!(
        deltas.contains(&"line\u{2028}separator 中文 😀".to_owned()),
        "{deltas:?}"
    );
    assert!(deltas.contains(&"paragraph\u{2029}separator".to_owned()));
    // The prompt's own records start with agent_start, which came before its response.
    let after_state = parsed
        .iter()
        .position(|r| r["type"] == "response" && r["command"] == "get_state")
        .ok_or("no get_state answer")?;
    let first = parsed[after_state + 1..]
        .iter()
        .find(|r| r["type"] != "response")
        .ok_or("no event")?;
    assert_eq!(first["type"], "agent_start");
    assert_eq!(events(&world, "adapter.agent_start")?.len(), 1);
    assert_eq!(std::fs::metadata(&outcome.stderr)?.len(), 10 << 20);
    assert_eq!(outcome.reply.as_deref(), Some("HOH_SAMPLE_OK"));
    Ok(())
}

/// Run `case` with a frozen clock; when the fake holds at `hold`, read the attempt's state, then let it go on.
async fn settle(
    world: &World,
    name: &str,
    case: &Case,
    settled_event: bool,
    hold: Option<&Path>,
) -> R<(Outcome, Option<AttemptState>, usize)> {
    let fake = world.fake(name, case)?;
    let attempt = world.attempt_in("pi", name, name, "1.5.0").await?;
    let mut turn = world.turn(&fake, &format!("logs/{name}"))?;
    turn.launch.settled_event = settled_event;
    let clock = Arc::new(FrozenClock::default());
    turn.clock = clock.clone();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    turn.events = Some(tx);
    let latch = CancelLatch::new();
    let running = pi::run(&world.store, &attempt, &turn, &latch);
    let watch = async {
        let mut seen = None;
        if let Some(hold) = hold {
            while let Some(record) = rx.recv().await {
                if record["type"] == "agent_end" {
                    // Read the state while the fake waits right after this first agent_end.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    seen = world.store.reader()?.attempt(name)?.map(|a| a.state);
                    std::fs::write(hold, b"")?;
                    break;
                }
            }
        }
        Ok::<Option<AttemptState>, Box<dyn std::error::Error>>(seen)
    };
    let (outcome, seen) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(running, watch)
    })
    .await?;
    Ok((outcome?, seen?, clock.timers.load(Ordering::SeqCst)))
}

#[tokio::test]
async fn test_026_02_the_end_is_the_disposition_agent_settled_or_the_state_never_a_timer() -> R {
    let world = World::new()?;
    // (a) handled: no run started, so nothing to wait for.
    let mut a = Case::load("rpc-prompt")?;
    let answer = a.response("p1")?;
    a.frames[answer]["data"]["disposition"] = json!("handled");
    a.frames.truncate(answer + 1);
    let (outcome, _, timers) = settle(&world, "a", &a, true, None).await?;
    assert_eq!(
        (outcome.state, outcome.settled_by, timers),
        (AttemptState::Settled, Some(SettledBy::Handled), 0)
    );

    // (b) a retry and (c) a compaction after the first agent_end: still RUNNING then, SETTLED on agent_settled.
    for (name, between) in [
        (
            "b",
            vec![
                json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3, "delayMs": 2000, "errorMessage": "529"}),
            ],
        ),
        (
            "c",
            vec![
                json!({"type": "compaction_start", "reason": "overflow"}),
                json!({"type": "compaction_end", "reason": "overflow"}),
            ],
        ),
    ] {
        let hold = world.dir.path().join(format!("go-{name}"));
        let mut case = Case::load("rpc-prompt")?;
        let end = case.position("agent_end")?;
        case.frames[end]["willRetry"] = json!(name == "b");
        let settled = case.frames.remove(case.position("agent_settled")?);
        let mut tail = vec![json!({"hoh_hold": hold.display().to_string()})];
        tail.extend(between);
        tail.push(json!({"type": "agent_start"}));
        tail.push(json!({"type": "agent_end", "messages": [], "willRetry": false}));
        tail.push(settled);
        case.frames.splice(end + 1..end + 1, tail);
        let (outcome, seen, timers) = settle(&world, name, &case, true, Some(&hold)).await?;
        assert_eq!(
            seen,
            Some(AttemptState::Running),
            "{name}: after the first agent_end"
        );
        assert_eq!(
            (outcome.state, outcome.settled_by, timers),
            (AttemptState::Settled, Some(SettledBy::AgentSettled), 0),
            "{name}"
        );
    }

    // (d) a version without agent_settled: SETTLED only once a state query says idle; each sign of work counts.
    for (name, busy_field, busy_value) in [
        ("d-streaming", "isStreaming", json!(true)),
        ("d-compacting", "isCompacting", json!(true)),
        ("d-pending", "pendingMessageCount", json!(1)),
    ] {
        let hold = world.dir.path().join(format!("go-{name}"));
        let mut d = Case::load("rpc-prompt")?;
        let state = d.frames[d.response("s1")?].clone();
        let busy = {
            let mut s = state.clone();
            s["id"] = json!("s2");
            s["data"][busy_field] = busy_value;
            s
        };
        let idle = {
            let mut s = state.clone();
            s["id"] = json!("s3");
            s
        };
        d.frames.retain(|f| f["type"] != "agent_settled");
        let end = d.position("agent_end")?;
        d.frames.splice(
            end + 1..end + 1,
            [
                json!({"hoh_hold": hold.display().to_string()}),
                busy,
                json!({"type": "agent_start"}),
                json!({"type": "agent_end", "messages": [], "willRetry": false}),
                idle,
            ],
        );
        d.commands.push(("s2".to_owned(), "get_state".to_owned()));
        d.commands.push(("s3".to_owned(), "get_state".to_owned()));
        let (outcome, seen, timers) = settle(&world, name, &d, false, Some(&hold)).await?;
        assert_eq!(seen, Some(AttemptState::Running), "{name}");
        assert_eq!(
            (
                outcome.state,
                outcome.settled_by,
                outcome.state_queries,
                timers
            ),
            (AttemptState::Settled, Some(SettledBy::State), 2, 0),
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_026_03_the_session_survives_a_kill_and_dialogs_are_cancelled() -> R {
    let world = World::new()?;
    // A turn to agent_settled; then kill -9 the fake while it waits to be closed.
    let mut first = Case::load("rpc-prompt")?;
    let hold = world.dir.path().join("never");
    first
        .frames
        .push(json!({"hoh_hold": hold.display().to_string()}));
    let fake = world.fake("first", &first)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    // Once the turn settles the adapter closes stdin and gives pi this long to exit before its SIGTERM; the fake holds
    // and does not exit, so until then only the test's kill ends it (step 2 is a kill -9, not the adapter's stop).
    turn.escalation.term_grace = Duration::from_secs(30);
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    turn.events = Some(tx);
    let latch = CancelLatch::new();
    let running = pi::run(&world.store, &attempt, &turn, &latch);
    let killer = async {
        while let Some(record) = rx.recv().await {
            if record["type"] == "agent_settled" {
                // Its own stat line, written while it ran: SIGKILL to that process only, never to a process given its
                // number later (ADR-022 decision 10); whether it went is asserted below.
                let stat = std::fs::read(fake.parent().ok_or("no dir")?.join("stat"))?;
                let pid: u32 = String::from_utf8_lossy(&stat)
                    .split_whitespace()
                    .next()
                    .ok_or("an empty stat line")?
                    .parse()?;
                let start = hoh_agents::identity::after_command_name(&stat)
                    .and_then(|fields| fields.split_whitespace().nth(19))
                    .ok_or("the stat line has no start time")?;
                let sent = hoh_agents::identity::signal_if_same(
                    pid,
                    start,
                    rustix::process::Signal::KILL,
                )?;
                return Ok::<_, Box<dyn std::error::Error>>((pid, sent));
            }
        }
        Err("the turn never settled".into())
    };
    let (outcome, killed) = tokio::join!(running, killer);
    let (killed, sent) = killed?;
    let outcome = outcome?;
    assert_eq!(outcome.state, AttemptState::Settled);
    // The kill landed before resume(): SIGKILL went to the fake the adapter ran while it was still that process, and
    // that is how it ended; the adapter signalled nothing itself.
    assert!(sent, "the fake {killed} had ended before its kill -9");
    assert_eq!(outcome.pid, Some(killed));
    assert_eq!(
        outcome.exit,
        Some(Termination::Signal(9)),
        "{:?}",
        outcome.steps
    );
    assert!(outcome.steps.is_empty(), "{:?}", outcome.steps);
    let before = world.store.reader()?.session("S1")?.ok_or("no session")?;
    assert_eq!(count(&world, "SELECT count(*) FROM sessions")?, 1);
    assert_eq!(
        world.store.reader()?.attempt("A1")?.map(|a| a.state),
        Some(AttemptState::Settled)
    );

    // resume(): the same session dir and id; the dialogs are cancelled, the status request is only data.
    let mut second = Case::load("rpc-resume")?;
    let start = second.position("agent_start")?;
    second.frames.splice(
        start + 1..start + 1,
        [
            json!({"type": "extension_ui_request", "id": "ui-confirm", "method": "confirm", "title": "Run it?", "message": "x"}),
            json!({"type": "extension_ui_request", "id": "ui-select", "method": "select", "title": "Pick", "options": ["Allow", "Block"]}),
            json!({"type": "extension_ui_request", "id": "ui-status", "method": "setStatus", "statusKey": "ext", "statusText": "busy"}),
        ],
    );
    let fake2 = world.fake("second", &second)?;
    let attempt = world.attempt("A2").await?;
    let mut turn = world.turn(&fake2, "logs/A2")?;
    turn.launch.resume = true;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    let both: Vec<Vec<String>> = argvs(&fake)?.into_iter().chain(argvs(&fake2)?).collect();
    assert_eq!(both.len(), 2);
    let flag = |a: &[String], f: &str| {
        a.iter()
            .position(|x| x == f)
            .and_then(|i| a.get(i + 1))
            .cloned()
    };
    for a in &both {
        assert!(a.windows(2).any(|w| w == ["--mode", "rpc"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "--no-session"), "{a:?}");
    }
    assert_eq!(
        flag(&both[0], "--session-dir"),
        flag(&both[1], "--session-dir")
    );
    assert_eq!(
        flag(&both[0], "--session-id"),
        flag(&both[1], "--session-id")
    );
    // CR5R-01: the resumed session is the same row, unchanged, and no other row was made.
    let after = world.store.reader()?.session("S1")?.ok_or("no session")?;
    assert_eq!(after, before);
    assert_eq!(count(&world, "SELECT count(*) FROM sessions")?, 1);
    assert_eq!(
        world.store.reader()?.attempt("A2")?.map(|a| a.state),
        Some(AttemptState::Settled)
    );
    assert_eq!(outcome.native_session, before.native_id);
    let answers: Vec<Value> = received(&fake2)?
        .into_iter()
        .filter(|m| m["type"] == "extension_ui_response")
        .collect();
    assert_eq!(answers.len(), 2, "{answers:?}");
    for (answer, id) in answers.iter().zip(["ui-confirm", "ui-select"]) {
        assert_eq!(
            answer,
            &json!({"type": "extension_ui_response", "id": id, "cancelled": true})
        );
    }
    let dialogs = events(&world, "adapter.ui_request")?;
    assert_eq!(
        dialogs
            .iter()
            .map(|d| (
                value_of(d.clone(), &["method"]),
                value_of(d.clone(), &["decision"])
            ))
            .collect::<Vec<_>>(),
        [
            (json!("confirm"), json!("cancelled")),
            (json!("select"), json!("cancelled"))
        ]
    );
    let data = events(&world, "adapter.ui_data")?;
    assert_eq!(data.len(), 1);
    assert_eq!(data[0]["method"], "setStatus");
    Ok(())
}

/// A resumed session whose file is gone is not silently replaced by a new one: FAILED, nothing started.
#[tokio::test]
async fn a_missing_session_is_not_replaced_by_a_new_one() -> R {
    let world = World::new()?;
    let fake = world.fake("gone", &Case::load("rpc-resume")?)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.resume = true;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("SESSION_NOT_FOUND"))
    );
    assert!(argvs(&fake)?.is_empty(), "no process may start");
    Ok(())
}

/// A refused prompt is classified and its input REJECTED without waiting for anything; an accepted one is
/// DELIVERED, then APPLIED when its run starts.
#[tokio::test]
async fn a_refused_prompt_fails_at_once_and_rejects_its_input() -> R {
    let world = World::new()?;
    let enqueue = |id: &str| NewInput {
        input_id: id.to_owned(),
        run_id: "R".to_owned(),
        kind: "ASK".to_owned(),
        target_role: Some("developer".to_owned()),
        payload: json!({"text": "Reply"}),
    };
    let no_key = Case::load("rpc-no-provider")?;
    let mut no_model = no_key.clone();
    let at = no_model.response("p1")?;
    no_model.frames[at]["error"] = json!("Model not found: x/y");
    let mut other = no_key.clone();
    other.frames[at]["error"] = json!("Something else broke");
    for (i, (case, reason)) in [
        (no_key, "BLOCKED_AUTH"),
        (no_model, "MODEL_UNAVAILABLE"),
        (other, "PERMANENT_EXTERNAL"),
    ]
    .into_iter()
    .enumerate()
    {
        let fake = world.fake(&format!("refused-{i}"), &case)?;
        let attempt = world
            .attempt_in("pi", &format!("A{i}"), &format!("S{i}"), "1.5.0")
            .await?;
        world.store.enqueue_input(enqueue(&format!("I{i}"))).await?;
        let mut turn = world.turn(&fake, &format!("logs/A{i}"))?;
        turn.input_id = Some(format!("I{i}"));
        let clock = Arc::new(FrozenClock::default());
        turn.clock = clock.clone();
        let outcome = run(&world, &attempt, &turn).await?;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            (AttemptState::Failed, Some(reason))
        );
        assert_eq!(
            world
                .store
                .reader()?
                .input(&format!("I{i}"))?
                .map(|r| r.state),
            Some(InputState::Rejected)
        );
        assert_eq!(clock.timers.load(Ordering::SeqCst), 0);
    }
    let fake = world.fake("accepted", &Case::load("rpc-prompt")?)?;
    let attempt = world.attempt_in("pi", "A9", "S9", "1.5.0").await?;
    world.store.enqueue_input(enqueue("I9")).await?;
    let mut turn = world.turn(&fake, "logs/A9")?;
    turn.input_id = Some("I9".to_owned());
    assert_eq!(
        run(&world, &attempt, &turn).await?.state,
        AttemptState::Settled
    );
    assert_eq!(
        world.store.reader()?.input("I9")?.map(|r| r.state),
        Some(InputState::Applied)
    );
    Ok(())
}

/// The recorded pi 1.6.0 traffic (PI16) through the adapter as the product launches that version (its recorded help;
/// `agent_settled` relied on by the version rule, [`pi::emits_settled`]): the reply settles on `agent_settled` with no
/// state query, and the extensions' status requests in it get no answer and are no unknown record; a prompt refused for
/// want of a key fails BLOCKED_AUTH at once; a cancel sends `abort` and Pi's aborted `agent_settled` ends it CANCELLED.
#[tokio::test]
async fn pi_1_6_0_recorded_traffic_settles_refuses_and_cancels() -> R {
    let world = World::new()?;
    let turn_of = |fake: &Path, logs: &str| -> R<Turn> {
        let mut turn = world.turn(fake, logs)?;
        turn.launch.help = read(format!("{FIXTURES_1_6_0}/help.txt"))?;
        turn.launch.settled_event = pi::emits_settled(Some("1.6.0"));
        Ok(turn)
    };

    let case = Case::load_at(FIXTURES_1_6_0, "rpc-prompt")?;
    assert!(
        case.frames
            .iter()
            .any(|f| f["type"] == "extension_ui_request" && f["method"] == "setStatus"),
        "the recording has the extensions' status requests"
    );
    let fake = world.fake("v160-prompt", &case)?;
    let attempt = world.attempt_in("pi", "V1", "V1", "1.6.0").await?;
    let mut turn = turn_of(&fake, "logs/V1")?;
    let clock = Arc::new(FrozenClock::default());
    turn.clock = clock.clone();
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (
            outcome.state,
            outcome.failure.as_deref(),
            outcome.settled_by,
            outcome.state_queries,
            outcome.parse_errors,
            outcome.reply.as_deref(),
            clock.timers.load(Ordering::SeqCst),
        ),
        (
            AttemptState::Settled,
            None,
            Some(SettledBy::AgentSettled),
            0,
            0,
            Some("HOH_SAMPLE_OK"),
            0
        )
    );
    let sent_kinds: Vec<Value> = received(&fake)?.iter().map(|m| m["type"].clone()).collect();
    assert_eq!(sent_kinds, [json!("get_state"), json!("prompt")]);
    assert!(
        world
            .store
            .reader()?
            .events("R")?
            .iter()
            .all(|(k, p)| !(k == "adapter.unknown_event" && p["attempt_id"] == "V1"))
    );

    let fake = world.fake(
        "v160-no-provider",
        &Case::load_at(FIXTURES_1_6_0, "rpc-no-provider")?,
    )?;
    let attempt = world.attempt_in("pi", "V2", "V2", "1.6.0").await?;
    let outcome = run(&world, &attempt, &turn_of(&fake, "logs/V2")?).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("BLOCKED_AUTH"))
    );

    // The abort case was recorded without a get_state: the prompt case's answer goes in front.
    let mut case = Case::load_at(FIXTURES_1_6_0, "rpc-abort")?;
    let prompt = Case::load_at(FIXTURES_1_6_0, "rpc-prompt")?;
    case.frames
        .insert(0, prompt.frames[prompt.response("s1")?].clone());
    case.commands
        .insert(0, ("s1".to_owned(), "get_state".to_owned()));
    let start = case.position("agent_start")?;
    case.frames.insert(
        start + 1,
        json!({"hoh_wait": {"command": "abort", "count": 1}}),
    );
    let fake = world.fake("v160-abort", &case)?;
    let attempt = world.attempt_in("pi", "V3", "V3", "1.6.0").await?;
    let mut turn = turn_of(&fake, "logs/V3")?;
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    turn.events = Some(tx);
    let latch = CancelLatch::new();
    let running = pi::run(&world.store, &attempt, &turn, &latch);
    let trigger = async {
        while let Some(record) = rx.recv().await {
            if record["type"] == "agent_start" {
                return Ok::<CancelReceipt, Box<dyn std::error::Error>>(latch.request());
            }
        }
        Err("no agent_start".into())
    };
    let (outcome, receipt) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(running, trigger)
    })
    .await?;
    let (outcome, receipt) = (outcome?, receipt?);
    assert_eq!(receipt, CancelReceipt::Accepted);
    assert_eq!(
        (outcome.state, outcome.settled_by, outcome.state_queries),
        (AttemptState::Cancelled, Some(SettledBy::AgentSettled), 0)
    );
    assert!(received(&fake)?.iter().any(|m| m["type"] == "abort"));
    assert!(group_empty(outcome.pid.ok_or("no pid")?));
    Ok(())
}

/// PI16-01: a prompt pi took whose run then failed at the provider, as recorded against a fake provider
/// (record_faults.py): for pi 1.6.0 and 1.5.0 alike (PI16-B1), the 429, 503 and rejected 5-hour limit after its three
/// retries, and a billing error it does not retry. With `agent_settled` relied on by the version rule
/// ([`pi::emits_settled`]) each ends FAILED on pi's own `agent_settled`: no state query, no timer, the final error text
/// kept with its class (PERMANENT_EXTERNAL; pi's stream carries no structured Retry-After, so none is recorded).
#[tokio::test]
async fn pi_recorded_provider_faults_fail_on_agent_settled() -> R {
    let world = World::new()?;
    for (version, case, status) in [
        ("1.6.0", "rpc-fault-429-retry-after", "429"),
        ("1.6.0", "rpc-fault-503-retry-after", "503"),
        ("1.6.0", "rpc-fault-usage-limit", "429"),
        ("1.6.0", "rpc-fault-billing-no-retry", "400"),
        ("1.5.0", "rpc-fault-429-retry-after", "429"),
        ("1.5.0", "rpc-fault-503-retry-after", "503"),
        ("1.5.0", "rpc-fault-usage-limit", "429"),
        ("1.5.0", "rpc-fault-billing-no-retry", "400"),
    ] {
        let name = format!("{version}-{case}");
        let recorded = Case::load_at(&format!("{FAULTS}/{version}"), case)?;
        assert_eq!(
            recorded.frames.last().map(|f| f["type"].clone()),
            Some(json!("agent_settled")),
            "{name}: the recording ends on agent_settled"
        );
        let error = recorded
            .frames
            .iter()
            .rev()
            .find(|f| f["type"] == "message_end" && f["message"]["role"] == "assistant")
            .and_then(|f| f["message"]["errorMessage"].as_str())
            .ok_or(format!("{name}: no final error"))?
            .to_owned();
        assert!(error.starts_with(&format!("{status} ")), "{name}: {error}");
        let fake = world.fake(&name, &recorded)?;
        let attempt = world.attempt_in("pi", &name, &name, version).await?;
        let mut turn = world.turn(&fake, &format!("logs/{name}"))?;
        if version == "1.6.0" {
            turn.launch.help = read(format!("{FIXTURES_1_6_0}/help.txt"))?;
        }
        turn.launch.settled_event = pi::emits_settled(Some(version));
        assert!(
            turn.launch.settled_event,
            "{name}: the version rule trusts agent_settled"
        );
        let clock = Arc::new(FrozenClock::default());
        turn.clock = clock.clone();
        let outcome = tokio::time::timeout(Duration::from_secs(30), run(&world, &attempt, &turn))
            .await
            .map_err(|_| format!("{name}: the turn did not end"))??;
        let failed = (AttemptState::Failed, Some("PERMANENT_EXTERNAL"));
        assert_eq!(
            (
                (outcome.state, outcome.failure.as_deref()),
                outcome.settled_by,
                outcome.state_queries,
                outcome.parse_errors,
                clock.timers.load(Ordering::SeqCst),
            ),
            (failed, Some(SettledBy::AgentSettled), 0, 0, 0),
            "{name}"
        );
        let row = world.store.reader()?.attempt(&name)?.ok_or("no attempt")?;
        assert_eq!(
            (row.state, row.failure_reason.as_deref()),
            failed,
            "{name} in the store"
        );
        let kept: Vec<Value> = events(&world, "adapter.turn_failed")?
            .into_iter()
            .filter(|p| p["attempt_id"] == name.as_str())
            .collect();
        assert_eq!(
            kept,
            [json!({"attempt_id": name, "reason": "PERMANENT_EXTERNAL", "errorMessage": error})],
            "{name}: the final error is kept with its class and nothing else"
        );
        let sent_kinds: Vec<Value> = received(&fake)?.iter().map(|m| m["type"].clone()).collect();
        assert_eq!(sent_kinds, [json!("get_state"), json!("prompt")], "{name}");
    }
    Ok(())
}

/// A cancel sends abort; Pi's aborted agent_settled ends the attempt CANCELLED. An abort Pi never answers is followed
/// by SIGTERM and SIGKILL to the group after the grace.
#[tokio::test]
async fn a_cancel_aborts_and_an_ignored_abort_stops_the_group() -> R {
    let world = World::new()?;
    for (name, answered) in [("abort", true), ("deaf", false)] {
        let mut case = Case::load("rpc-abort")?.with_state()?;
        let start = case.position("agent_start")?;
        case.frames.insert(
            start + 1,
            json!({"hoh_wait": {"command": "abort", "count": 1}}),
        );
        if !answered {
            case.frames.truncate(start + 2);
            case.frames
                .push(json!({"hoh_hold": "/nonexistent/hoh-never"}));
        }
        let fake = world.fake(name, &case)?;
        let attempt = world.attempt_in("pi", name, name, "1.5.0").await?;
        let mut turn = world.turn(&fake, &format!("logs/{name}"))?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        turn.events = Some(tx);
        let latch = CancelLatch::new();
        let running = pi::run(&world.store, &attempt, &turn, &latch);
        let trigger = async {
            while let Some(record) = rx.recv().await {
                if record["type"] == "agent_start" {
                    return Ok::<CancelReceipt, Box<dyn std::error::Error>>(latch.request());
                }
            }
            Err("no agent_start".into())
        };
        let (outcome, receipt) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(running, trigger)
        })
        .await?;
        let (outcome, receipt) = (outcome?, receipt?);
        assert_eq!(receipt, CancelReceipt::Accepted);
        assert_eq!(outcome.state, AttemptState::Cancelled, "{name}");
        assert!(
            received(&fake)?.iter().any(|m| m["type"] == "abort"),
            "{name}"
        );
        assert!(group_empty(outcome.pid.ok_or("no pid")?), "{name}");
        if !answered {
            assert!(!outcome.steps.is_empty(), "the group was stopped");
        }
    }
    Ok(())
}

/// The stream ends before Pi settled: FAILED, or UNKNOWN_EFFECT once a tool had started.
#[tokio::test]
async fn a_stream_cut_short_is_not_settled() -> R {
    let world = World::new()?;
    for (name, tool) in [("cut", false), ("cut-tool", true)] {
        let mut case = Case::load("rpc-prompt")?;
        let start = case.position("agent_start")?;
        case.frames.truncate(start + 1);
        if tool {
            case.frames.push(json!({"type": "tool_execution_start", "toolCallId": "t1", "toolName": "bash", "args": {"command": "touch x"}}));
        }
        case.frames.push(json!({"hoh_exit": 0}));
        let fake = world.fake(name, &case)?;
        let attempt = world.attempt_in("pi", name, name, "1.5.0").await?;
        let outcome = run(
            &world,
            &attempt,
            &world.turn(&fake, &format!("logs/{name}"))?,
        )
        .await?;
        let expected = if tool {
            AttemptState::UnknownEffect
        } else {
            AttemptState::Failed
        };
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            (expected, Some("PROTOCOL_INCOMPLETE")),
            "{name}"
        );
    }
    Ok(())
}

/// A frame over 1 MiB without LF fails the attempt with its diagnosis (length, prefix sha256, first 4 KiB).
#[tokio::test]
async fn a_frame_too_large_fails_with_its_diagnosis() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    let start = case.position("agent_start")?;
    case.frames.insert(
        start + 1,
        json!({"type": "message_update", "pad": "x".repeat(1 << 20)}),
    );
    let fake = world.fake("huge", &case)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("PROTOCOL_FRAME_TOO_LARGE"))
    );
    let diagnosis = events(&world, "adapter.diagnostic")?
        .into_iter()
        .find(|d| d["reason"] == "PROTOCOL_FRAME_TOO_LARGE")
        .ok_or("no diagnosis")?;
    assert!(diagnosis["length"].as_u64().is_some_and(|n| n > 1 << 20));
    assert_eq!(diagnosis["prefix_sha256"].as_str().map(str::len), Some(64));
    assert_eq!(diagnosis["head"].as_str().map(str::len), Some(4 << 10));
    Ok(())
}

/// The deadline aborts like a cancel and fails the turn as DEADLINE_EXCEEDED.
#[tokio::test]
async fn a_deadline_aborts_and_fails_the_turn() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-abort")?.with_state()?;
    let start = case.position("agent_start")?;
    case.frames.insert(
        start + 1,
        json!({"hoh_wait": {"command": "abort", "count": 1}}),
    );
    let fake = world.fake("slow", &case)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.deadline = Some(Duration::from_millis(500));
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("DEADLINE_EXCEEDED"))
    );
    assert!(received(&fake)?.iter().any(|m| m["type"] == "abort"));
    Ok(())
}

/// A pi that reports another session than the one asked for is not taken at its word: FAILED, no prompt sent.
#[tokio::test]
async fn another_session_than_the_one_asked_for_fails() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    case.frames.insert(0, json!({"hoh_keep_session": true}));
    let fake = world.fake("other-session", &case)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("SESSION_MISMATCH"))
    );
    assert!(
        !received(&fake)?.iter().any(|m| m["type"] == "prompt"),
        "no prompt may be sent"
    );
    Ok(())
}

fn ask(id: &str) -> NewInput {
    NewInput {
        input_id: id.to_owned(),
        run_id: "R".to_owned(),
        kind: "ASK".to_owned(),
        target_role: Some("developer".to_owned()),
        payload: json!({"text": "Reply"}),
    }
}

/// agent_start before the prompt's response (AC-026-01's order) with a real input: DELIVERED then APPLIED, in that
/// order, and the attempt ends (M1T05R-01).
#[tokio::test]
async fn a_run_that_starts_before_its_answer_still_applies_its_input() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    let answer = case.response("p1")?;
    let start = case.frames.remove(case.position("agent_start")?);
    case.frames.insert(
        answer,
        json!({"hoh_wait": {"command": "prompt", "count": 1}}),
    );
    case.frames.insert(answer + 1, start);
    let fake = world.fake("early-start", &case)?;
    let attempt = world.attempt("A1").await?;
    world.store.enqueue_input(ask("I1")).await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.input_id = Some("I1".to_owned());
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    assert_eq!(
        world.store.reader()?.input("I1")?.map(|r| r.state),
        Some(InputState::Applied)
    );
    assert_eq!(
        world.store.reader()?.attempt("A1")?.map(|a| a.state),
        Some(AttemptState::Settled)
    );
    let moves: Vec<String> = events(&world, "input.moved")?
        .iter()
        .map(|e| e["to"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(moves, ["DELIVERED", "APPLIED"]);
    Ok(())
}

/// Without agent_settled, a busy answer after the last agent_end is checked again when that work ends, e.g. a
/// compaction, with no further agent_end (M1T05R-02).
#[tokio::test]
async fn a_busy_answer_is_checked_again_when_the_work_ends() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    let state = case.frames[case.response("s1")?].clone();
    let mut busy = state.clone();
    busy["id"] = json!("s2");
    busy["data"]["isCompacting"] = json!(true);
    let mut idle = state;
    idle["id"] = json!("s3");
    case.frames.retain(|f| f["type"] != "agent_settled");
    let end = case.position("agent_end")?;
    case.frames.splice(
        end + 1..end + 1,
        [
            busy,
            json!({"type": "compaction_start", "reason": "threshold"}),
            json!({"type": "compaction_end", "reason": "threshold", "willRetry": false}),
            idle,
        ],
    );
    case.commands
        .push(("s2".to_owned(), "get_state".to_owned()));
    case.commands
        .push(("s3".to_owned(), "get_state".to_owned()));
    let fake = world.fake("busy-then-done", &case)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.settled_event = false;
    let clock = Arc::new(FrozenClock::default());
    turn.clock = clock.clone();
    let outcome =
        tokio::time::timeout(Duration::from_secs(20), run(&world, &attempt, &turn)).await??;
    assert_eq!(
        (outcome.state, outcome.settled_by, outcome.state_queries),
        (AttemptState::Settled, Some(SettledBy::State), 2)
    );
    assert_eq!(clock.timers.load(Ordering::SeqCst), 0);
    Ok(())
}

/// A session file pi does not take (empty, or of another cwd), and a pi that opens another file for the id: the
/// session was not resumed, so no prompt goes out (M1T05R-03, M1T05R-10/11: pi chooses, HoH checks the choice).
#[tokio::test]
async fn only_the_sessions_own_file_is_resumed() -> R {
    let world = World::new()?;
    let resume = Case::load("rpc-resume")?;
    let header = |cwd: &Path, id: &str| json!({"type": "session", "version": 3, "id": id, "timestamp": "2026-11-04T00:00:00.000Z", "cwd": cwd});
    for (name, content) in [
        ("empty", None),
        ("other-cwd", Some(Path::new("/elsewhere"))),
    ] {
        let fake = world.fake(name, &resume)?;
        let attempt = world.attempt_in("pi", name, name, "1.5.0").await?;
        let mut turn = world.turn(&fake, &format!("logs/{name}"))?;
        turn.launch.resume = true;
        turn.launch.session_dir = world.dir.path().join(".hoh/pi-sessions").join(name);
        std::fs::create_dir_all(&turn.launch.session_dir)?;
        let file = turn.launch.session_dir.join(format!(
            "2026-11-04T00-00-00-000Z_{}.jsonl",
            turn.launch.session_id
        ));
        let body = content.map_or(String::new(), |cwd| {
            format!("{}\n", header(cwd, &turn.launch.session_id))
        });
        std::fs::write(&file, body)?;
        // pi decides which file is the session; it does not take these, so it did not resume the session.
        let outcome = run(&world, &attempt, &turn).await?;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            (AttemptState::Failed, Some("SESSION_MISMATCH")),
            "{name}"
        );
        assert!(
            !received(&fake)?.iter().any(|m| m["type"] == "prompt"),
            "{name}: no prompt may be sent"
        );
    }
    // The session's own file exists, but this pi opens a new one for the id.
    let mut fresh = resume.clone();
    fresh.frames.insert(0, json!({"hoh_new_file": true}));
    let fake = world.fake("fresh", &fresh)?;
    let attempt = world.attempt_in("pi", "fresh", "fresh", "1.5.0").await?;
    let mut turn = world.turn(&fake, "logs/fresh")?;
    turn.launch.resume = true;
    std::fs::create_dir_all(&turn.launch.session_dir)?;
    std::fs::write(
        turn.launch.session_dir.join(format!(
            "2026-11-03T00-00-00-000Z_{}.jsonl",
            turn.launch.session_id
        )),
        format!(
            "{}\n",
            header(&world.dir.path().canonicalize()?, &turn.launch.session_id)
        ),
    )?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("SESSION_MISMATCH"))
    );
    assert!(
        !received(&fake)?.iter().any(|m| m["type"] == "prompt"),
        "no prompt may be sent"
    );
    Ok(())
}

/// A provider error after the prompt was taken fails the turn, classified as a refused prompt is (REQ-026, CR-003):
/// only the recorded `No API key found` / `Model not found` texts are BLOCKED_AUTH / MODEL_UNAVAILABLE; any other text,
/// pi's own formatted ones included, and one pi gave up retrying, is PERMANENT_EXTERNAL with the text kept in
/// `adapter.turn_failed` (M1T05R-04, M1T05R-17..20). A retry that worked settles the turn.
#[tokio::test]
async fn a_provider_failure_after_acceptance_fails_the_turn() -> R {
    let world = World::new()?;
    let failed_message = |text: &str| {
        json!({"type": "message_end", "message": {"role": "assistant", "content": [], "stopReason": "error",
               "errorMessage": text}})
    };
    let retry = |error: &str| json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 1, "delayMs": 1, "errorMessage": error});
    let gave_up = |error: &str| json!({"type": "auto_retry_end", "success": false, "attempt": 1, "finalError": error});
    let failed = |class: &'static str| (AttemptState::Failed, Some(class));
    for (name, error, retried, expect) in [
        (
            "key",
            "No API key found for the selected model.",
            None,
            failed("BLOCKED_AUTH"),
        ),
        (
            "model",
            "Model not found: vendor/model-503",
            None,
            failed("MODEL_UNAVAILABLE"),
        ),
        (
            "other",
            "Request was malformed",
            None,
            failed("PERMANENT_EXTERNAL"),
        ),
        (
            "limit",
            "429 rate limit exceeded",
            None,
            failed("PERMANENT_EXTERNAL"),
        ),
        (
            "formatted",
            r#"OpenAI API error (429): {"message":"Too Many Requests"}"#,
            None,
            failed("PERMANENT_EXTERNAL"),
        ),
        (
            "formatted-auth",
            r#"Azure OpenAI API error (401): {"message":"Your token has expired"}"#,
            None,
            failed("PERMANENT_EXTERNAL"),
        ),
        (
            "gave-up",
            "503 Service Unavailable",
            Some(false),
            failed("PERMANENT_EXTERNAL"),
        ),
        (
            "retried",
            "529 overloaded",
            Some(true),
            (AttemptState::Settled, None),
        ),
    ] {
        let mut case = Case::load("rpc-prompt")?;
        let last = case
            .frames
            .iter()
            .rposition(|f| f["type"] == "message_end" && f["message"]["role"] == "assistant")
            .ok_or("no assistant message")?;
        let good = case.frames[last].clone();
        case.frames[last] = failed_message(error);
        match retried {
            // pi retried and the retry worked.
            Some(true) => {
                case.frames.splice(last + 1..last + 1, [retry(error), good]);
            }
            // pi retried, failed again and gave up.
            Some(false) => {
                case.frames.splice(
                    last + 1..last + 1,
                    [retry(error), failed_message(error), gave_up(error)],
                );
            }
            None => {}
        }
        let fake = world.fake(name, &case)?;
        let attempt = world.attempt_in("pi", name, name, "1.5.0").await?;
        let outcome = run(
            &world,
            &attempt,
            &world.turn(&fake, &format!("logs/{name}"))?,
        )
        .await?;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            expect,
            "{name}"
        );
        let row = world.store.reader()?.attempt(name)?.ok_or("no attempt")?;
        assert_eq!(
            (row.state, row.failure_reason.as_deref()),
            expect,
            "{name} in the store"
        );
        let kept: Vec<Value> = world
            .store
            .reader()?
            .events("R")?
            .into_iter()
            .filter(|(k, p)| k == "adapter.turn_failed" && p["attempt_id"] == name)
            .map(|(_, p)| p)
            .collect();
        let want: Vec<Value> = match expect {
            (AttemptState::Failed, Some(class)) => {
                vec![json!({"attempt_id": name, "reason": class, "errorMessage": error})]
            }
            _ => Vec::new(),
        };
        assert_eq!(kept, want, "{name}: the text is kept");
    }
    Ok(())
}

/// An input someone else has moved on before Pi took the prompt is recorded and does not stop the turn.
#[tokio::test]
async fn an_input_moved_elsewhere_does_not_stop_the_pi_turn() -> R {
    let world = World::new()?;
    let fake = world.fake("moved", &Case::load("rpc-prompt")?)?;
    let attempt = world.attempt("A1").await?;
    world.store.enqueue_input(ask("I1")).await?;
    world
        .store
        .move_input(hoh_core::persistence::InputMove {
            input_id: "I1".to_owned(),
            from: InputState::Queued,
            to: InputState::Rejected,
            reason: Some("withdrawn".to_owned()),
        })
        .await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.input_id = Some("I1".to_owned());
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    assert_eq!(
        world.store.reader()?.input("I1")?.map(|r| r.state),
        Some(InputState::Rejected)
    );
    assert!(
        events(&world, "adapter.diagnostic")?
            .iter()
            .any(|d| d["reason"] == "input not moved")
    );
    Ok(())
}

/// The session file found before the start is gone and pi names a new path it has not written yet: both sides do
/// not resolve to the same file, so no prompt goes out (M1T05R-06).
#[tokio::test]
async fn a_session_file_that_vanished_is_not_the_session() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-resume")?;
    case.frames.insert(0, json!({"hoh_lose_session": true}));
    let fake = world.fake("lost", &case)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.resume = true;
    std::fs::create_dir_all(&turn.launch.session_dir)?;
    let header = json!({"type": "session", "version": 3, "id": turn.launch.session_id,
                        "timestamp": "2026-11-04T00:00:00.000Z", "cwd": world.dir.path().canonicalize()?});
    std::fs::write(
        turn.launch.session_dir.join(format!(
            "2026-11-03T00-00-00-000Z_{}.jsonl",
            turn.launch.session_id
        )),
        format!("{header}\n"),
    )?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("SESSION_MISMATCH"))
    );
    assert!(
        !received(&fake)?.iter().any(|m| m["type"] == "prompt"),
        "no prompt may be sent"
    );
    Ok(())
}

/// A `*.jsonl` entry that is not a regular file would block pi's own session lookup: nothing starts (M1T05R-12).
#[tokio::test]
async fn a_session_directory_that_would_block_pi_is_refused() -> R {
    let world = World::new()?;
    let fake = world.fake("fifo", &Case::load("rpc-resume")?)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.resume = true;
    std::fs::create_dir_all(&turn.launch.session_dir)?;
    let header = json!({"type": "session", "version": 3, "id": turn.launch.session_id,
                        "timestamp": "2026-11-04T00:00:00.000Z", "cwd": world.dir.path().canonicalize()?});
    std::fs::write(
        turn.launch.session_dir.join(format!(
            "2026-11-05T00-00-00-000Z_{}.jsonl",
            turn.launch.session_id
        )),
        format!("{header}\n"),
    )?;
    let fifo = turn
        .launch
        .session_dir
        .join("2026-11-04T00-00-00-000Z_fifo.jsonl");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()?
            .success()
    );
    let outcome =
        tokio::time::timeout(Duration::from_secs(10), run(&world, &attempt, &turn)).await??;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("SESSION_DIR_UNSAFE"))
    );
    assert!(argvs(&fake)?.is_empty(), "no process may start");
    Ok(())
}

/// TEST-027-02 (pi): a recorded turn with one record whose type is not in 1.5.0's known-frame registry
/// (`tests/fixtures/protocol/pi/1.5.0/known-frames.json`) and an `x_future` field in a known record, against the same
/// turn without that record. Expected: no panic; exactly one `adapter.unknown_event`, with the record as received and
/// the sha256 of its bytes; the raw log is the bytes the fake wrote; `x_future` comes back from the raw log as sent;
/// both turns end alike, as returned and as stored.
#[tokio::test]
async fn test_027_02_pi_keeps_an_unregistered_record_once_and_ends_as_without_it() -> R {
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    let at = case
        .frames
        .iter()
        .rposition(|f| f["type"] == "message_end" && f["message"]["role"] == "assistant")
        .ok_or("no assistant message")?;
    case.frames[at]["x_future"] = json!({"nested": [1, "二"], "flag": true});
    let x_future = case.frames[at]["x_future"].clone();
    let control = case.clone();
    let unknown = json!({"type": "hoh_future_record", "detail": {"n": 1}});
    case.frames.insert(at, unknown.clone());
    let mut ends = Vec::new();
    for (name, case) in [("with", &case), ("control", &control)] {
        let fake = world.fake(name, case)?;
        let attempt = world.attempt_in("pi", name, name, "1.5.0").await?;
        let outcome = run(
            &world,
            &attempt,
            &world.turn(&fake, &format!("logs/{name}"))?,
        )
        .await?;
        let row = world.store.reader()?.attempt(name)?.ok_or("no attempt")?;
        ends.push((
            (outcome.state, outcome.failure),
            (row.state, row.failure_reason),
        ));
        let raw = std::fs::read(world.dir.path().join(format!("logs/{name}/stdout.jsonl")))?;
        let sent = std::fs::read(fake.parent().ok_or("no dir")?.join("log/sent.jsonl"))?;
        assert_eq!(
            hex(&raw),
            hex(&sent),
            "{name}: the raw log is what the fake wrote"
        );
        let kept = raw
            .split(|b| *b == b'\n')
            .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
            .find_map(|f| f.get("x_future").cloned());
        assert_eq!(
            kept.as_ref(),
            Some(&x_future),
            "{name}: x_future in the raw log"
        );
        if name == "with" {
            let line = sent
                .split(|b| *b == b'\n')
                .find(|l| serde_json::from_slice::<Value>(l).is_ok_and(|f| f == unknown))
                .ok_or("the unknown record was not sent")?;
            let unknowns: Vec<Value> = world
                .store
                .reader()?
                .events("R")?
                .into_iter()
                .filter(|(k, p)| k == "adapter.unknown_event" && p["attempt_id"] == name)
                .map(|(_, p)| p)
                .collect();
            assert_eq!(unknowns.len(), 1, "{unknowns:?}");
            assert_eq!(unknowns[0]["key"], "hoh_future_record");
            assert_eq!(unknowns[0]["frame_sha256"], hex(line));
            assert_eq!(unknowns[0]["frame"], unknown);
        }
    }
    let total = world
        .store
        .reader()?
        .events("R")?
        .into_iter()
        .filter(|(k, _)| k == "adapter.unknown_event")
        .count();
    assert_eq!(total, 1, "none for the control");
    assert_eq!(
        ends[0], ends[1],
        "the same end with and without the unknown record"
    );
    Ok(())
}

/// AC-027-03 at the adapter level (CR-008: the in-host test with its TEST id comes with M2-T07; pi): a pi whose frames after its first are one 8 MiB line with no LF, while another attempt runs the
/// recorded RPC turn beside it on the same store. The reader never holds more than the limit and one read chunk; only
/// the oversized attempt fails (PROTOCOL_FRAME_TOO_LARGE, its diagnosis with the length, the prefix sha256 and the
/// first 4 KiB); the other settles, and the store's writer goes on (ADR-019 decision 9).
#[tokio::test]
async fn pi_an_8_mib_line_fails_only_its_own_attempt() -> R {
    let world = World::new()?;
    let d = world.dir.path().join("huge");
    std::fs::create_dir_all(&d)?;
    let huge = d.join("pi");
    std::fs::write(
        &huge,
        "#!/bin/bash\nprintf '%s\\n' '{\"type\":\"agent_start\"}'\nhead -c 8388608 /dev/zero | tr '\\0' x\n\
         while true; do sleep 0.1; done\n",
    )?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&huge, std::fs::Permissions::from_mode(0o755))?;
    let normal = world.fake("normal", &Case::load("rpc-prompt")?)?;
    let oversized = world.attempt("A1").await?;
    let beside = world.attempt("A2").await?;
    let big = world.turn(&huge, "logs/huge")?;
    let small = world.turn(&normal, "logs/normal")?;
    let (big, small) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(run(&world, &oversized, &big), run(&world, &beside, &small))
    })
    .await?;
    let (big, small) = (big?, small?);
    let limit = 1_048_576 + 65_536;
    assert!(
        big.max_buffered.is_some_and(|n| n <= limit),
        "{:?}",
        big.max_buffered
    );
    assert_eq!(
        (big.state, big.failure.as_deref()),
        (AttemptState::Failed, Some("PROTOCOL_FRAME_TOO_LARGE"))
    );
    let diagnosis = events(&world, "adapter.diagnostic")?
        .into_iter()
        .find(|d| d["reason"] == "PROTOCOL_FRAME_TOO_LARGE")
        .ok_or("no diagnosis")?;
    // The reader filled up to the limit before it refused the line, and kept no more than one read beyond it; the
    // diagnosis is of those bytes (M2T05R-59).
    let length = usize::try_from(diagnosis["length"].as_u64().ok_or("no length")?)?;
    assert!(length > 1 << 20 && length <= limit, "{length}");
    assert!(
        big.max_buffered.is_some_and(|n| n >= length),
        "{:?}",
        big.max_buffered
    );
    let digest = <sha2::Sha256 as sha2::Digest>::digest(vec![b'x'; length]);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(diagnosis["prefix_sha256"], serde_json::json!(hex));
    assert_eq!(diagnosis["head"], serde_json::json!("x".repeat(4096)));
    assert_eq!(
        (small.state, small.failure.as_deref()),
        (AttemptState::Settled, None)
    );
    assert!(world.store.writer_alive());
    Ok(())
}

/// A start gate for the tests (the product's is `hoh __gate`): one line from stdin, read a byte at a time; `go` execs
/// the agent's argv in its place, anything else exits 0 (docs/adr/ADR-022.md decision 13).
fn gate(world: &World) -> R<pi::GateCommand> {
    let script = world.dir.path().join("gate.py");
    std::fs::write(
        &script,
        "import os, sys\nline = b''\nwhile True:\n    b = os.read(0, 1)\n    if not b or b == b'\\n':\n        break\n    line += b\n\
         if line != b'go':\n    sys.exit(0)\nos.execvp(sys.argv[1], sys.argv[1:])\n",
    )?;
    Ok(pi::GateCommand {
        program: "python3".into(),
        args: vec![script.into()],
        env_remove: Vec::new(),
        env: vec![("HOH_ATTEMPT_ID".into(), "p/A1".into())],
        expect: None,
        status: None,
    })
}

#[tokio::test]
async fn pi_runner_mode_runs_the_turn_after_its_gate_without_store_writes() -> R {
    // docs/adr/ADR-022.md decisions 12 to 14: held at its gate nothing runs; opened, the recorded RPC turn settles
    // with its session and model as facts, and the store is not written.
    let world = World::new()?;
    let fake = world.fake("held", &Case::load("rpc-prompt")?)?;
    let attempt = world.attempt_in("pi", "A1", "S1", "1.5.0").await?;
    let turn = world.turn(&fake, "logs/held")?;
    let events = count(&world, "SELECT count(*) FROM events")?;
    let held = pi::start(&attempt, &turn, &gate(&world)?)?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(argvs(&fake)?.is_empty(), "pi ran before its gate opened");
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Settled, "{facts:?}");
    // Its final assistant message, where a verifier's report block is read (docs/adr/ADR-028.md decision 15).
    assert_eq!(facts.final_text.as_deref(), Some("HOH_SAMPLE_OK"));
    assert_eq!(
        facts.native_session.as_deref(),
        Some(turn.launch.session_id.as_str())
    );
    assert!(facts.resolved_model.is_some(), "{facts:?}");
    assert!(facts.group_reaped);
    assert_eq!(argvs(&fake)?.len(), 1);
    assert_eq!(
        count(&world, "SELECT count(*) FROM events")?,
        events,
        "the store was written"
    );
    Ok(())
}

#[tokio::test]
async fn a_handled_prompt_names_no_native_session_to_resume() -> R {
    // M2T17R-551 (docs/adr/ADR-024.md decision 4): a prompt pi disposes of as `handled` (an extension command, an input
    // handler) starts no run, so pi writes no message and no session file; the turn is SETTLED (REQ-026) but names no
    // native session, so no later turn is sent to resume a session pi never persisted (it would be refused, for good,
    // as SESSION_NOT_FOUND). A turn whose run settled names its session (the test above).
    let world = World::new()?;
    let mut case = Case::load("rpc-prompt")?;
    let answer = case.response("p1")?;
    case.frames[answer]["data"]["disposition"] = json!("handled");
    case.frames.truncate(answer + 1);
    let fake = world.fake("handled", &case)?;
    let attempt = world.attempt_in("pi", "A1", "S1", "1.5.0").await?;
    let turn = world.turn(&fake, "logs/handled")?;
    let held = pi::start(&attempt, &turn, &gate(&world)?)?;
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Settled, "{facts:?}");
    assert_eq!(facts.native_session, None, "{facts:?}");
    Ok(())
}

#[tokio::test]
async fn pi_runner_mode_cancel_is_an_abort_only() -> R {
    // ADR-022 decision 14: the host's ladder is authoritative; the adapter sends Pi's abort and nothing more, even
    // when Pi ignores it past the turn's own graces.
    let world = World::new()?;
    let mut case = Case::load("rpc-abort")?.with_state()?;
    let start = case.position("agent_start")?;
    // It reads the abort (so it is logged), then answers nothing and never exits by itself.
    case.frames.truncate(start + 1);
    case.frames
        .push(json!({"hoh_wait": {"command": "abort", "count": 1}}));
    case.frames
        .push(json!({"hoh_hold": "/nonexistent/hoh-never"}));
    let fake = world.fake("deaf", &case)?;
    let attempt = world.attempt_in("pi", "A1", "S1", "1.5.0").await?;
    let mut turn = world.turn(&fake, "logs/deaf")?;
    turn.escalation = Escalation {
        native_grace: Duration::from_millis(300),
        term_grace: Duration::from_millis(300),
        ..turn.escalation
    };
    let held = pi::start(&attempt, &turn, &gate(&world)?)?;
    // Its identity while its gate waits to be opened, so it surely runs: its group is ended below only while its
    // leader is still this process (ADR-022 decision 10).
    let leader = hoh_agents::identity::of(held.pid)?.ok_or("the gate is not running")?;
    held.open.send(()).map_err(|()| "gate closed")?;
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !received(&fake)?.iter().any(|r| r["type"] == "prompt") {
        assert!(std::time::Instant::now() < end, "no prompt");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    held.cancel.notify_one();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let aborts = received(&fake)?
        .iter()
        .filter(|r| r["type"] == "abort")
        .count();
    let alive = !held.ended.is_finished();
    if let Ok(found) = hoh_agents::identity::find(
        Some(i64::from(leader.pid)),
        Some(&leader.boot_id),
        Some(&leader.start_id),
    )? {
        found.kill();
    }
    let facts = tokio::time::timeout(Duration::from_secs(20), held.ended).await??;
    assert_eq!(aborts, 1, "{facts:?}");
    assert!(alive, "the adapter ended the turn itself");
    Ok(())
}

/// CR-040: pi's `agent_end` as pi writes it (`JSON.stringify`, its key order), its one message's text `pad` bytes long.
fn long_agent_end(pad: usize) -> String {
    format!(
        r#"{{"type":"agent_end","messages":[{{"role":"assistant","content":[{{"type":"text","text":"{}"}}]}}],"willRetry":false}}"#,
        "x".repeat(pad)
    )
}

/// rpc-prompt with its `agent_end` replaced by `raw` written as it is in `writes` writes.
fn with_raw_end(raw: &str, writes: usize) -> R<Case> {
    let mut case = Case::load("rpc-prompt")?;
    let end = case.position("agent_end")?;
    case.frames[end] = json!({"hoh_raw": [raw, writes]});
    Ok(case)
}

const SKIP_REASON: &str = "known frame over the limit skipped";
const BOUND: usize = 1_048_576 + 65_536;

/// AC-027-05 (CR-040): a 1.5 MiB `agent_end` followed by `agent_settled` ends the turn SETTLED, written whole or in
/// seven writes ending CR LF: one skip diagnosis (type, length, sha256 of the whole frame, its first 4 KiB), the reply
/// noted, and the reader never held more than the limit and one read.
#[tokio::test]
async fn test_027_05_pi_a_1_5_mib_agent_end_is_skipped_and_the_turn_settles() -> R {
    let frame = long_agent_end(3 << 19);
    assert!(frame.len() > 3 << 19);
    for (writes, ending) in [(1, "\n"), (7, "\r\n")] {
        let world = World::new()?;
        let fake = world.fake("long", &with_raw_end(&format!("{frame}{ending}"), writes)?)?;
        let attempt = world.attempt("A1").await?;
        let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
        assert_eq!(
            (
                outcome.state,
                outcome.failure.as_deref(),
                outcome.settled_by
            ),
            (AttemptState::Settled, None, Some(SettledBy::AgentSettled)),
            "{writes} writes"
        );
        assert_eq!(outcome.reply.as_deref(), Some("HOH_SAMPLE_OK"));
        assert!(
            outcome.max_buffered.is_some_and(|n| n <= BOUND),
            "{:?}",
            outcome.max_buffered
        );
        let skipped: Vec<Value> = events(&world, "adapter.diagnostic")?
            .into_iter()
            .filter(|d| d["reason"] == SKIP_REASON)
            .collect();
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        let d = &skipped[0];
        assert_eq!(d["type"], json!("agent_end"));
        assert_eq!(d["length"], json!(frame.len()));
        assert_eq!(d["sha256"], json!(hex(frame.as_bytes())));
        assert_eq!(d["head"], json!(frame[..4096]));
        assert_eq!(d["attempt_id"], json!("A1"));
        // The raw log keeps every byte.
        let raw = std::fs::read(&outcome.stdout)?;
        assert!(raw.windows(frame.len()).any(|w| w == frame.as_bytes()));
    }
    Ok(())
}

/// AC-027-05 (CR-040): a version without `agent_settled` checks for idle after a skipped `agent_end` as after any.
#[tokio::test]
async fn test_027_05_pi_a_skipped_agent_end_checks_for_idle_without_agent_settled() -> R {
    let world = World::new()?;
    let mut case = with_raw_end(&format!("{}\n", long_agent_end(3 << 19)), 3)?;
    case.frames.retain(|f| f["type"] != "agent_settled");
    let mut idle = case.frames[case.response("s1")?].clone();
    idle["id"] = json!("s2");
    case.frames.push(idle);
    case.commands
        .push(("s2".to_owned(), "get_state".to_owned()));
    let fake = world.fake("long-idle", &case)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.settled_event = false;
    let outcome =
        tokio::time::timeout(Duration::from_secs(30), run(&world, &attempt, &turn)).await??;
    assert_eq!(
        (outcome.state, outcome.settled_by, outcome.state_queries),
        (AttemptState::Settled, Some(SettledBy::State), 1)
    );
    Ok(())
}

/// AC-027-05 (CR-040): a line over the limit whose head is not one of the known records fails as AC-027-03 says
/// (another type, a type only starting like agent_end, another key order), and so does a known one the stream ends
/// before its LF.
#[tokio::test]
async fn test_027_05_pi_an_unknown_head_or_a_cut_short_line_still_fails() -> R {
    let pad = "x".repeat(3 << 19);
    let cases = [
        (
            "other-type",
            format!(r#"{{"type":"agent_endx","messages":["{pad}"]}}"#) + "\n",
            false,
        ),
        (
            "key-order",
            format!(r#"{{"messages":["{pad}"],"type":"agent_end"}}"#) + "\n",
            false,
        ),
        ("cut-short", long_agent_end(3 << 19), true),
    ];
    for (name, raw, cut) in cases {
        let world = World::new()?;
        let mut case = with_raw_end(&raw, 3)?;
        if cut {
            // pi exits right after the line, before its LF.
            let at = case
                .frames
                .iter()
                .position(|f| f.get("hoh_raw").is_some())
                .ok_or("no raw line")?;
            case.frames.insert(at + 1, json!({"hoh_exit": 0}));
        }
        let fake = world.fake(name, &case)?;
        let attempt = world.attempt("A1").await?;
        let outcome = tokio::time::timeout(
            Duration::from_secs(30),
            run(&world, &attempt, &world.turn(&fake, "logs/A1")?),
        )
        .await??;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            (AttemptState::Failed, Some("PROTOCOL_FRAME_TOO_LARGE")),
            "{name}"
        );
        assert!(
            outcome.max_buffered.is_some_and(|n| n <= BOUND),
            "{name}: {:?}",
            outcome.max_buffered
        );
        let diagnosis = events(&world, "adapter.diagnostic")?
            .into_iter()
            .find(|d| d["reason"] == "PROTOCOL_FRAME_TOO_LARGE")
            .ok_or("no diagnosis")?;
        let length = usize::try_from(diagnosis["length"].as_u64().ok_or("no length")?)?;
        if cut {
            // Every byte of the cut line was read and counted, none kept.
            assert_eq!(length, raw.len(), "{name}");
            assert_eq!(
                diagnosis["prefix_sha256"],
                json!(hex(raw.as_bytes())),
                "{name}"
            );
        } else {
            assert!(length > 1 << 20 && length <= BOUND, "{name}: {length}");
        }
        assert_eq!(diagnosis["head"], json!(raw[..4096]), "{name}");
        assert!(
            !events(&world, "adapter.diagnostic")?
                .iter()
                .any(|d| d["reason"] == SKIP_REASON),
            "{name}"
        );
    }
    Ok(())
}

/// ADR-045 decision 6's rule table and allowed-terminal table: a byte-identical copy of the live driver's
/// crates/hoh-app/tests/public_streams_live/faults.rs (S2D-F-202).
mod faults;

/// S2C-01: these two recordings are `agent_end` `willRetry:false` whose last assistant `errorMessage` matches
/// `^(401|403) \{`. The product classifies them `Failed(BLOCKED_AUTH)`, inside the pi auth row. 402 stays
/// `PERMANENT_EXTERNAL` (`error_class` still reads no status; `provider_failure_class` only matches that envelope).
const PI_AGENT_END_AUTH: &[&str] = &[
    "pi/1.8.0/rpc-fault-401-authentication",
    "pi/1.8.0/rpc-fault-403-permission",
];

/// S2D-F-202 (DC-S2-VERDICT (V3)): every pi recording the rule table cites on the snapshot version (1.8.0), replayed
/// through the product's adapter, ends in a terminal state the allowed-terminal table lists for its cited frame's rule.
/// The two `agent_end` 401/403 recordings in [`PI_AGENT_END_AUTH`] pin `Failed(BLOCKED_AUTH)` (S2C-01).
#[tokio::test]
async fn s2c_cited_pi_fault_recordings_replay_to_an_allowed_terminal() -> R {
    let world = World::new()?;
    let mut cases: Vec<&faults::Cited> = faults::CITED
        .iter()
        .filter(|c| c.family == faults::Family::Pi)
        .collect();
    cases.dedup_by_key(|c| c.case);
    assert_eq!(cases.len(), 8, "{cases:?}");
    for c in cases {
        let (version, name) = c
            .case
            .strip_prefix("pi/")
            .and_then(|rest| rest.split_once('/'))
            .ok_or("case")?;
        let recorded = Case::load_at(&format!("{FAULTS}/{version}"), name)?;
        let (_, rule) = faults::first_fault(c.family, &recorded.frames)
            .ok_or(format!("{}: no fault frame", c.case))?;
        let id = format!("s2c-{name}");
        let fake = world.fake(&id, &recorded)?;
        let attempt = world.attempt_in("pi", &id, &id, version).await?;
        let mut turn = world.turn(&fake, &format!("logs/{id}"))?;
        // The recordings end on pi's own agent_settled: the replay ends there (the version rule is not under test).
        turn.launch.settled_event = recorded.frames.iter().any(|f| f["type"] == "agent_settled");
        turn.clock = Arc::new(FrozenClock::default());
        let outcome = tokio::time::timeout(Duration::from_secs(30), run(&world, &attempt, &turn))
            .await
            .map_err(|_| format!("{id}: the turn did not end"))??;
        let terminal = match outcome.state {
            AttemptState::Failed => {
                faults::Terminal::Failed(outcome.failure.as_deref().unwrap_or_default())
            }
            AttemptState::Cancelled => faults::Terminal::Cancelled,
            _ => faults::Terminal::Settled,
        };
        let inside = faults::allowed(c.family, rule, terminal);
        if PI_AGENT_END_AUTH.contains(&c.case) {
            // S2C-01: these two recordings pin Failed(BLOCKED_AUTH), inside the pi auth row.
            assert_eq!(
                (inside, outcome.failure.as_deref()),
                (true, Some("BLOCKED_AUTH")),
                "{}: agent_end 401/403 must be Failed(BLOCKED_AUTH)",
                c.case
            );
        } else {
            assert!(
                inside,
                "{}: {rule:?} ends {terminal:?}, outside the allowed-terminal table",
                c.case
            );
        }
    }
    Ok(())
}

/// ADAPTER-ITEM-RAW (REQ-011 / AC-011-05, REQ-014): real Pi producer paths persisting `adapter.ui_request`,
/// `adapter.ui_data`, `adapter.turn_failed`, and `adapter.prompt_refused` keep raw content in the store while
/// `sse_event_json` omits the held fields, names them in `raw_audit_only`, and never emits the secret-shaped vector.
#[tokio::test]
async fn test_011_05_adapter_item_raw_pi_producers_withhold_content_in_sse_and_keep_store() -> R {
    const SECRET: &str = "M4T09_NATIVE_FAULT_SECRET_c17d40b2";
    let bearer = format!("Authorization: Bearer {SECRET}");
    let world = World::new()?;

    // Path A: Pi turn emitting extension_ui_request (dialog -> adapter.ui_request, notify -> adapter.ui_data)
    // and an error assistant message_end (-> adapter.turn_failed).
    let mut ui_case = Case::load("rpc-prompt")?;
    let start = ui_case.position("agent_start")?;
    ui_case.frames.splice(
        start + 1..start + 1,
        [
            json!({
                "type": "extension_ui_request",
                "id": "airaw-confirm",
                "method": "confirm",
                "title": "Run command?",
                "message": bearer
            }),
            json!({
                "type": "extension_ui_request",
                "id": "airaw-notify",
                "method": "notify",
                "message": format!("api_key={SECRET}")
            }),
        ],
    );
    let end = ui_case.position("agent_end")?;
    ui_case.frames.insert(
        end,
        json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": format!("token={SECRET}")
            }
        }),
    );
    let fake_ui = world.fake("airaw-pi-ui", &ui_case)?;
    let a1 = world.attempt_in("pi", "PI-UI", "S-PI-1", "1.5.0").await?;
    let mut t1 = world.turn(&fake_ui, "logs/PI-UI")?;
    t1.launch.settled_event = true;
    t1.clock = Arc::new(FrozenClock::default());
    let _ = run(&world, &a1, &t1).await?;

    // Path B: Pi turn whose prompt command is refused (-> adapter.prompt_refused).
    let mut refuse_case = Case::load("rpc-no-provider")?;
    let at = refuse_case.response("p1")?;
    refuse_case.frames[at]["error"] = json!(format!("password={SECRET}"));
    let fake_refuse = world.fake("airaw-pi-refuse", &refuse_case)?;
    let a2 = world
        .attempt_in("pi", "PI-REFUSE", "S-PI-2", "1.5.0")
        .await?;
    let mut t2 = world.turn(&fake_refuse, "logs/PI-REFUSE")?;
    t2.clock = Arc::new(FrozenClock::default());
    let _ = run(&world, &a2, &t2).await?;

    let rows = world.store.reader()?.events_after(0, 1000)?;
    let find_row = |attempt_id: &str, kind: &str| {
        rows.iter()
            .find(|r| r.kind == kind && r.payload["attempt_id"] == attempt_id)
            .cloned()
            .ok_or_else(|| format!("missing stored row {attempt_id} {kind}"))
    };

    let ui_req = find_row("PI-UI", "adapter.ui_request")?;
    let ui_data = find_row("PI-UI", "adapter.ui_data")?;
    let turn_fail = find_row("PI-UI", "adapter.turn_failed")?;
    let refused = find_row("PI-REFUSE", "adapter.prompt_refused")?;

    // Stored rows retain raw audit content verbatim.
    assert!(ui_req.payload["request"].to_string().contains(SECRET));
    assert!(ui_data.payload["request"].to_string().contains(SECRET));
    assert!(
        turn_fail.payload["errorMessage"]
            .to_string()
            .contains(SECRET)
    );
    assert!(refused.payload["error"].to_string().contains(SECRET));

    for (label, row, expected_held) in [
        ("pi ui_request", &ui_req, vec!["request"]),
        ("pi ui_data", &ui_data, vec!["request"]),
        ("pi turn_failed", &turn_fail, vec!["errorMessage"]),
        ("pi prompt_refused", &refused, vec!["error"]),
    ] {
        let sent = hoh_core::persistence::sse_event_json(row);
        assert!(
            !sent.to_string().contains(SECRET),
            "{label}: SSE leaked secret: {sent}"
        );
        for key in &expected_held {
            assert!(
                sent["payload"].get(*key).is_none(),
                "{label}: SSE kept held key {key}: {sent}"
            );
        }
        assert_eq!(
            sent["payload"]["raw_audit_only"],
            json!(expected_held),
            "{label}: raw_audit_only mismatch: {sent}"
        );
    }
    for row in &rows {
        let sent = hoh_core::persistence::sse_event_json(row);
        assert!(
            !sent.to_string().contains(SECRET),
            "seq {} ({}): SSE leaked secret: {sent}",
            row.seq,
            row.kind
        );
    }
    Ok(())
}

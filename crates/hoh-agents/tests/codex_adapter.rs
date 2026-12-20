//! M1-T04 Codex adapter against fakes that replay recorded codex 0.166.0 traffic (TEST-024-01..03): `codex
//! app-server` by tests/fakes/app_server.py, `codex exec --json` by a bash replay. The adapter's results are checked
//! in the store it wrote: attempts, sessions, the input queue and events.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;

use common::{R, World, probed};
use hoh_agents::adapter::AttemptRef;
use hoh_agents::codex::{self, Launch, Mode, Outcome, Steer, SteerReceipt, Turn};
use hoh_agents::identity::group_empty;
use hoh_agents::process::Escalation;
use hoh_core::lifecycle::{AttemptState, InputState};
use hoh_core::persistence::{CancelLatch, CancelReceipt, NewInput};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/codex/0.166.0"
);
const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/app_server.py");

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn read(path: impl AsRef<Path>) -> R<String> {
    Ok(std::fs::read_to_string(path)?)
}

/// A recorded app-server case: the server frames and the method of each recorded request id.
struct Case {
    frames: Vec<Value>,
    requests: BTreeMap<i64, String>,
}

impl Case {
    fn load(name: &str) -> R<Case> {
        Case::load_dir(&format!("{FIXTURES}/{name}"))
    }

    /// The recorded case in `dir`.
    fn load_dir(dir: &str) -> R<Case> {
        let name = dir;
        let frames = read(format!("{name}/stdout.jsonl"))?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<Value>, _>>()?;
        let mut requests = BTreeMap::new();
        for line in read(format!("{name}/stdin.txt"))?.lines() {
            let Ok(m) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let (Some(id), Some(method)) = (m["id"].as_i64(), m["method"].as_str()) {
                requests.insert(id, method.to_owned());
            }
        }
        Ok(Case { frames, requests })
    }

    fn position(&self, method: &str) -> R<usize> {
        Ok(self
            .frames
            .iter()
            .position(|f| f["method"] == method)
            .ok_or(format!("no {method}"))?)
    }

    fn thread_id(&self) -> R<String> {
        Ok(self
            .frames
            .iter()
            .find_map(|f| f["result"]["thread"]["id"].as_str())
            .ok_or("no thread")?
            .to_owned())
    }
}

/// The help texts and the known notifications of codex 0.166.0, from the recording.
fn launch(program: &Path, cwd: &Path) -> R<Launch> {
    let schema: Value = serde_json::from_str(&read(format!(
        "{FIXTURES}/app-server-schema/ServerNotification.json"
    ))?)?;
    let requests: Value = serde_json::from_str(&read(format!(
        "{FIXTURES}/app-server-schema/ClientRequest.json"
    ))?)?;
    let client_notifications: Value = serde_json::from_str(&read(format!(
        "{FIXTURES}/app-server-schema/ClientNotification.json"
    ))?)?;
    Ok(Launch {
        program: program.to_path_buf(),
        app_server_help: Some(read(format!("{FIXTURES}/help-app-server.txt"))?),
        exec_help: read(format!("{FIXTURES}/help-exec.txt"))?,
        exec_resume_help: None,
        cwd: cwd.to_path_buf(),
        profile: hoh_agents::Profile::Yolo,
        resume: None,
        model: None,
        known: codex::known_notifications(&schema),
        requests: codex::listed_methods(&requests),
        client_notifications: codex::listed_methods(&client_notifications),
        capabilities: recorded_capabilities(),
    })
}

/// What `probe()` finds for the recorded codex 0.166.0: its schema has `thread/resume`, `turn/steer`,
/// `item/agentMessage/delta` and `thread/tokenUsage/updated` (compat_probe tests the probe itself).
fn recorded_capabilities() -> BTreeMap<String, Option<bool>> {
    probed(&[
        ("structured_events", true),
        ("resume", true),
        ("mid_turn_steer", true),
        ("partial_messages", true),
        ("token_usage", true),
    ])
}

/// Fakes, turns and runs for the tests.
trait Fakes {
    /// A fake `codex`: `app-server` replays `case` (or answers nothing if `None`), `exec` replays the recorded exec
    /// case `exec`; every invocation records its argv.
    fn fake(&self, name: &str, case: Option<&Case>, exec: &str, exit_when_done: bool)
    -> R<PathBuf>;
    fn turn(&self, program: &Path, logs: &str) -> R<Turn>;
    async fn attempt(&self, id: &str) -> R<AttemptRef>;
}

impl Fakes for World {
    fn fake(
        &self,
        name: &str,
        case: Option<&Case>,
        exec: &str,
        exit_when_done: bool,
    ) -> R<PathBuf> {
        let d = self.dir.path().join(name);
        std::fs::create_dir_all(&d)?;
        let frames = case.map_or(String::new(), |c| {
            c.frames.iter().map(|f| format!("{f}\n")).collect()
        });
        std::fs::write(d.join("frames.jsonl"), frames)?;
        let requests: BTreeMap<String, &String> = case
            .map(|c| c.requests.iter().map(|(k, v)| (k.to_string(), v)).collect())
            .unwrap_or_default();
        std::fs::write(d.join("requests.json"), serde_json::to_vec(&requests)?)?;
        let lines: Vec<String> = read(format!("{FIXTURES}/{exec}/stdout.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        for (i, line) in lines.iter().enumerate() {
            std::fs::write(d.join(format!("exec.{i:04}")), format!("{line}\n"))?;
        }
        let exit: i64 = serde_json::from_str::<Value>(
            &read(format!("{FIXTURES}/{exec}/meta.json")).unwrap_or_default(),
        )
        .ok()
        .and_then(|m| m["exit_code"].as_i64())
        .unwrap_or(0);
        let script = d.join("codex");
        std::fs::write(
            &script,
            format!(
                "#!/bin/bash\nd='{d}'\nprintf '%s\\n' \"$@\" > \"$d/argv.$$\"\n\
                 if [ \"$1\" = app-server ]; then exec python3 '{FAKE}' \"$d/frames.jsonl\" \"$d/requests.json\" \"$d/log\" {opt}; fi\n\
                 cat > \"$d/stdin.$$\"\nfor f in \"$d\"/exec.*; do [ -e \"$f\" ] && cat \"$f\"; done\nexit {exit}\n",
                d = d.display(),
                opt = if exit_when_done {
                    "--exit-when-done"
                } else {
                    ""
                },
            ),
        )?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        Ok(script)
    }

    fn turn(&self, program: &Path, logs: &str) -> R<Turn> {
        Ok(Turn {
            launch: launch(program, self.dir.path())?,
            prompt: "Reply with exactly HOH_SAMPLE_OK and nothing else.".to_owned(),
            logs: self.dir.path().join(logs),
            escalation: Escalation {
                native_grace: Duration::from_secs(2),
                term_grace: Duration::from_secs(1),
                ..Turn::default_escalation()
            },
            handshake_timeout: Duration::from_secs(10),
            deadline: Some(Duration::from_secs(60)),
            observe: None,
            public: None,
            spawner: hoh_core::spawn::Direct::shared(),
        })
    }

    async fn attempt(&self, id: &str) -> R<AttemptRef> {
        self.attempt_in("codex", id, "S1", "0.166.0").await
    }
}

/// The argv of every invocation of `fake`, in no particular order.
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

/// What the fake app-server received, as JSON values.
fn received(fake: &Path) -> R<Vec<Value>> {
    let path = fake.parent().ok_or("no dir")?.join("log/received.jsonl");
    Ok(read(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

/// Every method the adapter sent `fake` is in the App Server interface the probe requires (codex::APP_SERVER_REQUESTS
/// and APP_SERVER_CLIENT_NOTIFICATIONS), or is a gated request (APP_SERVER_GATED) that the launch's schema has, so
/// the probe never takes an App Server whose schema lacks something the adapter sends (M1R-04, M1T07R-28).
fn sent_only_its_interface(fake: &Path, launch: &Launch) -> R {
    let sent = received(fake)?;
    let methods: Vec<&str> = sent.iter().filter_map(|m| m["method"].as_str()).collect();
    assert!(!methods.is_empty(), "nothing was sent");
    for method in methods {
        let gated = codex::APP_SERVER_GATED
            .iter()
            .any(|(gated, _)| *gated == method && launch.requests.contains(method));
        assert!(
            codex::APP_SERVER_REQUESTS.contains(&method)
                || codex::APP_SERVER_CLIENT_NOTIFICATIONS.contains(&method)
                || gated,
            "{method} was sent but is not in the App Server interface of this launch"
        );
    }
    Ok(())
}

async fn run(world: &World, attempt: &AttemptRef, turn: &Turn) -> R<Outcome> {
    let (_steer, steers) = mpsc::channel(4);
    Ok(codex::run(&world.store, attempt, turn, &CancelLatch::new(), steers).await?)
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

/// Wait until the adapter recorded the active turn of `attempt_id`; `(threadId, turnId)`.
async fn active_turn(world: &World, attempt_id: &str) -> R<(String, String)> {
    for _ in 0..400 {
        if let Some(t) = events(world, "adapter.turn")?
            .iter()
            .find(|t| t["attempt_id"] == attempt_id)
        {
            return Ok((
                t["threadId"].as_str().ok_or("no thread")?.to_owned(),
                t["turnId"].as_str().ok_or("no turn")?.to_owned(),
            ));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err("no active turn".into())
}

#[tokio::test]
async fn test_024_01_a_recorded_turn_settles_in_handshake_order_with_one_unknown_event() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let unknown = json!({"method": "hoh/unrecorded", "params": {"note": "not in the 0.166.0 schema", "n": [1, 2]}});
    let at = case.position("turn/completed")?;
    case.frames.insert(at, unknown.clone());
    let fake = world.fake("turn", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::AppServer)
    );
    assert_eq!(outcome.reply.as_deref(), Some("HOH_SAMPLE_OK"));
    // The client spoke in the handshake order, and `initialized` only after the initialize response.
    let methods: Vec<String> = received(&fake)?
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        methods[..4],
        ["initialize", "initialized", "thread/start", "turn/start"]
    );
    sent_only_its_interface(&fake, &turn.launch)?;
    let trace: Vec<Value> = read(fake.parent().ok_or("no dir")?.join("log/trace.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let first_out = trace
        .iter()
        .position(|t| t["dir"] == "out")
        .ok_or("nothing sent")?;
    let initialized = trace
        .iter()
        .position(|t| t["dir"] == "in" && t["method"] == "initialized")
        .ok_or("no initialized")?;
    assert!(
        trace[first_out]["response"] == true && first_out < initialized,
        "{trace:?}"
    );
    // The store: the attempt, the session's thread and the resolved model of the thread/start response.
    let reader = world.store.reader()?;
    let row = reader.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(
        (row.state, row.resolved_model.as_deref()),
        (AttemptState::Settled, Some("gpt-6-astra"))
    );
    // The token usage of the last thread/tokenUsage/updated is the attempt's (M1T04R-19).
    let mut usage = case
        .frames
        .iter()
        .rev()
        .find(|f| f["method"] == "thread/tokenUsage/updated")
        .map(|f| f["params"]["tokenUsage"].clone())
        .ok_or("no token usage in the recording")?;
    // Beside it the native block an exec turn that resumes the thread is reduced by (DC-TOKACCT T8): 14634 + 8.
    usage["native"] = json!({"id": case.thread_id()?, "scale": "codex_components", "total_tokens": 14642,
                             "codex_thread_total": 14642, "clean_exit": true});
    assert_eq!(row.usage, Some(usage));
    let session = reader.session("S1")?.ok_or("no session")?;
    assert_eq!(session.native_id, Some(case.thread_id()?));
    assert_eq!(session.capabilities["mid_turn_steer"], true);
    // One item event per item/started and item/completed, each with its thread, turn and item.
    let recorded = case
        .frames
        .iter()
        .filter(|f| f["method"] == "item/started" || f["method"] == "item/completed")
        .count();
    let items = events(&world, "adapter.item")?;
    assert_eq!(items.len(), recorded);
    assert!(
        items.iter().all(|i| i["threadId"].is_string()
            && i["turnId"].is_string()
            && i["itemId"].is_string()),
        "{items:?}"
    );
    // The raw log is what the fake sent; the unknown notification is kept as it was, once.
    let sent = std::fs::read(fake.parent().ok_or("no dir")?.join("log/sent.jsonl"))?;
    assert_eq!(outcome.stdout_sha256, hex(&sent));
    assert_eq!(hex(&std::fs::read(&outcome.stdout)?), hex(&sent));
    let unknowns = events(&world, "adapter.unknown_event")?;
    assert_eq!(unknowns.len(), 1);
    assert_eq!(unknowns[0]["frame"], unknown);
    assert!(group_empty(outcome.pid.ok_or("no pid")?));
    Ok(())
}

#[tokio::test]
async fn test_024_02_interrupt_unauthorized_eof_and_resume() -> R {
    let world = World::new()?;
    // (a) A cancel mid-turn sends turn/interrupt for the active thread and turn; the turn ends interrupted.
    let fake = world.fake(
        "interrupt",
        Some(&Case::load("app-server-interrupt")?),
        "exec",
        false,
    )?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let cancel = CancelLatch::new();
    let (_steer, steers) = mpsc::channel(4);
    let running = codex::run(&world.store, &attempt, &turn, &cancel, steers);
    let trigger = async {
        let active = active_turn(&world, "A1").await?;
        assert_eq!(cancel.request(), CancelReceipt::Accepted);
        Ok::<(String, String), Box<dyn std::error::Error>>(active)
    };
    let (a, active) = tokio::join!(running, trigger);
    let (a, (thread, turn_id)) = (a?, active?);
    assert_eq!(a.state, AttemptState::Cancelled);
    let interrupt = received(&fake)?
        .into_iter()
        .find(|m| m["method"] == "turn/interrupt")
        .ok_or("no turn/interrupt")?;
    assert_eq!(
        interrupt["params"],
        json!({"threadId": thread, "turnId": turn_id})
    );
    sent_only_its_interface(&fake, &turn.launch)?;
    assert_eq!(a.status.as_deref(), Some("interrupted"));
    assert!(group_empty(a.pid.ok_or("no pid")?));
    let row = world.store.reader()?.attempt("A1")?.ok_or("no A1")?;
    assert_eq!(
        (row.state, row.cancel_requested),
        (AttemptState::Cancelled, true)
    );
    let session = world.store.reader()?.session("S1")?.ok_or("no S1")?;
    assert_eq!(session.native_id.as_deref(), Some(thread.as_str()));

    // (b) turn/completed failed with codexErrorInfo=unauthorized: synthesized from the recorded turn by the 0.166.0
    // schema (CR-003: the value was never recorded), so check that the schema names the values used.
    let schema: Value = serde_json::from_str(&read(format!(
        "{FIXTURES}/app-server-schema/codex_app_server_protocol.v2.schemas.json"
    ))?)?;
    let defs = &schema["definitions"];
    assert!(
        defs["TurnStatus"]["enum"]
            .as_array()
            .is_some_and(|e| e.contains(&json!("failed")))
    );
    assert!(
        defs["CodexErrorInfo"]["anyOf"][0]["enum"]
            .as_array()
            .is_some_and(|e| e.contains(&json!("unauthorized")))
    );
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("turn/completed")?;
    case.frames[at]["params"]["turn"]["status"] = json!("failed");
    case.frames[at]["params"]["turn"]["error"] = json!({"message": "401 Unauthorized", "codexErrorInfo": "unauthorized", "additionalDetails": null});
    let fake = world.fake("unauthorized", Some(&case), "exec", false)?;
    let attempt = world.attempt_in("codex", "A2", "S2", "0.166.0").await?;
    let b = run(&world, &attempt, &world.turn(&fake, "logs/A2")?).await?;
    assert_eq!(
        (b.state, b.failure.as_deref()),
        (AttemptState::Failed, Some("BLOCKED_AUTH"))
    );
    let failed = events(&world, "adapter.turn_failed")?;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["blocked_reason"], "BLOCKED_AUTH");
    assert_eq!(failed[0]["retry"], "none");
    assert!(group_empty(b.pid.ok_or("no pid")?));

    // (c) The stream ends mid-turn: never SETTLED.
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("turn/started")?;
    case.frames.truncate(at + 1);
    let fake = world.fake("eof", Some(&case), "exec", true)?;
    let attempt = world.attempt_in("codex", "A3", "S3", "0.166.0").await?;
    let c = run(&world, &attempt, &world.turn(&fake, "logs/A3")?).await?;
    assert!(
        matches!(c.state, AttemptState::Failed | AttemptState::UnknownEffect),
        "{:?} {:?}",
        c.state,
        c.failure
    );
    assert!(group_empty(c.pid.ok_or("no pid")?));

    // resume: a new process for (a)'s session sends thread/resume with (a)'s thread, not thread/start.
    let mut case = Case::load("app-server-resume")?;
    let recorded = case.thread_id()?;
    for f in &mut case.frames {
        *f = serde_json::from_str(&f.to_string().replace(&recorded, &thread))?;
    }
    let fake = world.fake("resume", Some(&case), "exec", false)?;
    let attempt = world.attempt("A4").await?;
    let mut turn = world.turn(&fake, "logs/A4")?;
    turn.launch.resume = world
        .store
        .reader()?
        .session("S1")?
        .and_then(|s| s.native_id);
    assert_eq!(turn.launch.resume.as_deref(), Some(thread.as_str()));
    let resumed = run(&world, &attempt, &turn).await?;
    let got = received(&fake)?;
    let resume = got
        .iter()
        .find(|m| m["method"] == "thread/resume")
        .ok_or("no thread/resume")?;
    assert_eq!(resume["params"]["threadId"], json!(thread));
    assert!(!got.iter().any(|m| m["method"] == "thread/start"));
    sent_only_its_interface(&fake, &turn.launch)?;
    assert_eq!(resumed.state, AttemptState::Settled);
    // Every notification of the resumed run (deprecationNotice, thread/goal/cleared, ...) is in the 0.166.0 schema.
    let unknown: Vec<Value> = events(&world, "adapter.unknown_event")?
        .into_iter()
        .filter(|e| e["attempt_id"] == "A4")
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
    // No retry was made: one attempt per case, none created by the adapter.
    assert_eq!(count(&world, "SELECT count(*) FROM attempts")?, 4);
    assert_eq!(
        count(
            &world,
            "SELECT count(*) FROM outbox WHERE next_retry_at IS NOT NULL"
        )?,
        0
    );
    Ok(())
}

/// Queue a steer input and send it to the adapter; the receipt arrives on the returned channel.
async fn steer(
    world: &World,
    tx: &mpsc::Sender<Steer>,
    id: &str,
    text: &str,
    expected_turn: Option<&str>,
) -> R<oneshot::Receiver<SteerReceipt>> {
    world
        .store
        .enqueue_input(NewInput {
            input_id: id.to_owned(),
            run_id: "R".to_owned(),
            kind: "STEER".to_owned(),
            target_role: Some("developer".to_owned()),
            payload: json!({"text": text}),
        })
        .await?;
    let (reply, receipt) = oneshot::channel();
    tx.send(Steer {
        input_id: id.to_owned(),
        text: text.to_owned(),
        expected_turn: expected_turn.map(str::to_owned),
        reply,
    })
    .await
    .map_err(|_| "the adapter dropped its steer channel")?;
    Ok(receipt)
}

fn input_state(world: &World, id: &str) -> R<InputState> {
    Ok(world.store.reader()?.input(id)?.ok_or("no input")?.state)
}

#[tokio::test]
async fn test_024_03_degraded_exec_steer_and_missing_flag() -> R {
    let world = World::new()?;
    // ① without an app-server, and with one whose initialize is "method not found": exec --json, no steer.
    let mut not_found = Case {
        frames: Vec::new(),
        requests: BTreeMap::new(),
    };
    not_found.requests.insert(0, "initialize".to_owned());
    not_found.frames.push(
        json!({"id": 0, "error": {"code": -32601, "message": "Method not found: initialize"}}),
    );
    for (i, case) in [None, Some(&not_found)].into_iter().enumerate() {
        let name = format!("degraded-{i}");
        let fake = world.fake(&name, case, "exec", false)?;
        let attempt = world.attempt(&format!("A{i}")).await?;
        let mut turn = world.turn(&fake, &format!("logs/{name}"))?;
        if case.is_none() {
            turn.launch.app_server_help = None;
        }
        let (tx, steers) = mpsc::channel(4);
        let receipt = steer(
            &world,
            &tx,
            &format!("I{i}"),
            "Stop and reply STEERED.",
            None,
        )
        .await?;
        let outcome =
            codex::run(&world.store, &attempt, &turn, &CancelLatch::new(), steers).await?;
        assert_eq!(
            (outcome.state, outcome.mode),
            (AttemptState::Settled, Mode::Exec),
            "{name}"
        );
        assert_eq!(
            receipt.await?,
            SteerReceipt::CapabilityUnsupported,
            "{name}"
        );
        assert_eq!(outcome.reply.as_deref(), Some("HOH_SAMPLE_OK"), "{name}");
        assert_eq!(
            input_state(&world, &format!("I{i}"))?,
            InputState::Queued,
            "{name}"
        );
        let exec = argvs(&fake)?
            .into_iter()
            .find(|a| a.first().map(String::as_str) == Some("exec"))
            .ok_or("exec never ran")?;
        assert_eq!(exec[..2], ["exec", "--json"], "{name}");
        assert!(exec.iter().any(|a| a == codex::YOLO_FLAG), "{exec:?}");
        assert_eq!(outcome.args[..2], ["exec", "--json"]);
        let session = world.store.reader()?.session("S1")?.ok_or("no session")?;
        assert_eq!(session.capabilities["mid_turn_steer"], false, "{name}");
        assert_eq!(
            session.native_id.as_deref(),
            Some("01a1a3fe-be5e-7d50-9545-92d20e884ca3")
        );
        let degraded: Vec<Value> = events(&world, "adapter.degraded")?
            .into_iter()
            .filter(|e| e["attempt_id"] == format!("A{i}"))
            .collect();
        assert_eq!(degraded.len(), 1, "{name}: {degraded:?}");
    }

    // A stale expectedTurnId is refused by codex: REJECTED; a steer for the active turn is delivered and applied.
    let fake = world.fake(
        "steer",
        Some(&Case::load("app-server-steer")?),
        "exec",
        false,
    )?;
    let attempt = world.attempt("A5").await?;
    let turn = world.turn(&fake, "logs/A5")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        let (_, turn_id) = active_turn(&world, "A5").await?;
        let stale = steer(
            &world,
            &tx,
            "I5",
            "Stop and reply STEERED.",
            Some("hoh-stale-turn-id"),
        )
        .await?;
        let stale = stale.await?;
        let current = steer(
            &world,
            &tx,
            "I6",
            "Stop running the command now and reply exactly STEERED.",
            None,
        )
        .await?;
        Ok::<(SteerReceipt, SteerReceipt, String), Box<dyn std::error::Error>>((
            stale,
            current.await?,
            turn_id,
        ))
    };
    let (outcome, steering) = tokio::join!(running, steering);
    let (outcome, (stale, current, turn_id)) = (outcome?, steering?);
    assert!(matches!(stale, SteerReceipt::Rejected { .. }), "{stale:?}");
    assert_eq!(input_state(&world, "I5")?, InputState::Rejected);
    assert_eq!(
        current,
        SteerReceipt::Delivered {
            turn_id: turn_id.clone()
        }
    );
    assert_eq!(input_state(&world, "I6")?, InputState::Applied);
    let steers: Vec<Value> = received(&fake)?
        .into_iter()
        .filter(|m| m["method"] == "turn/steer")
        .collect();
    assert_eq!(steers[0]["params"]["expectedTurnId"], "hoh-stale-turn-id");
    assert_eq!(steers[1]["params"]["expectedTurnId"], json!(turn_id));
    assert_eq!(outcome.state, AttemptState::Settled);

    // ② exec without the YOLO flag and no app-server: nothing starts.
    let fake = world.fake("no-yolo", None, "exec", false)?;
    let attempt = world.attempt("A7").await?;
    let mut turn = world.turn(&fake, "logs/no-yolo")?;
    turn.launch.app_server_help = None;
    turn.launch.exec_help = turn.launch.exec_help.replace(codex::YOLO_FLAG, "");
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("BLOCKED_CAPABILITY"))
    );
    assert!(argvs(&fake)?.is_empty(), "no process may start");
    let row = world.store.reader()?.attempt("A7")?.ok_or("no A7")?;
    assert_eq!(row.failure_reason.as_deref(), Some("BLOCKED_CAPABILITY"));
    Ok(())
}

/// Approvals and user-input requests are answered at once by the headless policy: declined or refused, never a
/// made-up human choice, each recorded (REQ-024).
#[tokio::test]
async fn server_requests_are_answered_at_once_without_a_human_choice() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("turn/completed")?;
    let thread = case.thread_id()?;
    case.frames.insert(
        at,
        json!({"id": 900, "method": "item/commandExecution/requestApproval",
               "params": {"threadId": thread, "turnId": "t", "itemId": "i", "command": "rm -rf /tmp/x"}}),
    );
    case.frames.insert(
        at + 1,
        json!({"id": 901, "method": "item/tool/requestUserInput",
               "params": {"threadId": thread, "turnId": "t", "itemId": "j", "questions": []}}),
    );
    let fake = world.fake("requests", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    let got = received(&fake)?;
    let answer = |id: i64| {
        got.iter()
            .find(|m| m["id"] == id && m.get("method").is_none())
            .cloned()
    };
    assert_eq!(
        answer(900).ok_or("900 unanswered")?["result"],
        json!({"decision": "decline"})
    );
    let refused = answer(901).ok_or("901 unanswered")?;
    assert!(
        refused["error"]["code"].is_i64() && refused.get("result").is_none(),
        "{refused}"
    );
    let recorded = events(&world, "adapter.server_request")?;
    assert_eq!(
        recorded
            .iter()
            .map(|e| e["method"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        [
            "item/commandExecution/requestApproval",
            "item/tool/requestUserInput"
        ]
    );
    Ok(())
}

/// An interrupt codex never answers: after the native grace SIGTERM and SIGKILL go to the group; still CANCELLED.
#[tokio::test]
async fn an_unanswered_interrupt_escalates_to_the_group_after_the_native_grace() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-interrupt")?;
    // The recorded turn/interrupt response, and everything after it, never comes.
    let interrupt = case
        .requests
        .iter()
        .find(|(_, m)| *m == "turn/interrupt")
        .map(|(id, _)| *id)
        .ok_or("no turn/interrupt")?;
    case.requests.remove(&interrupt);
    let fake = world.fake("deaf", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let cancel = CancelLatch::new();
    let (_steer, steers) = mpsc::channel(4);
    let running = codex::run(&world.store, &attempt, &turn, &cancel, steers);
    let trigger = async {
        active_turn(&world, "A1").await?;
        cancel.request();
        Ok::<std::time::Instant, Box<dyn std::error::Error>>(std::time::Instant::now())
    };
    let (outcome, at) = tokio::join!(running, trigger);
    let (outcome, at) = (outcome?, at?);
    assert_eq!(outcome.state, AttemptState::Cancelled);
    assert!(
        received(&fake)?
            .iter()
            .any(|m| m["method"] == "turn/interrupt")
    );
    let signals: Vec<_> = outcome.steps.iter().map(|s| (s.signal, s.target)).collect();
    use hoh_agents::process::{Signal, Target};
    assert_eq!(
        signals.first(),
        Some(&(Signal::Terminate, Target::Group)),
        "{signals:?}"
    );
    // The grace is waited, but not much longer.
    let took = at.elapsed();
    assert!(took >= turn.escalation.native_grace, "{took:?}");
    assert!(
        took <= turn.escalation.native_grace + turn.escalation.term_grace + Duration::from_secs(3),
        "{took:?}"
    );
    assert!(group_empty(outcome.pid.ok_or("no pid")?));
    Ok(())
}

/// The deadline interrupts the turn like a cancel, and the turn fails as DEADLINE_EXCEEDED.
#[tokio::test]
async fn a_deadline_interrupts_the_turn_and_fails_it() -> R {
    // The deadline counts from the drive's start: an active turn is interrupted (turn/interrupt, status
    // "interrupted"); one not active yet is stopped hard (no turn/interrupt, no status). Which comes first is not the
    // test's to choose (a slow runner took 500 ms to make the turn active: CI run 42783826001), so each run asserts the
    // path its order took, and the deadline doubles until the interrupt has been seen, at most four times (ADR-022
    // decision 10, convention v2: look again within a bound, never take one order for granted).
    let world = World::new()?;
    let case = Case::load("app-server-interrupt")?;
    let mut interrupted = false;
    for (i, millis) in [500, 1_000, 2_000, 4_000].into_iter().enumerate() {
        let id = format!("A{}", i + 1);
        let fake = world.fake(&format!("slow-{i}"), Some(&case), "exec", false)?;
        let attempt = world.attempt(&id).await?;
        let mut turn = world.turn(&fake, &format!("logs/{id}"))?;
        turn.deadline = Some(Duration::from_millis(millis));
        let outcome = run(&world, &attempt, &turn).await?;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            (AttemptState::Failed, Some("DEADLINE_EXCEEDED")),
            "{millis} ms"
        );
        let sent = received(&fake)?
            .iter()
            .any(|m| m["method"] == "turn/interrupt");
        match outcome.status.as_deref() {
            Some("interrupted") => assert!(sent, "{millis} ms: interrupted without turn/interrupt"),
            None => assert!(!sent, "{millis} ms: stopped hard after a turn/interrupt"),
            other => return Err(format!("{millis} ms: status {other:?}").into()),
        }
        let row = world.store.reader()?.attempt(&id)?.ok_or("no attempt")?;
        assert_eq!(
            (row.state, row.cancel_requested),
            (AttemptState::Failed, false),
            "{millis} ms"
        );
        if sent {
            interrupted = true;
            break;
        }
    }
    assert!(
        interrupted,
        "the turn was never active before its deadline, up to 4 s"
    );
    Ok(())
}

/// The other order, made certain: the fake pauses 1 s before its first frame, past the 500 ms deadline, so no turn is
/// active when it comes and the stop is hard (no turn/interrupt, no status), still DEADLINE_EXCEEDED.
#[tokio::test]
async fn a_deadline_before_the_turn_is_active_stops_it_hard() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-interrupt")?;
    case.frames.insert(0, json!({"hoh_sleep": 1.0}));
    let fake = world.fake("late", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.deadline = Some(Duration::from_millis(500));
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("DEADLINE_EXCEEDED"))
    );
    assert_eq!(outcome.status, None);
    assert!(
        !received(&fake)?
            .iter()
            .any(|m| m["method"] == "turn/interrupt")
    );
    // The hard stop's row, on this order every run (CIR-057).
    let row = world.store.reader()?.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(
        (row.state, row.cancel_requested),
        (AttemptState::Failed, false)
    );
    Ok(())
}

/// An `error` notification that codex will retry is recorded and is no end of the turn.
#[tokio::test]
async fn an_error_codex_retries_is_no_end() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("turn/completed")?;
    let thread = case.thread_id()?;
    case.frames.insert(
        at,
        json!({"method": "error", "params": {"threadId": thread, "turnId": "t", "willRetry": true,
               "error": {"message": "stream disconnected", "codexErrorInfo": "serverOverloaded"}}}),
    );
    let fake = world.fake("retry", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    let errors = events(&world, "adapter.error")?;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["willRetry"], true);
    Ok(())
}

/// Replace the exec lines a fake replays.
fn rewrite_exec(fake: &Path, lines: &[Value]) -> R {
    let d = fake.parent().ok_or("no dir")?;
    for entry in std::fs::read_dir(d)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("exec."))
        {
            std::fs::remove_file(path)?;
        }
    }
    for (i, line) in lines.iter().enumerate() {
        std::fs::write(d.join(format!("exec.{i:04}")), format!("{line}\n"))?;
    }
    Ok(())
}

/// exec's recorded failures (CR-003): a 401 in turn.failed or in an earlier `error` event is BLOCKED_AUTH; another
/// failure keeps its own reason.
#[tokio::test]
async fn exec_failures_are_classified_from_the_recording() -> R {
    let world = World::new()?;
    let recorded: Vec<Value> = read(format!("{FIXTURES}/exec-unauthenticated/stdout.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    // Only the earlier `error` events say 401.
    let mut hinted = recorded.clone();
    let last = hinted.len() - 1;
    assert_eq!(hinted[last]["type"], "turn.failed");
    hinted[last]["error"]["message"] = json!("stream disconnected before completion");
    for (i, (exec, lines, reason)) in [
        ("exec-unauthenticated", None, "BLOCKED_AUTH"),
        ("exec-unauthenticated", Some(&hinted), "BLOCKED_AUTH"),
        ("exec-turn-failed", None, "turn failed"),
    ]
    .into_iter()
    .enumerate()
    {
        let fake = world.fake(&format!("exec-failed-{i}"), None, exec, false)?;
        if let Some(lines) = lines {
            rewrite_exec(&fake, lines)?;
        }
        let attempt = world.attempt(&format!("A{i}")).await?;
        let mut turn = world.turn(&fake, &format!("logs/exec-failed-{i}"))?;
        turn.launch.app_server_help = None;
        let outcome = run(&world, &attempt, &turn).await?;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref(), outcome.mode),
            (AttemptState::Failed, Some(reason), Mode::Exec),
            "{exec} {i}"
        );
        let failed: Vec<Value> = events(&world, "adapter.turn_failed")?
            .into_iter()
            .filter(|e| e["attempt_id"] == format!("A{i}"))
            .collect();
        let blocked = (reason == "BLOCKED_AUTH").then_some("BLOCKED_AUTH");
        assert_eq!(failed.len(), 1, "{exec} {i}");
        assert_eq!(failed[0]["blocked_reason"], json!(blocked), "{exec} {i}");
    }
    Ok(())
}

/// A turn codex reports interrupted without our cancel is CANCELLED, with no cancel recorded as requested.
#[tokio::test]
async fn an_interrupted_turn_is_cancelled_without_a_cancel_request() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("turn/completed")?;
    case.frames[at]["params"]["turn"]["status"] = json!("interrupted");
    let fake = world.fake("interrupted", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(
        (outcome.state, outcome.failure),
        (AttemptState::Cancelled, None)
    );
    let row = world.store.reader()?.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(
        (row.state, row.cancel_requested),
        (AttemptState::Cancelled, false)
    );
    Ok(())
}

/// Notifications of another thread or turn neither end this turn nor change its reply or items (M1T04R-01), also
/// when they come before this turn's id is known.
#[tokio::test]
async fn notifications_of_another_thread_or_turn_are_not_this_turns() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let thread = case.thread_id()?;
    let foreign_done = |thread: &str, turn: &str| {
        json!({"method": "turn/completed", "params": {"threadId": thread,
               "turn": {"id": turn, "status": "completed", "items": [], "error": null}}})
    };
    let foreign_reply = json!({"method": "item/completed", "params": {"threadId": thread, "turnId": "other-turn",
        "item": {"type": "agentMessage", "id": "m-x", "text": "FOREIGN_REPLY"}}});
    // Before turn/start is answered (this turn's id unknown yet) and after it.
    let start = case
        .frames
        .iter()
        .position(|f| f["id"] == 2)
        .ok_or("no turn/start response")?;
    // An item of this very turn before its id is known: kept, and counted once the id is known.
    let early_item = case
        .frames
        .iter()
        .find(|f| f["method"] == "item/completed")
        .cloned()
        .ok_or("no item")?;
    case.frames.insert(start, early_item);
    let start = start + 1;
    case.frames
        .insert(start, foreign_done("other-thread", "t-1"));
    case.frames
        .insert(start + 1, foreign_done(&thread, "other-turn"));
    case.frames.insert(start + 2, foreign_reply.clone());
    let done = case.position("turn/completed")?;
    let late = case.frames[done..]
        .iter()
        .position(|f| f["method"] == "turn/completed")
        .ok_or("no end")?
        + done;
    case.frames.insert(late, foreign_reply.clone());
    case.frames
        .insert(late + 1, foreign_done(&thread, "other-turn"));
    let ours = Case::load("app-server-turn")?
        .frames
        .iter()
        .filter(|f| f["method"] == "item/started" || f["method"] == "item/completed")
        .count();
    let fake = world.fake("foreign", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    assert_eq!(outcome.reply.as_deref(), Some("HOH_SAMPLE_OK"));
    assert_eq!(
        events(&world, "adapter.item")?.len(),
        ours + 1,
        "this turn's early item was dropped"
    );

    // Only another turn's end, then the stream ends: not SETTLED.
    let mut case = Case::load("app-server-turn")?;
    let start = case
        .frames
        .iter()
        .position(|f| f["id"] == 2)
        .ok_or("no turn/start response")?;
    case.frames.truncate(start + 1);
    case.frames.push(foreign_done(&thread, "other-turn"));
    case.frames.push(foreign_done("other-thread", "t-2"));
    let fake = world.fake("foreign-only", Some(&case), "exec", true)?;
    let attempt = world.attempt_in("codex", "A2", "S2", "0.166.0").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A2")?).await?;
    assert_ne!(
        outcome.state,
        AttemptState::Settled,
        "{:?}",
        outcome.failure
    );
    let row = world.store.reader()?.attempt("A2")?.ok_or("no A2")?;
    assert_ne!(row.state, AttemptState::Settled);
    Ok(())
}

/// An initialize answer that comes after the handshake timed out does not undo the move to exec (M1T04R-02).
#[tokio::test]
async fn a_late_initialize_answer_does_not_undo_the_degradation() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    case.frames.insert(0, json!({"hoh_sleep": 0.4}));
    let fake = world.fake("late", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.handshake_timeout = Duration::from_millis(50);
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::Exec)
    );
    let row = world.store.reader()?.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(row.state, AttemptState::Settled);
    assert!(row.ended_at.is_some());
    assert_eq!(events(&world, "adapter.degraded")?.len(), 1);
    Ok(())
}

/// App Server and exec events of one attempt never collide (M1T04R-03).
#[tokio::test]
async fn app_server_and_exec_events_of_one_attempt_do_not_collide() -> R {
    let world = World::new()?;
    let mut case = Case {
        frames: Vec::new(),
        requests: BTreeMap::new(),
    };
    case.requests.insert(0, "initialize".to_owned());
    case.frames
        .push(json!({"method": "hoh/unrecorded", "params": {}}));
    case.frames
        .push(json!({"id": 0, "error": {"code": -32601, "message": "Method not found"}}));
    let fake = world.fake("collide", Some(&case), "exec", false)?;
    let mut lines: Vec<Value> = read(format!("{FIXTURES}/exec/stdout.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    lines.insert(1, json!({"type": "hoh.unrecorded"}));
    lines.insert(2, json!("not an object"));
    rewrite_exec(&fake, &lines)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::Exec)
    );
    assert_eq!(events(&world, "adapter.unknown_event")?.len(), 2);
    Ok(())
}

/// After the app-server exits, a prompt still being written (its stdin held open, unread, by a process outside the
/// group) does not hold the turn up (M1T04R-04).
#[tokio::test]
async fn an_unwritten_prompt_does_not_hold_up_the_end() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let thread_response = case
        .frames
        .iter()
        .position(|f| f["id"] == 1)
        .ok_or("no thread response")?;
    case.frames.truncate(thread_response + 1);
    let fake = world.fake("holder", Some(&case), "exec", true)?;
    // The fake leaves a sleeper in its own session holding stdin's read end (`<&0`: bash gives a background job
    // /dev/null otherwise) and reading nothing. It records the sleeper's stat line (a builtin read, while the sleeper
    // surely runs), so the test ends the sleeper and never a process given its number later (ADR-022 decision 10).
    let d = fake.parent().ok_or("no dir")?.to_path_buf();
    let script = read(&fake)?.replace(
        "if [ \"$1\" = app-server ]; then exec",
        &format!(
            "if [ \"$1\" = app-server ]; then setsid sleep 30 <&0 >/dev/null 2>&1 & read -r s < /proc/$!/stat; printf '%s\\n' \"$s\" > '{}/sleeper.stat'; exec",
            d.display()
        ),
    );
    std::fs::write(&fake, script)?;
    let attempt = world.attempt("A1").await?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.prompt = "p".repeat(4 << 20);
    let started = std::time::Instant::now();
    let outcome = tokio::time::timeout(Duration::from_secs(20), run(&world, &attempt, &turn)).await;
    let took = started.elapsed();
    if let Ok(stat) = std::fs::read(d.join("sleeper.stat")) {
        let pid = String::from_utf8_lossy(&stat)
            .split_whitespace()
            .next()
            .and_then(|pid| pid.parse::<u32>().ok());
        let start = hoh_agents::identity::after_command_name(&stat)
            .and_then(|fields| fields.split_whitespace().nth(19));
        if let (Some(pid), Some(start)) = (pid, start) {
            let _ = hoh_agents::identity::signal_if_same(pid, start, rustix::process::Signal::TERM);
        }
    }
    let outcome = outcome??;
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_ne!(outcome.state, AttemptState::Settled);
    Ok(())
}

/// A steer whose user message arrives before codex's answer to turn/steer still ends APPLIED (M1T04R-05).
#[tokio::test]
async fn a_steer_seen_before_its_answer_is_applied() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-steer")?;
    let text = "Stop running the command now and reply exactly STEERED.";
    let item = case
        .frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["content"][0]["text"] == text
        })
        .ok_or("no steer item")?;
    let moved = case.frames.remove(item);
    let ack = case
        .frames
        .iter()
        .position(|f| f["id"] == 4)
        .ok_or("no steer answer")?;
    // codex can only show the steer's message once it has the steer: wait for the turn/steer, then the message, then
    // the answer.
    case.frames.insert(
        ack,
        json!({"hoh_wait": {"method": "turn/steer", "count": 1}}),
    );
    case.frames.insert(ack + 1, moved);
    // The stale steer is not part of this case.
    let stale = case
        .frames
        .iter()
        .position(|f| f["id"] == 3)
        .ok_or("no stale answer")?;
    case.frames.remove(stale);
    case.requests.remove(&3);
    let fake = world.fake("early-item", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        active_turn(&world, "A1").await?;
        let receipt = steer(&world, &tx, "I1", text, None).await?;
        Ok::<SteerReceipt, Box<dyn std::error::Error>>(receipt.await?)
    };
    let (outcome, receipt) = tokio::join!(running, steering);
    let (outcome, receipt) = (outcome?, receipt?);
    assert!(
        matches!(receipt, SteerReceipt::Delivered { .. }),
        "{receipt:?}"
    );
    assert_eq!(input_state(&world, "I1")?, InputState::Applied);
    assert_eq!(outcome.state, AttemptState::Settled);
    sent_only_its_interface(&fake, &turn.launch)?;
    Ok(())
}

/// A tool that started before the stream ended leaves an UNKNOWN_EFFECT attempt in the store, ended, for the
/// reconciler — over the App Server, also when this turn's id was never confirmed, and over exec (M1T04R-06/07).
#[tokio::test]
async fn a_tool_started_before_the_stream_ended_is_an_unknown_effect() -> R {
    let world = World::new()?;
    // Turn known: the interrupt case cut right after its command started.
    let mut case = Case::load("app-server-interrupt")?;
    let tool = case
        .frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["type"] == "commandExecution"
        })
        .ok_or("no command")?;
    let command = case.frames[tool].clone();
    case.frames.truncate(tool + 1);
    // Turn never confirmed: this thread's turn and command arrive before turn/start is answered, then the stream ends.
    let mut early = Case::load("app-server-interrupt")?;
    let start = early
        .frames
        .iter()
        .position(|f| f["id"] == 2)
        .ok_or("no turn/start answer")?;
    let started = early
        .frames
        .iter()
        .find(|f| f["method"] == "turn/started")
        .cloned()
        .ok_or("no turn/started")?;
    early.frames.truncate(start);
    early.frames.push(started);
    early.frames.push(command);
    for (i, case) in [case, early].iter().enumerate() {
        let fake = world.fake(&format!("tool-eof-{i}"), Some(case), "exec", true)?;
        let attempt = world
            .attempt_in("codex", &format!("A{i}"), &format!("S{i}"), "0.166.0")
            .await?;
        let outcome = run(&world, &attempt, &world.turn(&fake, &format!("logs/A{i}"))?).await?;
        assert_eq!(
            (outcome.state, outcome.failure.as_deref()),
            (AttemptState::UnknownEffect, Some("PROTOCOL_INCOMPLETE")),
            "case {i}"
        );
        let row = world
            .store
            .reader()?
            .attempt(&format!("A{i}"))?
            .ok_or("no attempt")?;
        assert_eq!(
            (row.state, row.ended_at.is_some()),
            (AttemptState::UnknownEffect, true),
            "case {i}"
        );
    }
    // exec: a command started, then the process ends without turn.completed.
    let fake = world.fake("exec-tool-eof", None, "exec", false)?;
    rewrite_exec(
        &fake,
        &[
            json!({"type": "thread.started", "thread_id": "t-exec"}),
            json!({"type": "turn.started"}),
            json!({"type": "item.started", "item": {"id": "item_0", "type": "command_execution", "command": "touch x"}}),
        ],
    )?;
    let attempt = world.attempt_in("codex", "A9", "S9", "0.166.0").await?;
    let mut turn = world.turn(&fake, "logs/A9")?;
    turn.launch.app_server_help = None;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(outcome.state, AttemptState::UnknownEffect);
    let row = world.store.reader()?.attempt("A9")?.ok_or("no A9")?;
    assert_eq!(
        (row.state, row.ended_at.is_some()),
        (AttemptState::UnknownEffect, true)
    );
    Ok(())
}

/// A user message that came while a steer was waiting for its answer belongs to that steer: when codex refuses it,
/// a later steer with the same text does not take the message over (M1T04R-08).
#[tokio::test]
async fn a_refused_steers_message_is_not_taken_by_a_later_one() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-steer")?;
    let text = "Stop running the command now and reply exactly STEERED.";
    let item = case
        .frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["content"][0]["text"] == text
        })
        .ok_or("no steer item")?;
    let message = case.frames.remove(item);
    let refusal = case
        .frames
        .iter()
        .position(|f| f["id"] == 3)
        .ok_or("no refusal")?;
    case.frames.insert(
        refusal,
        json!({"hoh_wait": {"method": "turn/steer", "count": 1}}),
    );
    case.frames.insert(refusal + 1, message);
    let fake = world.fake("refused-then", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        active_turn(&world, "A1").await?;
        let first = steer(&world, &tx, "I1", text, Some("hoh-stale-turn-id"))
            .await?
            .await?;
        let second = steer(&world, &tx, "I2", text, None).await?.await?;
        Ok::<(SteerReceipt, SteerReceipt), Box<dyn std::error::Error>>((first, second))
    };
    let (outcome, receipts) = tokio::join!(running, steering);
    let (outcome, (first, second)) = (outcome?, receipts?);
    assert!(matches!(first, SteerReceipt::Rejected { .. }), "{first:?}");
    assert!(
        matches!(second, SteerReceipt::Delivered { .. }),
        "{second:?}"
    );
    assert_eq!(input_state(&world, "I1")?, InputState::Rejected);
    assert_eq!(input_state(&world, "I2")?, InputState::Delivered);
    assert_eq!(outcome.state, AttemptState::Settled);
    Ok(())
}

/// One user message item applies one steer, even if codex repeats it (M1T04R-09).
#[tokio::test]
async fn one_message_item_applies_one_steer() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-steer")?;
    let text = "Stop running the command now and reply exactly STEERED.";
    let turn_id = case
        .frames
        .iter()
        .find_map(|f| f["result"]["turn"]["id"].as_str())
        .ok_or("no turn")?
        .to_owned();
    // Both steers are taken; the message item comes twice with one id.
    let refusal = case
        .frames
        .iter()
        .position(|f| f["id"] == 3)
        .ok_or("no refusal")?;
    case.frames[refusal] = json!({"id": 3, "result": {"turnId": turn_id}});
    let item = case
        .frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["content"][0]["text"] == text
        })
        .ok_or("no steer item")?;
    let again = case.frames[item].clone();
    case.frames.insert(item + 1, again);
    let fake = world.fake("twice", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        active_turn(&world, "A1").await?;
        let first = steer(&world, &tx, "I1", text, None).await?.await?;
        let second = steer(&world, &tx, "I2", text, None).await?.await?;
        Ok::<(SteerReceipt, SteerReceipt), Box<dyn std::error::Error>>((first, second))
    };
    let (outcome, receipts) = tokio::join!(running, steering);
    let (outcome, _) = (outcome?, receipts?);
    let states = [input_state(&world, "I1")?, input_state(&world, "I2")?];
    assert_eq!(states, [InputState::Applied, InputState::Delivered]);
    assert_eq!(outcome.state, AttemptState::Settled);
    Ok(())
}

/// A message that comes after the refusal of a same-text steer goes to the later steer (the refused one is gone).
#[tokio::test]
async fn a_message_after_a_refusal_goes_to_the_later_steer() -> R {
    let world = World::new()?;
    let case = Case::load("app-server-steer")?;
    let text = "Stop running the command now and reply exactly STEERED.";
    let fake = world.fake("after-refusal", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        active_turn(&world, "A1").await?;
        let first = steer(&world, &tx, "I1", text, Some("hoh-stale-turn-id"))
            .await?
            .await?;
        let second = steer(&world, &tx, "I2", text, None).await?.await?;
        Ok::<(SteerReceipt, SteerReceipt), Box<dyn std::error::Error>>((first, second))
    };
    let (outcome, receipts) = tokio::join!(running, steering);
    let (outcome, (first, _)) = (outcome?, receipts?);
    assert!(matches!(first, SteerReceipt::Rejected { .. }), "{first:?}");
    assert_eq!(
        [input_state(&world, "I1")?, input_state(&world, "I2")?],
        [InputState::Rejected, InputState::Applied]
    );
    assert_eq!(outcome.state, AttemptState::Settled);
    Ok(())
}

/// stdin that breaks while codex goes on (it closed its end) stops the process, but the stream's end decides: a tool
/// that had started still makes the end UNKNOWN_EFFECT, not a stdin failure.
#[tokio::test]
async fn a_broken_stdin_leaves_the_end_to_the_stream() -> R {
    let world = World::new()?;
    let full = Case::load("app-server-interrupt")?;
    let started = full
        .frames
        .iter()
        .find(|f| f["method"] == "turn/started")
        .cloned()
        .ok_or("no turn/started")?;
    let command = full
        .frames
        .iter()
        .find(|f| {
            f["method"] == "item/started" && f["params"]["item"]["type"] == "commandExecution"
        })
        .cloned()
        .ok_or("no command")?;
    let thread_answer = full
        .frames
        .iter()
        .position(|f| f["id"] == 1)
        .ok_or("no thread answer")?;
    let mut case = Case {
        frames: full.frames[..thread_answer].to_vec(),
        requests: full.requests.clone(),
    };
    // After thread/start arrives codex closes stdin, answers it, and its turn and command follow: turn/start can
    // no longer be written.
    case.frames
        .push(json!({"hoh_wait": {"method": "thread/start", "count": 1}}));
    case.frames.push(json!({"hoh_close_stdin": true}));
    // One write: the client reads the answer and this turn's frames together, before it can stop codex.
    case.frames
        .push(json!({"hoh_batch": [full.frames[thread_answer].clone(), started, command]}));
    // codex stays up after that, so the failed write is seen while it runs (the adapter then stops it).
    case.frames.push(json!({"hoh_sleep": 5.0}));
    let fake = world.fake("broken-stdin", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::UnknownEffect, Some("PROTOCOL_INCOMPLETE"))
    );
    let stdin_failed = events(&world, "adapter.diagnostic")?
        .into_iter()
        .any(|d| d["reason"] == "stdin failed");
    assert!(stdin_failed, "the stdin failure is recorded");
    Ok(())
}

/// Two same-text steers in flight, one aimed at a stale turn: the message of this turn goes to the steer aimed at it,
/// whatever order the answers come in (M1T04R-10).
#[tokio::test]
async fn a_message_goes_to_the_steer_aimed_at_its_turn() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-steer")?;
    let text = "Stop running the command now and reply exactly STEERED.";
    let item = case
        .frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["content"][0]["text"] == text
        })
        .ok_or("no steer item")?;
    let message = case.frames.remove(item);
    // Both steers arrive, then this turn's message, then I2's answer, then I1's refusal.
    let refusal = case
        .frames
        .iter()
        .position(|f| f["id"] == 3)
        .ok_or("no refusal")?;
    let refused = case.frames.remove(refusal);
    let ack = case
        .frames
        .iter()
        .position(|f| f["id"] == 4)
        .ok_or("no answer")?;
    case.frames.insert(
        ack,
        json!({"hoh_wait": {"method": "turn/steer", "count": 2}}),
    );
    case.frames.insert(ack + 1, message);
    case.frames.insert(ack + 3, refused);
    let fake = world.fake("aimed", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        active_turn(&world, "A1").await?;
        let first = steer(&world, &tx, "I1", text, Some("hoh-stale-turn-id")).await?;
        let second = steer(&world, &tx, "I2", text, None).await?;
        Ok::<(SteerReceipt, SteerReceipt), Box<dyn std::error::Error>>((
            first.await?,
            second.await?,
        ))
    };
    let (outcome, receipts) = tokio::join!(running, steering);
    let (outcome, (first, second)) = (outcome?, receipts?);
    assert!(matches!(first, SteerReceipt::Rejected { .. }), "{first:?}");
    assert!(
        matches!(second, SteerReceipt::Delivered { .. }),
        "{second:?}"
    );
    assert_eq!(
        [input_state(&world, "I1")?, input_state(&world, "I2")?],
        [InputState::Rejected, InputState::Applied]
    );
    assert_eq!(outcome.state, AttemptState::Settled);
    Ok(())
}

/// A steer whose input someone else has already moved on (here REJECTED) is recorded and does not stop the turn.
#[tokio::test]
async fn an_input_moved_elsewhere_does_not_stop_the_turn() -> R {
    let world = World::new()?;
    let case = Case::load("app-server-steer")?;
    let fake = world.fake("moved-elsewhere", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/A1")?;
    let (tx, steers) = mpsc::channel(4);
    let latch = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &latch, steers);
    let steering = async {
        active_turn(&world, "A1").await?;
        world
            .store
            .enqueue_input(NewInput {
                input_id: "I1".to_owned(),
                run_id: "R".to_owned(),
                kind: "STEER".to_owned(),
                target_role: Some("developer".to_owned()),
                payload: json!({"text": "x"}),
            })
            .await?;
        world
            .store
            .move_input(hoh_core::persistence::InputMove {
                input_id: "I1".to_owned(),
                from: InputState::Queued,
                to: InputState::Rejected,
                reason: Some("withdrawn".to_owned()),
            })
            .await?;
        let (reply, receipt) = oneshot::channel();
        tx.send(Steer {
            input_id: "I1".to_owned(),
            text: "Stop running the command now and reply exactly STEERED.".to_owned(),
            expected_turn: Some("hoh-stale-turn-id".to_owned()),
            reply,
        })
        .await
        .map_err(|_| "no steer channel")?;
        let first = receipt.await?;
        let (reply, receipt) = oneshot::channel();
        tx.send(Steer {
            input_id: "I1".to_owned(),
            text: "Stop running the command now and reply exactly STEERED.".to_owned(),
            expected_turn: None,
            reply,
        })
        .await
        .map_err(|_| "no steer channel")?;
        Ok::<(SteerReceipt, SteerReceipt), Box<dyn std::error::Error>>((first, receipt.await?))
    };
    let (outcome, receipts) = tokio::join!(running, steering);
    let (outcome, _) = (outcome?, receipts?);
    assert_eq!(outcome.state, AttemptState::Settled);
    assert_eq!(
        input_state(&world, "I1")?,
        InputState::Rejected,
        "the other move stands"
    );
    let notes = events(&world, "adapter.diagnostic")?
        .into_iter()
        .filter(|d| d["reason"] == "input not moved")
        .count();
    assert!(notes >= 1, "the refused moves are recorded");
    Ok(())
}

/// TEST-027-02 (codex): a recorded app-server turn with one notification whose method is not in 0.166.0's known-frame
/// registry (`tests/fixtures/protocol/codex/0.166.0/known-frames.json`, the schema's methods) and an `x_future` field
/// in a known notification, against the same turn without that notification. Expected: no panic; exactly one
/// `adapter.unknown_event`, with the frame as received and the sha256 of its bytes; the raw log is the bytes the fake
/// wrote; `x_future` comes back from the raw log as sent; both turns end alike, as returned and as stored.
#[tokio::test]
async fn test_027_02_codex_keeps_an_unregistered_notification_once_and_ends_as_without_it() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("item/completed")?;
    case.frames[at]["params"]["x_future"] = json!({"nested": [1, "二"], "flag": true});
    let x_future = case.frames[at]["params"]["x_future"].clone();
    let control = Case {
        frames: case.frames.clone(),
        ..Case::load("app-server-turn")?
    };
    let unknown = json!({"method": "hoh/futureNotification", "params": {"n": 1}});
    let at = case.position("turn/completed")?;
    case.frames.insert(at, unknown.clone());
    let mut ends = Vec::new();
    for (id, name, case) in [("A1", "with", &case), ("A2", "control", &control)] {
        let fake = world.fake(name, Some(case), "exec", false)?;
        let attempt = world.attempt(id).await?;
        let outcome = run(&world, &attempt, &world.turn(&fake, &format!("logs/{id}"))?).await?;
        let row = world.store.reader()?.attempt(id)?.ok_or("no attempt")?;
        ends.push((
            (outcome.state, outcome.failure.clone()),
            (row.state, row.failure_reason),
        ));
        let sent = std::fs::read(fake.parent().ok_or("no dir")?.join("log/sent.jsonl"))?;
        let raw = std::fs::read(&outcome.stdout)?;
        assert_eq!(
            hex(&raw),
            hex(&sent),
            "{name}: the raw log is what the fake wrote"
        );
        let kept = raw
            .split(|b| *b == b'\n')
            .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
            .find_map(|f| f["params"].get("x_future").cloned());
        assert_eq!(
            kept.as_ref(),
            Some(&x_future),
            "{name}: x_future in the raw log"
        );
        if name == "with" {
            let line = sent
                .split(|b| *b == b'\n')
                .find(|l| serde_json::from_slice::<Value>(l).is_ok_and(|f| f == unknown))
                .ok_or("the unknown notification was not sent")?;
            let unknowns = events(&world, "adapter.unknown_event")?;
            assert_eq!(unknowns.len(), 1, "{unknowns:?}");
            assert_eq!(unknowns[0]["attempt_id"], id);
            assert_eq!(unknowns[0]["frame_sha256"], hex(line));
            assert_eq!(unknowns[0]["frame"], unknown);
        }
    }
    assert_eq!(
        events(&world, "adapter.unknown_event")?.len(),
        1,
        "none for the control"
    );
    assert_eq!(
        ends[0], ends[1],
        "the same end with and without the unknown notification"
    );
    Ok(())
}

/// The adapter's known methods for 0.166.0 (its schema's server notifications) and exec event types are the
/// version's known-frame registry, so "unknown" means the same in both (docs/13).
#[test]
fn the_known_methods_are_the_registry() -> R {
    let registry: Value = serde_json::from_str(&std::fs::read_to_string(format!(
        "{FIXTURES}/known-frames.json"
    ))?)?;
    let keys = |path: &[&str]| -> Vec<String> {
        let mut v = &registry;
        for p in path {
            v = &v[*p];
        }
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| e["key"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(format!(
        "{FIXTURES}/app-server-schema/ServerNotification.json"
    ))?)?;
    let known: Vec<String> = codex::known_notifications(&schema).into_iter().collect();
    assert_eq!(keys(&["app_server", "notifications"]), known);
    assert_eq!(keys(&["exec"]).len(), 8);
    let mut exec = keys(&["exec"]);
    exec.sort();
    let mut ours: Vec<String> = hoh_agents::known::codex_exec().keys().cloned().collect();
    ours.sort();
    assert_eq!(exec, ours);
    Ok(())
}

/// The session row records what the probe found, not what the brand suggests: an App Server whose schema has no
/// `thread/resume`, `turn/steer` or `thread/tokenUsage/updated` makes a session without resume, steer or token usage,
/// so a dispatch that needs resume finds none (M1R-01, REQ-027). Probe, adapter and dispatch rule in one chain.
#[tokio::test]
async fn the_session_has_the_capabilities_the_probe_found() -> R {
    use hoh_agents::compat::Agent;
    use hoh_agents::probe::{ProbeEnv, probe};
    let world = World::new()?;
    let fake = world.dir.path().join("codex");
    std::fs::write(
        &fake,
        r#"#!/usr/bin/python3
import sys, json, pathlib
args = sys.argv[1:]
if args == ['--version']: print('codex-cli 0.166.0'); sys.exit(0)
if args == ['--help']: print('Usage: codex [OPTIONS] <COMMAND>\n\nCommands:\n  exec        Run Codex non-interactively\n  app-server  Run the app server'); sys.exit(0)
if args == ['exec', '--help']: print('--json'); sys.exit(0)
if args == ['app-server', '--help']: print('  --listen <URL>  Supported values: `stdio://` (default)'); sys.exit(0)
if args[:2] == ['app-server', 'generate-json-schema']:
    out = pathlib.Path(args[args.index('--out') + 1]); out.mkdir(parents=True, exist_ok=True)
    for name, methods in [('ClientRequest', ['initialize', 'thread/start', 'turn/start', 'turn/interrupt']), ('ClientNotification', ['initialized']),
                          ('ServerNotification', ['turn/completed', 'item/started', 'item/completed'])]:
        schema = {'oneOf': [{'type': 'object', 'properties': {'method': {'type': 'string', 'enum': [m]}}} for m in methods]}
        (out / (name + '.json')).write_text(json.dumps(schema))
    sys.exit(0)
for line in sys.stdin:
    q = json.loads(line); m = q.get('method')
    if m == 'initialize': r = {'userAgent': 'fake'}
    elif m == 'thread/start': r = {'thread': {'id': 'thread-fake'}, 'model': 'fake'}
    elif m == 'turn/start': r = {'turn': {'id': 'turn-fake'}}
    else: continue
    print(json.dumps({'id': q['id'], 'result': r}), flush=True)
    if m == 'turn/start':
        print(json.dumps({'method': 'turn/completed', 'params': {'threadId': 'thread-fake', 'turn': {'id': 'turn-fake', 'status': 'completed'}}}), flush=True)
"#,
    )?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    let env = ProbeEnv {
        path: world.dir.path().as_os_str().to_owned(),
        fixture_root: None,
        timeout: Duration::from_secs(10),
        log: None,
        deadline: None,
        cancel: None,
        spawner: hoh_core::spawn::Direct::shared(),
    };
    let entry = probe(Agent::Codex, &env)?;
    for absent in ["resume", "mid_turn_steer", "token_usage"] {
        assert_eq!(
            entry.capabilities.get(absent),
            Some(&Some(false)),
            "{absent}"
        );
    }
    let mut turn = world.turn(&fake, "logs/A1")?;
    turn.launch.app_server_help =
        Some("  --listen <URL>  Supported values: `stdio://` (default)".to_owned());
    turn.launch.exec_help = "--json".to_owned();
    turn.launch.profile = hoh_agents::Profile::Plain;
    turn.launch.known = codex::APP_SERVER_NOTIFICATIONS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    turn.launch.capabilities = entry.capabilities.clone();
    // What this adapter does not do is no capability whatever a compat suite found (M1T04R-15): it refuses
    // item/tool/call, sends text prompts only, has no browser and answers no dialog.
    for unsupported in ["custom_tools", "images", "browser", "ui_dialogs"] {
        turn.launch
            .capabilities
            .insert(unsupported.to_owned(), Some(true));
    }
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::AppServer)
    );
    let session = world.store.reader()?.session("S1")?.ok_or("no session")?;
    for absent in ["resume", "mid_turn_steer", "token_usage"] {
        assert_eq!(session.capabilities[absent], false, "{absent}: {session:?}");
    }
    assert_eq!(session.capabilities["structured_events"], true);
    for unsupported in ["custom_tools", "images", "browser", "ui_dialogs"] {
        assert_eq!(
            session.capabilities[unsupported], false,
            "{unsupported}: {session:?}"
        );
    }
    // The rule dispatch reads the row with: no resume, so a task that needs it is ROLE_CAPABILITY_MISSING.
    let granted = hoh_core::decision::granted_capabilities(&session.capabilities);
    assert!(
        !granted.contains("resume") && !granted.contains("mid_turn_steer"),
        "{granted:?}"
    );
    assert!(granted.contains("structured_events"));
    Ok(())
}

/// On exec a session can be resumed only if a resumed exec turn can do whatever a new one can: `codex exec resume
/// --help` was probed and offers `--json`, and the YOLO flag and `--model` wherever `codex exec --help` offers them, so a
/// later turn with another profile or model is not refused. The probe's resume alone, from `codex exec --help`, is
/// not enough, and the launch that wrote the row does not decide (M1T04R-11, -14).
#[tokio::test]
async fn an_exec_session_resumes_only_if_a_resumed_exec_turn_could_start() -> R {
    let world = World::new()?;
    let resume_help = "Usage: codex exec resume [OPTIONS] [SESSION_ID] [PROMPT]\n  --json\n  --dangerously-bypass-approvals-and-sandbox\n  -m, --model <MODEL>\n";
    let json_only = "Usage: codex exec resume [SESSION_ID]\n  --json\n";
    // The usage of the recording's turn.completed, which the attempt row must hold.
    let mut recorded_exec_usage = read(format!("{FIXTURES}/exec/stdout.jsonl"))?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|f| f["type"] == "turn.completed")
        .map(|f| f["usage"].clone())
        .ok_or("no turn.completed")?;
    // Beside it the native block the thread's next resume is reduced by (DC-TOKACCT T8): 14634 + 8.
    recorded_exec_usage["native"] = exec_block(EXEC_THREAD, 14642);
    let no_model = "Usage: codex exec resume [SESSION_ID]\n  --json\n  --dangerously-bypass-approvals-and-sandbox\n";
    let no_yolo = "Usage: codex exec resume [SESSION_ID]\n  --json\n  -m, --model <MODEL>\n";
    for (i, (help, yolo, resumable)) in [
        (None, true, false),
        (Some(json_only), true, false),
        // Written by a turn that needs neither: a later YOLO turn or one with a model could not resume.
        (Some(json_only), false, false),
        // A later turn with a model could not resume (M1T04R-18), nor a later YOLO turn (M1T04R-20).
        (Some(no_model), true, false),
        (Some(no_yolo), false, false),
        (Some(resume_help), true, true),
        (Some(resume_help), false, true),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("exec-resume-{i}");
        let fake = world.fake(&name, None, "exec", false)?;
        let mut turn = world.turn(&fake, &format!("logs/{name}"))?;
        turn.launch.app_server_help = None;
        turn.launch.exec_resume_help = help.map(str::to_owned);
        turn.launch.profile = if yolo {
            hoh_agents::Profile::Yolo
        } else {
            hoh_agents::Profile::Plain
        };
        turn.launch
            .capabilities
            .insert("token_usage".to_owned(), Some(true));
        let attempt = world
            .attempt_in("codex", &format!("A{i}"), &format!("S{i}"), "0.166.0")
            .await?;
        let outcome = run(&world, &attempt, &turn).await?;
        assert_eq!(
            (outcome.state, outcome.mode),
            (AttemptState::Settled, Mode::Exec),
            "{name}"
        );
        let session = world
            .store
            .reader()?
            .session(&format!("S{i}"))?
            .ok_or("no session")?;
        assert_eq!(
            session.capabilities["resume"], resumable,
            "{name}: {session:?}"
        );
        // exec records the usage of turn.completed, so a probed token usage stays (M1T04R-17, -19).
        assert_eq!(
            session.capabilities["token_usage"], true,
            "{name}: {session:?}"
        );
        let row = world
            .store
            .reader()?
            .attempt(&format!("A{i}"))?
            .ok_or("no attempt")?;
        assert_eq!(row.usage, Some(recorded_exec_usage.clone()), "{name}");
    }
    Ok(())
}

/// The App Server is used only if its schema has what every turn needs: with no `turn/start` among its requests,
/// `codex::run` takes exec at once and never starts it, as the probe chooses exec (M1T07R-15).
/// The gated requests are sent only where the schema has them (M1T07R-28): a resumed turn whose App Server schema has
/// no `thread/resume` runs on exec and never starts the App Server; a steer for a turn whose schema has no
/// `turn/steer` is answered CAPABILITY_UNSUPPORTED, its input stays QUEUED for a later turn, nothing is sent, and the
/// session row has no steer whatever the probe said.
#[tokio::test]
async fn gated_requests_are_sent_only_where_the_schema_has_them() -> R {
    let world = World::new()?;
    // A resume without thread/resume.
    let fake = world.fake(
        "no-resume",
        Some(&Case::load("app-server-resume")?),
        "exec",
        false,
    )?;
    let mut turn = world.turn(&fake, "logs/A1")?;
    assert!(turn.launch.requests.remove(codex::RESUME_REQUEST));
    turn.launch.resume = Some("thread-1".to_owned());
    turn.launch.exec_resume_help =
        Some("--json\n  --dangerously-bypass-approvals-and-sandbox\n".to_owned());
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::Exec)
    );
    assert!(
        argvs(&fake)?
            .iter()
            .all(|a| a.first().map(String::as_str) != Some("app-server")),
        "the App Server was started for a resume its schema cannot do"
    );
    let degraded = events(&world, "adapter.degraded")?;
    assert!(
        degraded.len() == 1
            && degraded[0]["reason"]
                .as_str()
                .is_some_and(|r| r.contains(codex::RESUME_REQUEST)),
        "{degraded:?}"
    );
    // A steer without turn/steer, the probe having said mid_turn_steer.
    let fake = world.fake(
        "no-steer",
        Some(&Case::load("app-server-interrupt")?),
        "exec",
        false,
    )?;
    let mut turn = world.turn(&fake, "logs/A2")?;
    assert!(turn.launch.requests.remove(codex::STEER_REQUEST));
    assert_eq!(
        turn.launch.capabilities.get("mid_turn_steer"),
        Some(&Some(true))
    );
    let attempt = world.attempt_in("codex", "A2", "S2", "0.166.0").await?;
    let (tx, steers) = mpsc::channel(4);
    let cancel = CancelLatch::new();
    let running = codex::run(&world.store, &attempt, &turn, &cancel, steers);
    let steering = async {
        active_turn(&world, "A2").await?;
        let receipt = steer(&world, &tx, "I1", "Stop now.", None).await?.await?;
        assert_eq!(cancel.request(), CancelReceipt::Accepted);
        Ok::<SteerReceipt, Box<dyn std::error::Error>>(receipt)
    };
    let (outcome, receipt) = tokio::join!(running, steering);
    let (outcome, receipt) = (outcome?, receipt?);
    assert_eq!(receipt, SteerReceipt::CapabilityUnsupported);
    assert_eq!(input_state(&world, "I1")?, InputState::Queued);
    assert_eq!(outcome.state, AttemptState::Cancelled);
    assert!(
        !received(&fake)?
            .iter()
            .any(|m| m["method"] == codex::STEER_REQUEST),
        "turn/steer was sent"
    );
    sent_only_its_interface(&fake, &turn.launch)?;
    let session = world.store.reader()?.session("S2")?.ok_or("no S2")?;
    assert_eq!(session.capabilities["mid_turn_steer"], false, "{session:?}");
    Ok(())
}

/// Where a launch keeps the methods of one schema file.
type Listed = fn(&mut Launch) -> &mut std::collections::BTreeSet<String>;

/// An App Server whose schema lacks anything a turn uses is never started: the turn runs on exec, with one
/// adapter.degraded naming what is missing (M1T07R-15, M1R-04).
#[tokio::test]
async fn an_app_server_without_any_method_a_turn_uses_is_never_started() -> R {
    let world = World::new()?;
    let case = Case::load("app-server-turn")?;
    let lists: [(&[&str], Listed); 3] = [
        (codex::APP_SERVER_REQUESTS, |l| &mut l.requests),
        (codex::APP_SERVER_CLIENT_NOTIFICATIONS, |l| {
            &mut l.client_notifications
        }),
        (codex::APP_SERVER_NOTIFICATIONS, |l| &mut l.known),
    ];
    let mut n = 0;
    for (methods, listed) in lists {
        for method in methods {
            n += 1;
            let fake = world.fake(&format!("without-{n}"), Some(&case), "exec", false)?;
            let mut turn = world.turn(&fake, &format!("logs/A{n}"))?;
            assert!(listed(&mut turn.launch).remove(*method), "{method}");
            let attempt = world
                .attempt_in("codex", &format!("A{n}"), &format!("S{n}"), "0.166.0")
                .await?;
            let outcome = run(&world, &attempt, &turn).await?;
            assert_eq!(
                (outcome.state, outcome.mode),
                (AttemptState::Settled, Mode::Exec),
                "without {method}"
            );
            assert!(
                argvs(&fake)?
                    .iter()
                    .all(|a| a.first().map(String::as_str) != Some("app-server")),
                "without {method}, the App Server was started"
            );
            let degraded: Vec<Value> = events(&world, "adapter.degraded")?
                .into_iter()
                .filter(|e| e["attempt_id"] == format!("A{n}"))
                .collect();
            assert!(
                degraded.len() == 1
                    && degraded[0]["reason"]
                        .as_str()
                        .is_some_and(|r| r.contains(*method)),
                "without {method}: {degraded:?}"
            );
        }
    }
    Ok(())
}

/// A frame too large while the handshake is refused fails the attempt: in ADR-012 §3 an oversized frame comes before
/// a refused protocol request, so codex is not tried again on exec and the attempt is not settled (M1R-02).
#[tokio::test]
async fn a_frame_too_large_during_a_refused_handshake_fails_the_attempt() -> R {
    let world = World::new()?;
    let mut case = Case {
        frames: Vec::new(),
        requests: BTreeMap::new(),
    };
    case.requests.insert(0, "initialize".to_owned());
    case.frames.push(json!({"hoh_batch": [
        {"id": 0, "error": {"code": -32601, "message": "Method not found: initialize"}},
        {"method": "item/agentMessage/delta", "params": {"delta": "x".repeat(1 << 20)}},
    ]}));
    let fake = world.fake("refused-huge", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &world.turn(&fake, "logs/A1")?).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref(), outcome.mode),
        (
            AttemptState::Failed,
            Some("PROTOCOL_FRAME_TOO_LARGE"),
            Mode::AppServer
        )
    );
    let row = world.store.reader()?.attempt("A1")?.ok_or("no attempt")?;
    assert_eq!(
        (row.state, row.failure_reason.as_deref()),
        (AttemptState::Failed, Some("PROTOCOL_FRAME_TOO_LARGE"))
    );
    assert!(
        argvs(&fake)?
            .iter()
            .all(|a| a.first().map(String::as_str) != Some("exec")),
        "exec was not started"
    );
    assert!(events(&world, "adapter.degraded")?.is_empty());
    Ok(())
}

/// A frame longer than the 1 MiB limit, on app-server or on exec, fails the turn as PROTOCOL_FRAME_TOO_LARGE with its
/// diagnosis (length, prefix sha256, first 4 KiB); nothing more is read as frames and codex's group is stopped
/// (M1-T07 done_when; the host-level AC-027-03 is M2-T07's (CR-008)).
#[tokio::test]
async fn a_frame_too_large_fails_the_turn_with_its_diagnosis() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-turn")?;
    let at = case.position("turn/completed")?;
    case.frames.insert(
        at,
        json!({"method": "item/agentMessage/delta", "params": {"delta": "x".repeat(1 << 20)}}),
    );
    let fake = world.fake("huge", Some(&case), "exec", false)?;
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
    assert!(
        group_empty(outcome.pid.ok_or("no pid")?),
        "codex's group is stopped"
    );

    // exec: one event line over the limit.
    let fake = world.fake("huge-exec", None, "exec", false)?;
    let line = format!(
        "{}\n",
        json!({"type": "item.completed", "item": {"type": "agent_message", "text": "x".repeat(1 << 20)}})
    );
    std::fs::write(fake.parent().ok_or("no dir")?.join("exec.0001"), line)?;
    let attempt = world.attempt("A2").await?;
    let mut turn = world.turn(&fake, "logs/A2")?;
    turn.launch.app_server_help = None;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.failure.as_deref()),
        (AttemptState::Failed, Some("PROTOCOL_FRAME_TOO_LARGE"))
    );
    let exec_diagnosis = events(&world, "adapter.diagnostic")?
        .into_iter()
        .filter(|d| d["reason"] == "PROTOCOL_FRAME_TOO_LARGE")
        .nth(1)
        .ok_or("no exec diagnosis")?;
    assert_eq!(exec_diagnosis["head"].as_str().map(str::len), Some(4 << 10));
    Ok(())
}

/// AC-027-03 at the adapter level (CR-008: the in-host test with its TEST id comes with M2-T07; codex): an exec turn writes its normal frames, then one 8 MiB line with no LF, while another attempt
/// runs a normal App Server turn beside it on the same store. The reader never holds more than the limit and one read
/// chunk; only the oversized attempt fails (PROTOCOL_FRAME_TOO_LARGE, its diagnosis with the length, the prefix
/// sha256 and the first 4 KiB); the other settles, and the store's writer goes on (ADR-019 decision 9).
#[tokio::test]
async fn codex_an_8_mib_line_fails_only_its_own_attempt() -> R {
    let world = World::new()?;
    let huge = world.fake("huge", None, "exec", false)?;
    std::fs::write(
        huge.parent().ok_or("no dir")?.join("exec.9999"),
        "x".repeat(8 << 20),
    )?;
    let normal = world.fake(
        "normal",
        Some(&Case::load("app-server-turn")?),
        "exec",
        false,
    )?;
    let oversized = world.attempt("A1").await?;
    let beside = world.attempt("A2").await?;
    let mut big = world.turn(&huge, "logs/huge")?;
    big.launch.app_server_help = None;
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
fn gate(world: &World) -> R<codex::GateCommand> {
    let script = world.dir.path().join("gate.py");
    std::fs::write(
        &script,
        "import os, sys\nline = b''\nwhile True:\n    b = os.read(0, 1)\n    if not b or b == b'\\n':\n        break\n    line += b\n\
         if line != b'go':\n    sys.exit(0)\nos.execvp(sys.argv[1], sys.argv[1:])\n",
    )?;
    Ok(codex::GateCommand {
        program: "python3".into(),
        args: vec![script.into()],
        env_remove: Vec::new(),
        env: vec![("HOH_ATTEMPT_ID".into(), "p/A1".into())],
        expect: None,
        status: None,
    })
}

#[tokio::test]
async fn codex_runner_mode_runs_the_app_server_turn_after_its_gate_without_store_writes() -> R {
    // docs/adr/ADR-022.md decisions 12 to 15: held at its gate nothing runs; opened, the recorded App Server turn
    // settles with its thread, model and events as facts, and the store is not written.
    let world = World::new()?;
    let case = Case::load("app-server-turn")?;
    let fake = world.fake("held", Some(&case), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/held")?;
    let events = count(&world, "SELECT count(*) FROM events")?;
    let held = codex::start(&attempt, &turn, &gate(&world)?)?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(argvs(&fake)?.is_empty(), "codex ran before its gate opened");
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Settled, "{facts:?}");
    assert_eq!(facts.degraded, None);
    // Its final assistant message, where a verifier's report block is read (docs/adr/ADR-028.md decision 15).
    assert_eq!(facts.final_text.as_deref(), Some("HOH_SAMPLE_OK"));
    let thread = facts.native_session.clone().ok_or("no thread")?;
    assert!(
        facts
            .recorded
            .contains(&codex::Recorded::NativeSession(thread))
    );
    assert!(facts.resolved_model.is_some(), "{facts:?}");
    assert!(facts.group_reaped);
    assert_eq!(argvs(&fake)?.len(), 1, "one process: the App Server");
    assert_eq!(
        count(&world, "SELECT count(*) FROM events")?,
        events,
        "the store was written"
    );
    Ok(())
}

#[tokio::test]
async fn codex_runner_mode_ends_a_refused_handshake_for_exec_next_and_starts_no_second_process() -> R
{
    // ADR-022 decision 15 (REQ-024 failure mode 4): initialize "method not found" ends the turn FAILED
    // (CAPABILITY_UNSUPPORTED) with the reason recorded for the next attempt, which uses exec; no exec process is
    // started within this attempt, outside its gate.
    let world = World::new()?;
    let mut not_found = Case {
        frames: Vec::new(),
        requests: BTreeMap::new(),
    };
    not_found.requests.insert(0, "initialize".to_owned());
    not_found.frames.push(
        json!({"id": 0, "error": {"code": -32601, "message": "Method not found: initialize"}}),
    );
    let fake = world.fake("refused", Some(&not_found), "exec", false)?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/refused")?;
    let held = codex::start(&attempt, &turn, &gate(&world)?)?;
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(
        (facts.state, facts.failure.as_deref()),
        (AttemptState::Failed, Some("CAPABILITY_UNSUPPORTED"))
    );
    assert!(
        facts
            .degraded
            .as_deref()
            .is_some_and(|r| r.contains("method not found")),
        "{facts:?}"
    );
    assert!(
        facts.recorded.iter().any(
            |r| matches!(r, codex::Recorded::Event { kind, .. } if *kind == hoh_core::kinds::ProducedEventKind::AdapterDegraded)
        )
    );
    let ran = argvs(&fake)?;
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].first().map(String::as_str), Some("app-server"));
    // The next attempt, its App Server help withheld by the runner's registry, runs exec.
    let mut next = world.turn(&fake, "logs/next")?;
    next.launch.app_server_help = None;
    let held = codex::start(&world.attempt("A2").await?, &next, &gate(&world)?)?;
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Settled, "{facts:?}");
    assert!(
        argvs(&fake)?
            .iter()
            .any(|a| a.first().map(String::as_str) == Some("exec"))
    );
    Ok(())
}

#[tokio::test]
async fn codex_runner_mode_gate_dropped_unopened_runs_nothing() -> R {
    // ADR-019 decision 8, ADR-022 decision 13.
    let world = World::new()?;
    let case = Case::load("app-server-turn")?;
    let fake = world.fake("dropped", Some(&case), "exec", false)?;
    let turn = world.turn(&fake, "logs/dropped")?;
    let held = codex::start(&world.attempt("A1").await?, &turn, &gate(&world)?)?;
    drop(held.open);
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.failure.as_deref(), Some("GATE_CLOSED"));
    assert!(argvs(&fake)?.is_empty(), "codex ran");
    Ok(())
}

/// The provider-fault recordings of codex 0.166.0 (tests/fixtures/protocol/_provider-faults, record_faults.py).
const FAULTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/_provider-faults/codex/0.166.0"
);

#[tokio::test]
async fn codex_runner_mode_reports_when_a_recorded_usage_limit_lifts() -> R {
    // M2T07R-256 (REQ-042 behaviour 1): an App Server turn that failed on the usage limit reports the exhausted
    // window's reset (account/rateLimits/updated, unix seconds) for the host to wait for; a 429 whose Retry-After codex
    // waited itself reports none.
    let world = World::new()?;
    for (n, case) in [
        "app-server-fault-usage-limit",
        "app-server-fault-429-retry-after",
    ]
    .into_iter()
    .enumerate()
    {
        let dir = format!("{FAULTS}/{case}");
        let recorded = Case::load_dir(&dir)?;
        let fake = world.fake(case, Some(&recorded), "exec", false)?;
        let turn = world.turn(&fake, &format!("logs-{case}"))?;
        let attempt = world.attempt(&format!("A{n}")).await?;
        let held = codex::start(&attempt, &turn, &gate(&world)?)?;
        held.open.send(()).map_err(|()| "gate closed")?;
        let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
        assert_eq!(facts.state, AttemptState::Failed, "{case}: {facts:?}");
        let meta: Value = serde_json::from_str(&read(format!("{dir}/meta.json"))?)?;
        let sent = meta["provider"]["requests"][0]["headers"]["x-codex-primary-reset-at"]
            .as_str()
            .map(str::parse::<u64>)
            .transpose()?;
        assert_eq!(
            facts.retry_at,
            sent.map(|s| std::time::UNIX_EPOCH + Duration::from_secs(s)),
            "{case}"
        );
        assert_eq!(
            sent.is_some(),
            case == "app-server-fault-usage-limit",
            "{case}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn codex_exec_reports_no_reset_for_a_recorded_usage_limit() -> R {
    // RA-51 (M2T07R-256 review): exec's stream carries a usage limit's reset only as text ("try again at 8:18 AM", local
    // time with no zone): it is not read, so the turn reports no reset and the host uses full jitter.
    let world = World::new()?;
    let case = "../../_provider-faults/codex/0.166.0/exec-fault-usage-limit";
    let recorded = read(format!("{FIXTURES}/{case}/stdout.jsonl"))?;
    assert!(recorded.contains("try again at"), "{recorded}");
    let fake = world.fake("exec-limit", None, case, false)?;
    let mut turn = world.turn(&fake, "logs-exec-limit")?;
    turn.launch.app_server_help = None;
    let held = codex::start(&world.attempt("A1").await?, &turn, &gate(&world)?)?;
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Failed, "{facts:?}");
    assert_eq!(facts.retry_at, None, "{facts:?}");
    assert!(
        argvs(&fake)?
            .iter()
            .any(|a| a.first().is_some_and(|c| c == "exec")),
        "the turn did not run exec"
    );
    Ok(())
}

#[tokio::test]
async fn test_017_02_runner_exposes_its_exact_turn_steer_sender() -> R {
    let world = World::new()?;
    let fake = world.fake(
        "runner-steer",
        Some(&Case::load("app-server-steer")?),
        "exec",
        false,
    )?;
    let attempt = world.attempt("A1").await?;
    let turn = world.turn(&fake, "logs/runner-steer")?;
    let held = codex::start(&attempt, &turn, &gate(&world)?)?;
    let sender = held.steers.clone();
    if sender.is_none() {
        drop(held.open);
        tokio::time::timeout(Duration::from_secs(10), held.ended).await??;
        assert!(
            sender.is_some(),
            "runner mode must expose the Codex steering channel"
        );
        return Ok(());
    }
    let sender = sender.ok_or("sender")?;
    let (reply, first) = oneshot::channel();
    sender
        .send(Steer {
            input_id: "I1".into(),
            text: "Stop and reply STEERED.".into(),
            expected_turn: Some("hoh-stale-turn-id".into()),
            reply,
        })
        .await?;
    held.open.send(()).map_err(|()| "gate")?;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(20), first).await??,
        SteerReceipt::Rejected { .. }
    ));
    let (reply, second) = oneshot::channel();
    sender
        .send(Steer {
            input_id: "I2".into(),
            text: "Stop running the command now and reply exactly STEERED.".into(),
            expected_turn: None,
            reply,
        })
        .await?;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(20), second).await??,
        SteerReceipt::Delivered { .. }
    ));
    let facts = tokio::time::timeout(Duration::from_secs(20), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Settled);
    assert_eq!(
        received(&fake)?
            .iter()
            .filter(|m| m["method"] == "turn/steer")
            .count(),
        2
    );
    assert!(sender.is_closed(), "finished turns close their input port");
    Ok(())
}

async fn unanswered_steer_at_end(end: &str) -> R {
    for seen_item in [false, true] {
        let world = World::new()?;
        let recorded = Case::load("app-server-steer")?;
        let mut case = Case {
            frames: recorded
                .frames
                .iter()
                .take_while(|f| f["id"] != json!(3))
                .cloned()
                .collect(),
            requests: recorded.requests.clone(),
        };
        case.frames
            .push(json!({"hoh_wait":{"method":"turn/steer","count":1}}));
        if seen_item {
            case.frames.extend(
                recorded
                    .frames
                    .iter()
                    .filter(|f| f["params"]["item"]["type"] == "userMessage")
                    .cloned(),
            );
        }
        match end {
            "frame" => case
                .frames
                .push(json!({"hoh_raw":{"byte":"x","count":2_000_000}})),
            "cancel" => case
                .frames
                .push(json!({"hoh_wait":{"method":"turn/interrupt","count":1}})),
            "deadline" => case
                .frames
                .push(json!({"hoh_wait":{"method":"never","count":1}})),
            _ => {}
        }
        let fake = world.fake("unanswered", Some(&case), "exec", true)?;
        let mut turn = world.turn(&fake, "logs/unanswered")?;
        if end == "deadline" {
            turn.deadline = Some(Duration::from_secs(3));
        }
        let held = codex::start(&world.attempt("A1").await?, &turn, &gate(&world)?)?;
        let start_id = hoh_agents::identity::start_id(held.pid)?.ok_or("start id")?;
        let sender = held.steers.as_ref().ok_or("sender")?;
        let (reply, answer) = oneshot::channel();
        sender
            .send(Steer {
                input_id: "I1".into(),
                text: "Stop running the command now and reply exactly STEERED.".into(),
                expected_turn: None,
                reply,
            })
            .await?;
        held.open.send(()).map_err(|()| "gate")?;
        if end == "cancel" {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    if received(&fake)?.iter().any(|f| f["method"] == "turn/steer") {
                        return R::Ok(());
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await??;
            held.cancel.notify_one();
        }
        if end == "deadline" {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    if received(&fake)?
                        .iter()
                        .any(|f| f["method"] == "turn/interrupt")
                    {
                        return R::Ok(());
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await??;
            // Runner mode delegates the kill ladder to the host; emulate that after observing the deadline interrupt.
            assert!(hoh_agents::identity::signal_if_same(
                held.pid,
                &start_id,
                rustix::process::Signal::KILL
            )?);
        }
        let facts = tokio::time::timeout(Duration::from_secs(20), held.ended).await??;
        let receipt = answer.await?;
        assert_eq!(
            received(&fake)?
                .iter()
                .filter(|f| f["method"] == "turn/steer")
                .count(),
            1,
            "{end}"
        );
        assert!(facts.state != AttemptState::Settled, "{facts:?}");
        let observed_item=facts.recorded.iter().any(|r|matches!(r,
            hoh_agents::adapter::Recorded::Event {kind,payload,..}
                if *kind==hoh_core::kinds::ProducedEventKind::AdapterItem && payload["itemId"]=="01a1a3ff-7ed0-7413-aa9c-227e731c4a91"));
        assert_eq!(
            observed_item, seen_item,
            "{end}: the adapter must actually see the matching item"
        );
        assert_eq!(
            receipt,
            SteerReceipt::Rejected {
                reason: "UNKNOWN_DELIVERY".into()
            },
            "{end}; item seen: {seen_item}"
        );
    }
    Ok(())
}
#[tokio::test]
async fn test_017_02_sent_unanswered_steer_on_process_death_is_unknown() -> R {
    unanswered_steer_at_end("death").await
}
#[tokio::test]
async fn test_017_02_sent_unanswered_steer_on_deadline_is_unknown() -> R {
    unanswered_steer_at_end("deadline").await
}
#[tokio::test]
async fn test_017_02_sent_unanswered_steer_on_oversized_frame_is_unknown() -> R {
    unanswered_steer_at_end("frame").await
}
#[tokio::test]
async fn test_017_02_sent_unanswered_steer_on_cancel_is_unknown() -> R {
    unanswered_steer_at_end("cancel").await
}

#[tokio::test]
async fn test_017_02_never_sent_buffered_steers_are_returned_at_gate_close() -> R {
    let world = World::new()?;
    let fake = world.fake(
        "buffered",
        Some(&Case::load("app-server-steer")?),
        "exec",
        false,
    )?;
    let turn = world.turn(&fake, "logs/buffered")?;
    let held = codex::start(&world.attempt("A1").await?, &turn, &gate(&world)?)?;
    let sender = held.steers.as_ref().ok_or("sender")?;
    let mut answers = Vec::new();
    for n in 0..3 {
        let (reply, answer) = oneshot::channel();
        sender
            .send(Steer {
                input_id: format!("I{n}"),
                text: "not sent".into(),
                expected_turn: None,
                reply,
            })
            .await?;
        answers.push(answer);
    }
    drop(held.open);
    tokio::time::timeout(Duration::from_secs(20), held.ended).await??;
    for answer in answers {
        assert_eq!(answer.await.ok(), Some(SteerReceipt::NotNow));
    }
    assert!(received(&fake)?.is_empty());
    Ok(())
}

/// AC-027-05 (CR-040), codex App Server: a 1.5 MiB `turn/diff/updated` (the turn's whole diff, which the adapter does
/// not read) before turn/completed is skipped with one diagnosis and the turn SETTLES; the same size in an
/// `item/agentMessage/delta` still fails it (PROTOCOL_FRAME_TOO_LARGE).
#[tokio::test]
async fn test_027_05_codex_a_long_turn_diff_is_skipped_and_other_notifications_are_not() -> R {
    let world = World::new()?;
    let pad = "x".repeat(3 << 19);
    let mut ends = Vec::new();
    for (id, frame) in [
        (
            "A1",
            json!({"method": "turn/diff/updated", "params": {"diff": pad, "threadId": "t", "turnId": "u"}}),
        ),
        (
            "A2",
            json!({"method": "item/agentMessage/delta", "params": {"delta": pad}}),
        ),
    ] {
        let mut case = Case::load("app-server-turn")?;
        let at = case.position("turn/completed")?;
        case.frames.insert(at, frame);
        let fake = world.fake(id, Some(&case), "exec", false)?;
        let attempt = world.attempt(id).await?;
        let outcome = run(&world, &attempt, &world.turn(&fake, &format!("logs/{id}"))?).await?;
        ends.push((outcome.state, outcome.failure));
    }
    assert_eq!(
        (ends[0].0, ends[0].1.as_deref()),
        (AttemptState::Settled, None)
    );
    assert_eq!(
        (ends[1].0, ends[1].1.as_deref()),
        (AttemptState::Failed, Some("PROTOCOL_FRAME_TOO_LARGE"))
    );
    let skipped: Vec<Value> = events(&world, "adapter.diagnostic")?
        .into_iter()
        .filter(|d| d["reason"] == "known frame over the limit skipped")
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0]["type"], "turn/diff/updated");
    assert!(skipped[0]["length"].as_u64().is_some_and(|n| n > 3 << 19));
    assert!(
        skipped[0]["head"].as_str().is_some_and(
            |h| h.starts_with(r#"{"method":"turn/diff/updated","params":{"diff":"xxx"#)
        )
    );
    Ok(())
}

#[tokio::test]
async fn test_024_05_resume_requests_exclude_history() -> R {
    let world = World::new()?;
    let case = Case::load("app-server-resume")?;
    let thread = case.thread_id()?;
    let fake = world.fake("resume-bounded", Some(&case), "exec", false)?;
    let mut turn = world.turn(&fake, "logs/resume")?;
    turn.launch.resume = Some(thread.clone());
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(outcome.state, AttemptState::Settled);
    let got = received(&fake)?;
    let resume = got
        .iter()
        .find(|m| m["method"] == "thread/resume")
        .ok_or("resume")?;
    assert_eq!(resume["params"]["threadId"], thread);
    assert_eq!(resume["params"]["excludeTurns"], true);
    Ok(())
}

async fn large_codex_item(kind: &str) -> R {
    let world = World::new()?;
    let pad = "z".repeat(3 << 19);
    let (fake, raw) = if kind == "command_execution" {
        let fake = world.fake("big-exec", None, "no-such-fixture", false)?;
        let raw = format!(
            r#"{{"type":"item.completed","item":{{"id":"big-item","type":"command_execution","command":"cat big","aggregated_output":"{pad}","exit_code":0,"status":"completed"}}}}"#
        );
        std::fs::write(
            fake.parent().ok_or("parent")?.join("exec.0000"),
            format!(
                "{{\"type\":\"thread.started\",\"thread_id\":\"t\"}}\n{raw}\n{{\"type\":\"turn.completed\",\"usage\":{{}}}}\n"
            ),
        )?;
        (fake, raw)
    } else {
        let mut case = Case::load("app-server-turn")?;
        let at = case.position("turn/completed")?;
        let p = &case.frames[at]["params"];
        let raw = format!(
            r#"{{"method":"item/completed","params":{{"item":{{"type":"{kind}","id":"big-item",{content},"status":"completed","x_future":17}},"threadId":{thread},"turnId":{turn}}}}}"#,
            content = if kind == "fileChange" {
                format!(
                    r#""changes":[{{"path":"big.txt","kind":{{"type":"update"}},"diff":"{pad}"}}]"#
                )
            } else {
                format!(r#""command":"cat big","aggregatedOutput":"{pad}","exitCode":0"#)
            },
            thread = p["threadId"],
            turn = p["turn"]["id"]
        );
        case.frames.insert(at, json!({"hoh_marker":"big-item"}));
        let fake = world.fake("big-app", Some(&case), "exec", false)?;
        let file = fake.parent().ok_or("parent")?.join("frames.jsonl");
        std::fs::write(
            &file,
            read(&file)?.replace(
                r#"{"hoh_marker":"big-item"}"#,
                &if kind == "fileChange" {
                    format!("{}\n{raw}", raw.replace("item/completed", "item/started"))
                } else {
                    raw.clone()
                },
            ),
        )?;
        (fake, raw)
    };
    let mut turn = world.turn(&fake, "logs/big")?;
    if kind == "command_execution" {
        turn.launch.app_server_help = None;
    }
    let attempt = world.attempt("A1").await?;
    let outcome = run(&world, &attempt, &turn).await?;
    assert_eq!(
        outcome.state,
        AttemptState::Settled,
        "{kind}: {:?}",
        outcome.failure
    );
    assert!(
        outcome
            .max_buffered
            .is_some_and(|n| n <= (1 << 20) + (64 << 10))
    );
    let items = events(&world, "adapter.item")?;
    let item = items
        .iter()
        .find(|i| i["itemId"] == "big-item" && i["method"] != "item/started")
        .ok_or("big item missing")?;
    assert_eq!(item["itemType"], kind);
    let value = match kind {
        "fileChange" => {
            assert_eq!(item["changes"][0]["path"], "big.txt");
            &item["changes"][0]["diff"]
        }
        "command_execution" => &item["aggregated_output"],
        _ => &item["aggregatedOutput"],
    };
    assert_eq!(value["truncated"], true);
    assert_eq!(value["original_bytes"], pad.len());
    assert_eq!(value["sha256"], hex(pad.as_bytes()));
    assert!(
        value["prefix"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 4096 && pad.starts_with(s))
    );
    assert!(read(&outcome.stdout)?.contains(&raw), "raw content changed");
    let diagnostics = events(&world, "adapter.diagnostic")?;
    let d = diagnostics
        .iter()
        .find(|d| {
            d["reason"] == "known item strings truncated" && d["sha256"] == hex(raw.as_bytes())
        })
        .ok_or("truncation diagnosis")?;
    assert_eq!(d["length"], raw.len());
    assert_eq!(d["sha256"], hex(raw.as_bytes()));
    Ok(())
}

#[tokio::test]
async fn test_027_06_app_command_output_keeps_bounded_content_and_settles() -> R {
    large_codex_item("commandExecution").await
}
#[tokio::test]
async fn test_027_06_app_file_changes_keep_bounded_content_and_settle() -> R {
    large_codex_item("fileChange").await
}
#[tokio::test]
async fn test_027_06_exec_command_output_keeps_bounded_content_and_settles() -> R {
    large_codex_item("command_execution").await
}

/// ADR-045 decision 6's rule table and allowed-terminal table: a byte-identical copy of the live driver's
/// crates/hoh-app/tests/public_streams_live/faults.rs (S2D-F-202).
mod faults;

/// S2D-F-202 (DC-S2-VERDICT (V3)): every codex recording the rule table cites on the snapshot version (0.174.0), App
/// Server and exec, replayed through the product's adapter, ends in a terminal state the allowed-terminal table lists
/// for its cited frame's rule. The 429 App Server recording ends `turn failed` exactly: its `codexErrorInfo` is the
/// object `{"responseTooManyFailedAttempts":{"httpStatusCode":429}}`, which `failure_of` reads as no string (rules
/// 501/551); 500 and 502 pin the two service rows S2-b2 added (decision 6, "允许终态表的钉住").
#[tokio::test]
async fn s2c_cited_codex_fault_recordings_replay_to_an_allowed_terminal() -> R {
    let world = World::new()?;
    let base = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/_provider-faults"
    );
    let mut cases: Vec<&faults::Cited> = faults::CITED
        .iter()
        .filter(|c| c.family.agent() == "codex")
        .collect();
    cases.dedup_by_key(|c| c.case);
    assert_eq!(cases.len(), 9, "{cases:?}");
    let mut seen = BTreeMap::new();
    for (n, c) in cases.into_iter().enumerate() {
        let dir = format!("{base}/{}", c.case);
        let frames = faults::frames_of(&read(format!("{dir}/stdout.jsonl"))?);
        let (_, rule) =
            faults::first_fault(c.family, &frames).ok_or(format!("{}: no fault frame", c.case))?;
        let name = format!("s2c-{n}");
        let (fake, app_server) = if c.family == faults::Family::CodexAppServer {
            let recorded = Case::load_dir(&dir)?;
            (world.fake(&name, Some(&recorded), "exec", false)?, true)
        } else {
            (
                world.fake(
                    &name,
                    None,
                    &format!("../../_provider-faults/{}", c.case),
                    false,
                )?,
                false,
            )
        };
        let mut turn = world.turn(&fake, &format!("logs-{name}"))?;
        if !app_server {
            turn.launch.app_server_help = None;
        }
        let attempt = world.attempt(&format!("S2C{n}")).await?;
        let held = codex::start(&attempt, &turn, &gate(&world)?)?;
        held.open.send(()).map_err(|()| "gate closed")?;
        let facts = tokio::time::timeout(Duration::from_secs(60), held.ended).await??;
        let terminal = match facts.state {
            AttemptState::Failed => {
                faults::Terminal::Failed(facts.failure.as_deref().unwrap_or_default())
            }
            AttemptState::Cancelled => faults::Terminal::Cancelled,
            _ => faults::Terminal::Settled,
        };
        assert!(
            faults::allowed(c.family, rule, terminal),
            "{}: {rule:?} ends {terminal:?}, outside the allowed-terminal table",
            c.case
        );
        seen.insert(c.case, facts.failure.clone());
    }
    let want = [
        (
            "codex/0.174.0/app-server-fault-usage-limit",
            "usageLimitExceeded",
        ),
        (
            "codex/0.174.0/app-server-fault-503-retry-after",
            "TRANSIENT_EXTERNAL",
        ),
        (
            "codex/0.174.0/app-server-fault-429-retry-after",
            "turn failed",
        ),
        (
            "codex/0.174.0/app-server-fault-500-retry-after",
            "internalServerError",
        ),
        (
            "codex/0.174.0/app-server-fault-502-retry-after",
            "turn failed",
        ),
        (
            "codex/0.174.0/app-server-fault-401-invalid-key",
            "BLOCKED_AUTH",
        ),
        (
            "codex/0.174.0/app-server-fault-unauthenticated",
            "BLOCKED_AUTH",
        ),
        ("codex/0.174.0/exec-fault-usage-limit", "turn failed"),
        ("codex/0.174.0/exec-fault-unauthenticated", "BLOCKED_AUTH"),
    ];
    for (case, failure) in want {
        assert_eq!(
            seen.get(case).cloned().flatten().as_deref(),
            Some(failure),
            "{case}"
        );
    }
    Ok(())
}

/// The 429 App Server recording's own error through `failure_of`: `turn failed`, never the object's key (rules
/// 501/551; the replay above pins the same through the whole adapter).
#[test]
fn s2c_failure_of_the_recorded_429_object_is_turn_failed() -> R {
    let frames = faults::frames_of(&read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/_provider-faults/codex/0.174.0/app-server-fault-429-retry-after/stdout.jsonl"
    ))?);
    let error = &frames[16]["params"]["error"];
    assert_eq!(
        error["codexErrorInfo"],
        json!({"responseTooManyFailedAttempts": {"httpStatusCode": 429}})
    );
    let failure = codex::failure_of(Some(error), false);
    assert_eq!(failure, "turn failed");
    let rule = faults::rule_of(faults::Family::CodexAppServer, &frames, 16).ok_or("no rule")?;
    assert!(faults::allowed(
        faults::Family::CodexAppServer,
        rule,
        faults::Terminal::Failed(&failure)
    ));
    assert!(!faults::allowed(
        faults::Family::CodexAppServer,
        rule,
        faults::Terminal::Failed("responseTooManyFailedAttempts")
    ));
    Ok(())
}

/// ADAPTER-ITEM-RAW (REQ-011 / AC-011-05, REQ-014): real Codex App Server (`commandExecution`, `fileChange`, `error`,
/// `turn/completed` failed) and Codex exec (`command_execution`, `error`, `turn.failed`) producer paths persist raw
/// content in the store for raw audit and store-side readers, while `sse_event_json` omits those fields, names them
/// in `raw_audit_only`, and never emits the secret-shaped test vector.
#[tokio::test]
async fn test_011_05_adapter_item_raw_codex_app_server_and_exec_producers_withhold_content_in_sse_and_keep_store()
-> R {
    const SECRET: &str = "M4T09_NATIVE_FAULT_SECRET_c17d40b2";
    let bearer = format!("Authorization: Bearer {SECRET}");
    let world = World::new()?;

    // Path A: real Codex App Server producer persisting adapter.item (commandExecution + fileChange),
    // adapter.error, and adapter.turn_failed.
    let mut app_case = Case::load("app-server-turn")?;
    let thread = app_case.thread_id()?;
    let turn_id = app_case
        .frames
        .iter()
        .find_map(|f| f["result"]["turn"]["id"].as_str().map(str::to_owned))
        .ok_or("no turn id")?;
    let end = app_case.position("turn/completed")?;
    app_case.frames[end]["params"]["turn"]["status"] = json!("failed");
    app_case.frames[end]["params"]["turn"]["error"] = json!({
        "message": format!("token={SECRET}"),
        "codexErrorInfo": "internalServerError",
        "additionalDetails": format!("secret={SECRET}"),
    });
    app_case.frames.splice(
        end..end,
        [
            json!({
                "method": "item/started",
                "params": {
                    "threadId": thread,
                    "turnId": turn_id,
                    "item": {
                        "type": "commandExecution",
                        "id": "airaw-cmd",
                        "command": format!("curl -H '{bearer}' https://example.invalid"),
                        "status": "inProgress"
                    }
                }
            }),
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": thread,
                    "turnId": turn_id,
                    "item": {
                        "type": "commandExecution",
                        "id": "airaw-cmd",
                        "command": format!("curl -H '{bearer}' https://example.invalid"),
                        "status": "completed",
                        "exitCode": 0,
                        "aggregatedOutput": format!("{bearer}\nok\n")
                    }
                }
            }),
            json!({
                "method": "item/started",
                "params": {
                    "threadId": thread,
                    "turnId": turn_id,
                    "item": {
                        "type": "fileChange",
                        "id": "airaw-fc",
                        "status": "inProgress",
                        "changes": [{"path": "secret.txt", "kind": {"type": "update"}, "diff": format!("+{bearer}\n")}]
                    }
                }
            }),
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": thread,
                    "turnId": turn_id,
                    "item": {
                        "type": "fileChange",
                        "id": "airaw-fc",
                        "status": "completed",
                        "changes": [{"path": "secret.txt", "kind": {"type": "update"}, "diff": format!("+{bearer}\n")}]
                    }
                }
            }),
            json!({
                "method": "error",
                "params": {
                    "threadId": thread,
                    "turnId": turn_id,
                    "willRetry": true,
                    "error": {
                        "message": bearer,
                        "codexErrorInfo": null,
                        "additionalDetails": format!("api_key={SECRET}")
                    }
                }
            }),
        ],
    );
    let fake_app = world.fake("airaw-app", Some(&app_case), "exec", false)?;
    let app_attempt = world.attempt("A-APP").await?;
    let app_turn = world.turn(&fake_app, "logs/A-APP")?;
    let app_out = run(&world, &app_attempt, &app_turn).await?;
    assert_eq!(app_out.mode, Mode::AppServer);

    // Path B: real Codex exec producer persisting adapter.item (command_execution), adapter.error, and adapter.turn_failed.
    let fake_exec = world.fake("airaw-exec", None, "exec", false)?;
    let exec_dir = fake_exec.parent().ok_or("no exec dir")?;
    for entry in std::fs::read_dir(exec_dir)? {
        let p = entry?.path();
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("exec."))
        {
            std::fs::remove_file(p)?;
        }
    }
    let exec_frames = [
        json!({"type": "thread.started", "thread_id": "airaw-exec-thread"}),
        json!({"type": "turn.started"}),
        json!({
            "type": "item.started",
            "item": {
                "id": "airaw-exec-cmd",
                "type": "command_execution",
                "command": format!("curl -H '{bearer}' https://example.invalid"),
                "aggregated_output": "",
                "exit_code": null,
                "status": "in_progress"
            }
        }),
        json!({
            "type": "item.completed",
            "item": {
                "id": "airaw-exec-cmd",
                "type": "command_execution",
                "command": format!("curl -H '{bearer}' https://example.invalid"),
                "aggregated_output": format!("{bearer}\nexec-ok\n"),
                "exit_code": 0,
                "status": "completed"
            }
        }),
        json!({"type": "error", "message": format!("api_key={SECRET}")}),
        json!({"type": "turn.failed", "error": {"message": format!("password={SECRET}")}}),
    ];
    for (i, frame) in exec_frames.iter().enumerate() {
        std::fs::write(exec_dir.join(format!("exec.{i:04}")), format!("{frame}\n"))?;
    }
    let exec_attempt = world.attempt("A-EXEC").await?;
    let mut exec_turn = world.turn(&fake_exec, "logs/A-EXEC")?;
    exec_turn.launch.app_server_help = None;
    let exec_out = run(&world, &exec_attempt, &exec_turn).await?;
    assert_eq!(exec_out.mode, Mode::Exec);

    let rows = world.store.reader()?.events_after(0, 1000)?;
    let find_row = |attempt_id: &str, kind: &str, pred: &dyn Fn(&Value) -> bool| {
        rows.iter()
            .find(|r| r.kind == kind && r.payload["attempt_id"] == attempt_id && pred(&r.payload))
            .cloned()
            .ok_or_else(|| format!("missing stored row {attempt_id} {kind}"))
    };

    let app_cmd = find_row("A-APP", "adapter.item", &|p| {
        p["method"] == "item/completed" && p["itemId"] == "airaw-cmd"
    })?;
    let app_fc = find_row("A-APP", "adapter.item", &|p| {
        p["method"] == "item/completed" && p["itemId"] == "airaw-fc"
    })?;
    let app_err = find_row("A-APP", "adapter.error", &|_| true)?;
    let app_fail = find_row("A-APP", "adapter.turn_failed", &|_| true)?;
    let exec_cmd = find_row("A-EXEC", "adapter.item", &|p| {
        p["method"] == "item.completed" && p["itemId"] == "airaw-exec-cmd"
    })?;
    let exec_err = find_row("A-EXEC", "adapter.error", &|_| true)?;
    let exec_fail = find_row("A-EXEC", "adapter.turn_failed", &|_| true)?;

    // Stored rows retain raw audit content verbatim.
    assert!(app_cmd.payload["command"].to_string().contains(SECRET));
    assert!(
        app_cmd.payload["aggregatedOutput"]
            .to_string()
            .contains(SECRET)
    );
    assert!(app_fc.payload["changes"].to_string().contains(SECRET));
    assert!(app_err.payload["error"].to_string().contains(SECRET));
    assert!(app_fail.payload["error"].to_string().contains(SECRET));
    assert!(
        exec_cmd.payload["aggregated_output"]
            .to_string()
            .contains(SECRET)
    );
    assert!(exec_err.payload["error"].to_string().contains(SECRET));
    assert!(exec_fail.payload["error"].to_string().contains(SECRET));

    // Every persisted row's SSE projection omits the held fields, lists them in raw_audit_only,
    // and never carries the secret-shaped vector.
    for (label, row, expected_held) in [
        (
            "app commandExecution",
            &app_cmd,
            vec!["command", "aggregatedOutput"],
        ),
        ("app fileChange", &app_fc, vec!["changes"]),
        ("app error", &app_err, vec!["error"]),
        ("app turn_failed", &app_fail, vec!["error"]),
        (
            "exec command_execution",
            &exec_cmd,
            vec!["aggregated_output"],
        ),
        ("exec error", &exec_err, vec!["error"]),
        ("exec turn_failed", &exec_fail, vec!["error"]),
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
    // Sweep every persisted event of the run so no other event (e.g. item/started) leaks the secret either.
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

// DC-TOKACCT Amendment 1 (BNTK-R-200, R-202, R-203): what a `codex exec` attempt's row holds of its consumption.

/// The thread of the recorded `exec` turn: 14634 + 8 = 14642 tokens (the cached input is inside the input).
const EXEC_THREAD: &str = "01a1a3fe-be5e-7d50-9545-92d20e884ca3";
/// The thread of the recorded `app-server-turn`, at 14642 in all.
const APP_SERVER_THREAD: &str = "01a1a3ff-0661-7af2-b012-07f03f3c06dc";

/// What `codex exec resume` of `thread` prints. Synthetic: no resumed exec is recorded. The frames are the recorded
/// `exec` turn's; `turn.completed` carries the thread's running total (codex rust-v0.177.3,
/// codex-rs/exec/src/event_processor_with_jsonl_output.rs `usage_from_last_total`), here the numbers of the recorded
/// `app-server-resume` (line 22): 29298 + 16 = 29314, the first turn's 14642 included. This turn's own work is
/// 29314 - 14642 = 14672.
fn resumed_exec(thread: &str) -> Vec<Value> {
    vec![
        json!({"type": "thread.started", "thread_id": thread}),
        json!({"type": "turn.started"}),
        json!({"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": "HOH_SAMPLE_OK"}}),
        json!({"type": "turn.completed", "usage": {"input_tokens": 29298, "cached_input_tokens": 28672,
               "cache_write_input_tokens": 0, "output_tokens": 16, "reasoning_output_tokens": 0}}),
    ]
}

/// The native block of an exec turn that left `thread` at `total`: exec prints the components of the thread total, not
/// its `totalTokens` (DC-TOKACCT T18).
fn exec_block(thread: &str, total: u64) -> Value {
    json!({"id": thread, "scale": "codex_components", "total_tokens": total, "clean_exit": true})
}

/// Waits for the next second of the clock the attempts' start times are written by: two attempts that start in the same
/// second have no order (T20).
async fn next_second() -> R {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let rest = Duration::from_secs(now.as_secs() + 1).saturating_sub(now);
    tokio::time::sleep(rest + Duration::from_millis(5)).await;
    Ok(())
}

/// An exec turn of `fake`, resuming `resume`.
fn exec_turn(world: &World, fake: &Path, logs: &str, resume: Option<&str>) -> R<Turn> {
    let mut turn = world.turn(fake, logs)?;
    turn.launch.app_server_help = None;
    turn.launch.exec_resume_help = Some(turn.launch.exec_help.clone());
    turn.launch.resume = resume.map(str::to_owned);
    Ok(turn)
}

/// The usage of attempt `id`'s row.
fn stored_usage(world: &World, id: &str) -> R<Option<Value>> {
    Ok(world
        .store
        .reader()?
        .attempt(id)?
        .ok_or("no attempt")?
        .usage)
}

/// The tokens `consult::bounds::tokens` (hoh-core) reads from it: `total.totalTokens`, or exec's flat input and output.
fn counted(world: &World, id: &str) -> R<Option<f64>> {
    Ok(stored_usage(world, id)?.and_then(|usage| {
        usage
            .pointer("/total/totalTokens")
            .and_then(Value::as_f64)
            .or_else(|| Some(usage["input_tokens"].as_f64()? + usage["output_tokens"].as_f64()?))
    }))
}

/// `turn` in the runner's mode, its facts recorded as the runner records them: the attempt moves with the facts' usage.
async fn runner_turn(world: &World, attempt: &AttemptRef, turn: &Turn) -> R {
    use hoh_core::persistence::{AttemptFacts, AttemptMove, Session};
    let now = || Some(hoh_core::time::rfc3339_utc(std::time::SystemTime::now()));
    world
        .store
        .upsert_session(Session {
            session_id: attempt.session_id.clone(),
            agent: "codex".to_owned(),
            role: attempt.role.clone(),
            native_id: turn.launch.resume.clone(),
            native_path: None,
            agent_version: attempt.agent_version.clone(),
            capabilities: json!({"structured_events": true, "resume": true}),
        })
        .await?;
    let held = codex::start(attempt, turn, &gate(world)?)?;
    let step = |from, to, facts| AttemptMove {
        attempt_id: attempt.attempt_id.clone(),
        from,
        to,
        facts,
    };
    world
        .store
        .move_attempt(step(
            AttemptState::Prepared,
            AttemptState::Starting,
            AttemptFacts {
                session_id: Some(attempt.session_id.clone()),
                started_at: now(),
                ..AttemptFacts::default()
            },
        ))
        .await?;
    world
        .store
        .move_attempt(step(
            AttemptState::Starting,
            AttemptState::Running,
            AttemptFacts {
                pid: Some(i64::from(held.pid)),
                ..AttemptFacts::default()
            },
        ))
        .await?;
    held.open.send(()).map_err(|()| "gate closed")?;
    let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
    assert_eq!(facts.state, AttemptState::Settled, "{facts:?}");
    world
        .store
        .move_attempt(step(
            AttemptState::Running,
            facts.state,
            AttemptFacts {
                ended_at: now(),
                usage: facts.usage,
                ..AttemptFacts::default()
            },
        ))
        .await?;
    Ok(())
}

/// BNTK-R-203, T8: in both modes the row of the recorded exec turn holds the usage codex printed and the native block
/// the next resume is reduced by, and the resumed turn's row its own work alone, with the thread's total in its block.
#[tokio::test]
async fn a_resumed_exec_turn_stores_its_own_work_and_the_threads_total() -> R {
    for runner in [false, true] {
        let world = World::new()?;
        let first = world.fake("first", None, "exec", false)?;
        let second = world.fake("second", None, "exec", false)?;
        rewrite_exec(&second, &resumed_exec(EXEC_THREAD))?;
        for (id, turn) in [
            ("A1", exec_turn(&world, &first, "logs/A1", None)?),
            (
                "A2",
                exec_turn(&world, &second, "logs/A2", Some(EXEC_THREAD))?,
            ),
        ] {
            next_second().await?;
            let attempt = world.attempt(id).await?;
            if runner {
                runner_turn(&world, &attempt, &turn).await?;
            } else {
                let outcome = run(&world, &attempt, &turn).await?;
                assert_eq!(
                    (outcome.state, outcome.mode),
                    (AttemptState::Settled, Mode::Exec)
                );
            }
        }
        let mode = if runner { "runner" } else { "direct" };
        assert_eq!(
            stored_usage(&world, "A1")?,
            Some(json!({
                "input_tokens": 14634, "cached_input_tokens": 12160, "cache_write_input_tokens": 0,
                "output_tokens": 8, "reasoning_output_tokens": 0,
                "native": exec_block(EXEC_THREAD, 14642),
            })),
            "{mode}"
        );
        assert_eq!(
            stored_usage(&world, "A2")?,
            Some(json!({
                "total": {"totalTokens": 14672},
                "native": exec_block(EXEC_THREAD, 29314),
            })),
            "{mode}"
        );
    }
    Ok(())
}

/// T8: the App Server's attempt is a predecessor too. A role whose App Server degraded resumes the same thread over exec
/// (docs/adr/ADR-022.md decision 15): 29314 - 14642 = 14672.
#[tokio::test]
async fn an_exec_resume_of_an_app_server_thread_counts_its_own_work() -> R {
    let world = World::new()?;
    let case = Case::load("app-server-turn")?;
    assert_eq!(case.thread_id()?, APP_SERVER_THREAD);
    let first = world.fake("first", Some(&case), "exec", false)?;
    let outcome = run(
        &world,
        &world.attempt("A1").await?,
        &world.turn(&first, "logs/A1")?,
    )
    .await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::AppServer)
    );
    let second = world.fake("second", None, "exec", false)?;
    rewrite_exec(&second, &resumed_exec(APP_SERVER_THREAD))?;
    let turn = exec_turn(&world, &second, "logs/A2", Some(APP_SERVER_THREAD))?;
    next_second().await?;
    run(&world, &world.attempt("A2").await?, &turn).await?;
    assert_eq!(counted(&world, "A1")?, Some(14_642.0));
    assert_eq!(counted(&world, "A2")?, Some(14_672.0), "29314 - 14642");
    Ok(())
}

/// T18: the other way round too, and back. An exec turn starts the thread and leaves it at 14634 + 8 = 14642; the recorded
/// `app-server-resume` restores 14642 and ends at 29314: 14672; an exec turn then prints 60000 + 14 = 60014, of which
/// 60014 - 29314 = 30700 are its own.
#[tokio::test]
async fn an_app_server_resume_between_two_exec_turns_counts_like_them() -> R {
    let world = World::new()?;
    let exec = |name: &str, input: u64, output: u64| -> R<PathBuf> {
        let fake = world.fake(name, None, "exec", false)?;
        let mut lines = resumed_exec(APP_SERVER_THREAD);
        lines[3]["usage"]["input_tokens"] = json!(input);
        lines[3]["usage"]["output_tokens"] = json!(output);
        rewrite_exec(&fake, &lines)?;
        Ok(fake)
    };
    let first = exec_turn(&world, &exec("first", 14_634, 8)?, "logs/A1", None)?;
    let case = Case::load("app-server-resume")?;
    let mut second = world.turn(
        &world.fake("second", Some(&case), "exec", false)?,
        "logs/A2",
    )?;
    second.launch.resume = Some(APP_SERVER_THREAD.to_owned());
    let third = exec("third", 60_000, 14)?;
    let third = exec_turn(&world, &third, "logs/A3", Some(APP_SERVER_THREAD))?;
    let mut modes = Vec::new();
    for (id, turn) in [("A1", &first), ("A2", &second), ("A3", &third)] {
        next_second().await?;
        modes.push(run(&world, &world.attempt(id).await?, turn).await?.mode);
    }
    assert_eq!(modes, [Mode::Exec, Mode::AppServer, Mode::Exec]);
    assert_eq!(
        [
            counted(&world, "A1")?,
            counted(&world, "A2")?,
            counted(&world, "A3")?
        ],
        [Some(14_642.0), Some(14_672.0), Some(30_700.0)]
    );
    Ok(())
}

/// BNTK-R-300 (the reviewer's rv3_handoff), T18. The recorded `app-server-resume` on a thread whose window was rewritten
/// before: codex rust-v0.177.3 protocol.rs:2701-2715 sets the thread total to the window, 258400, and its components to
/// 0, and :2676-2681 then adds each call's usage to both. The turn's one call of 14672 takes them to 273072 and 14672.
/// The exec turn after it uses 1000000 and prints the components alone (event_processor_with_jsonl_output.rs:572-590):
/// 14672 + 1000000 = 1014564 + 108. 1d6602eef subtracted the 273072 from them and counted 741600.
#[tokio::test]
async fn an_exec_resume_of_a_rewritten_thread_counts_its_own_work() -> R {
    let world = World::new()?;
    let mut case = Case::load("app-server-resume")?;
    let none = json!({"totalTokens": 0, "inputTokens": 0, "cachedInputTokens": 0, "cacheWriteInputTokens": 0,
                      "outputTokens": 0, "reasoningOutputTokens": 0});
    let mut usages = case
        .frames
        .iter_mut()
        .filter(|f| f["method"] == "thread/tokenUsage/updated")
        .map(|f| &mut f["params"]["tokenUsage"]);
    let restored = usages.next().ok_or("no restored total")?;
    restored["last"] = none.clone();
    restored["total"] = none;
    restored["total"]["totalTokens"] = json!(258_400);
    let own = usages.next().ok_or("no total in the turn")?;
    assert_eq!(own["last"]["totalTokens"], 14_672, "the recorded call");
    own["total"] = own["last"].clone();
    own["total"]["totalTokens"] = json!(273_072);
    assert!(usages.next().is_none());
    let first = world.fake("first", Some(&case), "exec", false)?;
    let mut turn = world.turn(&first, "logs/A1")?;
    turn.launch.resume = Some(APP_SERVER_THREAD.to_owned());
    let outcome = run(&world, &world.attempt("A1").await?, &turn).await?;
    assert_eq!(
        (outcome.state, outcome.mode),
        (AttemptState::Settled, Mode::AppServer)
    );
    next_second().await?;
    let second = world.fake("second", None, "exec", false)?;
    let mut lines = resumed_exec(APP_SERVER_THREAD);
    lines[3]["usage"]["input_tokens"] = json!(1_014_564);
    lines[3]["usage"]["output_tokens"] = json!(108);
    rewrite_exec(&second, &lines)?;
    let turn = exec_turn(&world, &second, "logs/A2", Some(APP_SERVER_THREAD))?;
    run(&world, &world.attempt("A2").await?, &turn).await?;
    assert_eq!(counted(&world, "A1")?, Some(14_672.0));
    assert_eq!(counted(&world, "A2")?, Some(1_000_000.0), "1014672 - 14672");
    Ok(())
}

/// T19 on exec. The thread total is rewritten on a request the context window is too small for, which ends the turn: codex
/// exec then prints `error` and `turn.failed` and no usage; when only the compaction after a completed turn overflowed,
/// it prints `turn.completed` with the rewritten components, all 0 (the sources are in crates/hoh-agents/src/codex/
/// exec.rs, `exec_usage`). Neither is a total: the turn is unknown, and no baseline for the next one.
#[tokio::test]
async fn an_exec_turn_whose_window_was_rewritten_is_unknown_and_no_baseline() -> R {
    let failure = json!({"message": "Codex ran out of room in the model's context window."});
    let failed = [
        json!({"type": "error", "message": failure["message"]}),
        json!({"type": "turn.failed", "error": failure}),
    ];
    let zeros = [
        json!({"type": "turn.completed", "usage": {"input_tokens": 0, "cached_input_tokens": 0,
                              "cache_write_input_tokens": 0, "output_tokens": 0, "reasoning_output_tokens": 0}}),
    ];
    for (what, end) in [("failed", &failed[..]), ("all zero", &zeros[..])] {
        let world = World::new()?;
        let first = world.fake("first", None, "exec", false)?;
        let second = world.fake("second", None, "exec", false)?;
        let mut lines = resumed_exec(EXEC_THREAD);
        lines.truncate(3);
        lines.extend_from_slice(end);
        rewrite_exec(&second, &lines)?;
        let third = world.fake("third", None, "exec", false)?;
        rewrite_exec(&third, &resumed_exec(EXEC_THREAD))?;
        for (id, fake, resume) in [
            ("A1", &first, None),
            ("A2", &second, Some(EXEC_THREAD)),
            ("A3", &third, Some(EXEC_THREAD)),
        ] {
            next_second().await?;
            let turn = exec_turn(&world, fake, &format!("logs/{id}"), resume)?;
            run(&world, &world.attempt(id).await?, &turn).await?;
        }
        assert_eq!(counted(&world, "A1")?, Some(14_642.0), "{what}");
        let usage = stored_usage(&world, "A2")?.ok_or("no usage")?;
        assert_eq!(usage["native"]["id"], EXEC_THREAD, "{what}");
        assert_eq!(usage["native"]["total_tokens"], Value::Null, "{what}");
        assert_eq!(counted(&world, "A2")?, None, "{what}");
        assert_eq!(counted(&world, "A3")?, None, "{what}");
    }
    Ok(())
}

/// BNTK-R-202, T11: a sub-agent works on a thread of its own, whose tokens are in no total of the main thread, and exec
/// prints the total after filtering thread and turn: only the main thread's, of this turn (codex rust-v0.177.3,
/// codex-rs/exec/src/lib.rs:2135-2137; BNTK-R-401). Synthetic: the item is `CollabToolCallItem` of codex rust-v0.177.3
/// (codex-rs/exec/src/exec_events.rs, `ThreadItemDetails::CollabToolCall`), in each of the frames that carry an item.
#[tokio::test]
async fn an_exec_turn_with_a_sub_agent_is_unknown() -> R {
    let world = World::new()?;
    let mut counts = Vec::new();
    for (i, kind) in ["item.started", "item.updated", "item.completed"]
        .into_iter()
        .enumerate()
    {
        let name = format!("collab-{i}");
        let fake = world.fake(&name, None, "exec", false)?;
        let mut lines = resumed_exec(EXEC_THREAD);
        lines.insert(
            2,
            json!({"type": kind, "item": {
                "id": "item_1", "type": "collab_tool_call", "tool": "spawn_agent", "sender_thread_id": EXEC_THREAD,
                "receiver_thread_ids": ["01a1a3fe-0000-7000-8000-000000000001"], "prompt": "look",
                "agents_states": {}, "status": if kind == "item.completed" { "completed" } else { "in_progress" }
            }}),
        );
        rewrite_exec(&fake, &lines)?;
        let id = format!("A{i}");
        let turn = exec_turn(&world, &fake, &format!("logs/{name}"), None)?;
        let attempt = world
            .attempt_in("codex", &id, &format!("S{i}"), "0.166.0")
            .await?;
        run(&world, &attempt, &turn).await?;
        counts.push((kind, counted(&world, &id)?));
    }
    assert_eq!(
        counts,
        [
            ("item.started", None),
            ("item.updated", None),
            ("item.completed", None)
        ]
    );
    Ok(())
}

/// T8: an exec turn asked to resume one thread that ran on another is unknown, also when an attempt ran on that other
/// one before: reduced by the App Server's turn A0, at 14642, it would count 29314 - 14642 = 14672.
#[tokio::test]
async fn an_exec_resume_that_ran_on_another_thread_is_unknown() -> R {
    let world = World::new()?;
    let other = world.fake(
        "other",
        Some(&Case::load("app-server-turn")?),
        "exec",
        false,
    )?;
    run(
        &world,
        &world.attempt("A0").await?,
        &world.turn(&other, "logs/A0")?,
    )
    .await?;
    assert_eq!(counted(&world, "A0")?, Some(14_642.0));
    next_second().await?;
    let first = world.fake("first", None, "exec", false)?;
    run(
        &world,
        &world.attempt("A1").await?,
        &exec_turn(&world, &first, "logs/A1", None)?,
    )
    .await?;
    let second = world.fake("second", None, "exec", false)?;
    rewrite_exec(&second, &resumed_exec(APP_SERVER_THREAD))?;
    let turn = exec_turn(&world, &second, "logs/A2", Some(EXEC_THREAD))?;
    next_second().await?;
    run(&world, &world.attempt("A2").await?, &turn).await?;
    assert_eq!(counted(&world, "A2")?, None);
    Ok(())
}

/// T2, unknown is never 0: with no usage reported in the turn, exec prints zeros (`usage_from_last_total`'s default in
/// rust-v0.177.3), which measure nothing. Synthetic for that reason.
#[tokio::test]
async fn an_exec_turn_whose_usage_is_all_zero_is_unknown() -> R {
    let world = World::new()?;
    let fake = world.fake("zeros", None, "exec", false)?;
    let mut lines = resumed_exec(EXEC_THREAD);
    lines[3]["usage"] = json!({"input_tokens": 0, "cached_input_tokens": 0, "cache_write_input_tokens": 0,
                               "output_tokens": 0, "reasoning_output_tokens": 0});
    rewrite_exec(&fake, &lines)?;
    let turn = exec_turn(&world, &fake, "logs/A1", None)?;
    run(&world, &world.attempt("A1").await?, &turn).await?;
    assert_eq!(counted(&world, "A1")?, None);
    Ok(())
}

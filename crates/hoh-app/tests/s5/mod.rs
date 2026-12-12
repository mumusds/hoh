//! S5: real PTY and product host, with a recording fake executor (no live agents).
use super::*;
use hoh_app::host::{Executor, Host, HostConfig, RunnerConfig};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct RecordingAgent {
    inputs: Mutex<Vec<(String, String)>>,
    leaders: Mutex<Vec<(u32, String)>>,
    releases: Arc<Mutex<Vec<std::process::ChildStdin>>>,
}

/// Pauses `HostHooks::input_delivered` for one target message_id so subsequent outbox rows for that role stay
/// `PENDING` across a rebind checkpoint without depending on the product's 10 s `executor.steer` timeout (M4L2-100).
#[derive(Debug, Default)]
struct HoldDelivery {
    target: Mutex<Option<String>>,
    state: Mutex<(bool, bool)>,
    cond: std::sync::Condvar,
}

impl HoldDelivery {
    fn arm(&self, message_id: String) {
        *self.target.lock().unwrap_or_else(|p| p.into_inner()) = Some(message_id);
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = (false, false);
    }

    fn wait_entered(&self, timeout: Duration) -> R {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (guard, result) = self
            .cond
            .wait_timeout_while(guard, timeout, |s| !s.0)
            .unwrap_or_else(|p| p.into_inner());
        if guard.0 {
            Ok(())
        } else {
            Err(format!("delivery hook was not entered within {timeout:?} ({result:?})").into())
        }
    }

    fn release(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.1 = true;
        self.cond.notify_all();
    }
}

impl hoh_app::host::HostHooks for HoldDelivery {
    fn input_delivered(&self, message_id: &str) {
        let matches = self
            .target
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_deref()
            == Some(message_id);
        if !matches {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.0 = true;
        self.cond.notify_all();
        drop(
            self.cond
                .wait_while(guard, |s| !s.1)
                .unwrap_or_else(|p| p.into_inner()),
        );
    }
}

struct ReleaseOnDrop(Arc<HoldDelivery>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Executor for RecordingAgent {
    fn deliver(
        &self,
        work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        Sixty.deliver(work)
    }
    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "read -r go; [ \"$go\" = go ] || exit 1; read -r done; exit 0",
            ])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        let start = hoh_agents::identity::start_id(pid)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing fake process identity".to_owned())?;
        self.leaders
            .lock()
            .map_err(|e| e.to_string())?
            .push((pid, start));
        let mut stdin = child.stdin.take().ok_or_else(|| "stdin".to_owned())?;
        let releases = self.releases.clone();
        let (tx, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let status = child.wait();
            let _ = tx.send(hoh_app::host::Outcome {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: format!("{status:?}"),
                group_gone: crate::world::group_exit::group_gone_after_reap(pid),
                class: hoh_core::retry::FailureClass::Decision,
                observed: Default::default(),
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(hoh_app::host::Started {
            pid,
            gate: hoh_app::host::Gate::new(move || {
                use std::io::Write as _;
                stdin.write_all(b"go\n").map_err(|e| e.to_string())?;
                releases.lock().map_err(|e| e.to_string())?.push(stdin);
                Ok(())
            }),
            ended,
            prompt: None,
            ran: None,
        })
    }
    fn steer(
        &self,
        work: &hoh_app::host::Work,
        input: &hoh_core::persistence::InputRow,
    ) -> tokio::sync::oneshot::Receiver<hoh_agents::codex::SteerReceipt> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let receipt = match (self.inputs.lock(), input.payload["text"].as_str()) {
            (Ok(mut inputs), Some(text)) => {
                inputs.push((work.role.clone(), text.into()));
                hoh_agents::codex::SteerReceipt::Delivered {
                    turn_id: work.attempt_id.clone(),
                }
            }
            _ => hoh_agents::codex::SteerReceipt::Rejected {
                reason: "fake could not record input".into(),
            },
        };
        let _ = tx.send(receipt);
        rx
    }
}

struct Cleanup(Arc<RecordingAgent>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let leaders = self
            .0
            .leaders
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for (pid, start) in leaders.iter() {
            if hoh_agents::identity::start_id(*pid).ok().flatten().as_ref() == Some(start)
                && let Some(pid) = i32::try_from(*pid)
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process_group(pid, Signal::KILL);
            }
        }
    }
}

fn fixture(
    runtime: &tokio::runtime::Runtime,
    world: &world::World,
    active: bool,
    agent: Arc<RecordingAgent>,
    hooks: Option<Arc<dyn hoh_app::host::HostHooks>>,
) -> R<Host> {
    world.configure(&[("cto", "claude"), ("developer", "claude")], "")?;
    let initial = runtime.block_on(world.start_plain_host(None))?;
    runtime.block_on(initial.shutdown());
    // docs/adr/ADR-022.md decision 6 and its M4-T08 S1 note: this file's team and scheduler (cto and developer claude,
    // every other role and the scheduler built in) have the built-in team identity, so the host's start makes no team
    // revision. The current revision stays the built-in revision 0, whose row the first team transaction writes
    // (decision 3); the run's roles are bound at it, as StartRun binds them at the current revision.
    assert_eq!(
        team_revisions(world)?,
        json!([]),
        "a built-in-identity file makes no team revision"
    );
    let p = world.query("SELECT project_id FROM projects")?;
    world.exec(&format!("{}\nUPDATE role_bindings SET config_revision={BUILTIN_TEAM_REVISION} WHERE run_id='R';
        INSERT INTO role_bindings(run_id,role,agent,role_epoch,config_revision,bound_at)
        VALUES ('R','cto','claude',1,{BUILTIN_TEAM_REVISION},'2026-11-22T00:00:00Z');
        UPDATE sessions SET capabilities_json=json_set(capabilities_json,'$.mid_turn_steer',json('true'));
        UPDATE tasks SET state='{}';", ATTACH_WORLD.replace(":p", &format!("'{p}'")), if active {"READY"} else {"BLOCKED"}))?;
    let mut config = HostConfig::new(&world.project());
    config.port = 0;
    config.store.wal_probe = Some(world::probe());
    if let Some(hooks) = hooks {
        config.hooks = hooks;
    }
    if active {
        config.runner = Some(RunnerConfig {
            executor: agent,
            context: hoh_core::decision::Context {
                required_capabilities: [("developer".to_owned(), Default::default())].into(),
                ..Default::default()
            },
        });
    }
    let host = runtime.block_on(start_when_free(config))?;
    if active {
        world.wait(
            "SELECT state FROM attempts WHERE task_id='T1'",
            "RUNNING",
            WAIT,
        )?;
    }
    Ok(host)
}

/// The built-in team's revision (docs/adr/ADR-022.md decision 3): the current one while no team revision row exists.
const BUILTIN_TEAM_REVISION: i64 = 0;

/// Every team revision row of the project in revision order: its revision, state and source (`{"kind": "builtin"}`, a
/// command and its id, or the configuration file).
fn team_revisions(world: &world::World) -> R<serde_json::Value> {
    Ok(serde_json::from_str(&world.query(
        "SELECT json_group_array(json_object('revision', revision, 'state', state, \
         'source', json_extract(config_json, '$.source'))) FROM (SELECT * FROM team_revisions ORDER BY revision)",
    )?)?)
}

/// The project's current team revision as a client reads it, run R's `projection.team_revision` (docs/adr/ADR-022.md
/// decision 18): what a ConfigureTeam names as its `expected_revision`.
fn current_team_revision(runtime: &tokio::runtime::Runtime, host: &Host) -> R<i64> {
    let (status, run) = runtime.block_on(world::exchange(host, "GET", "/v1/runs/R", None))?;
    if status != 200 {
        return Err(format!("GET /v1/runs/R: {status} {run}").into());
    }
    run["projection"]["team_revision"]
        .as_i64()
        .ok_or_else(|| format!("no projection.team_revision: {run}").into())
}

fn runtime() -> R<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?)
}

fn attached(world: &world::World) -> R<(Pty, Hoh)> {
    let pty = Pty::new(34, 150)?;
    let child = world.hoh_pty(&pty, &["attach", "R"])?;
    pty::screen_until(&pty, 34, 150, WAIT, |s| {
        s.lines().next().is_some_and(|s| s.contains("run R"))
    })?;
    Ok((pty, child))
}

/// The marker is drawn only after this command has left the editor.
/// Host-bound drafts stay until 202, so a prompt row that was already `>` does not count.
/// Slash rewrites the typed text (`/st` becomes `/status`) before the echo, so a new `你：` row
/// counts. The editor must not still be holding `text` when the marker is typed.
fn submit(pty: &mut Pty, text: &str, marker: &str) -> R<String> {
    let before = pty::snapshot(&pty.output(), 34, 150)?;
    let echoes = before
        .lines()
        .filter(|line| line.starts_with("你："))
        .count();
    pty.send(format!("{text}\r").as_bytes())?;
    let end = std::time::Instant::now() + WAIT;
    loop {
        let screen = pty::snapshot(&pty.output(), 34, 150)?;
        let holding = screen
            .lines()
            .any(|line| line == format!("> {text}") || line.starts_with(&format!("> {text}")));
        let idle = screen.lines().any(|line| line == ">")
            && !screen
                .lines()
                .any(|line| line.starts_with('>') && line != ">");
        let new_echo = screen
            .lines()
            .any(|line| line.starts_with("你：") && !before.lines().any(|old| old == line));
        let grew = screen
            .lines()
            .filter(|line| line.starts_with("你："))
            .count()
            > echoes;
        let saw = if text.starts_with('\u{1b}') {
            screen.contains('→') && !screen.contains("选择目标职位")
        } else {
            new_echo || grew
        };
        if saw && idle && !holding {
            break;
        }
        if std::time::Instant::now() > end {
            return Err(format!("the editor did not clear after {text:?}:\n{screen}").into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    pty.send(marker.as_bytes())?;
    pty::screen_until(pty, 34, 150, WAIT, |s| {
        s.lines().any(|s| s == format!("> {marker}"))
    })
}

fn stop(pty: &mut Pty, child: &mut Hoh) -> R {
    signal(child, Signal::TERM)?;
    assert_eq!(exit_within(child, WAIT)?.code(), Some(143));
    pty.drained(WAIT)?;
    Ok(())
}

fn evidence(name: &str, value: &str) -> R {
    if let Some(dir) = std::env::var_os("HOH_EVIDENCE_DIR") {
        std::fs::write(Path::new(&dir).join(name), value)?;
    }
    Ok(())
}

#[test]
fn test_007_03_picker_commands_and_explicit_agent_forwarding() -> R {
    let runtime = runtime()?;
    let world = world::World::named("s5-slash")?;
    let agent = Arc::new(RecordingAgent::default());
    let _cleanup = Cleanup(agent.clone());
    let host = fixture(&runtime, &world, true, agent.clone(), None)?;
    let (mut pty, mut child) = attached(&world)?;
    // Enter on /help and the marker give an observable barrier even before the picker is implemented.
    pty.send(b"/")?;
    pty::screen_until(&pty, 34, 150, WAIT, |s| s.lines().any(|s| s == "> /"))?;
    let screen = pty::snapshot(&pty.output(), 34, 150)?;
    for command in [
        "/plan", "/build", "/auto", "/team", "/model", "/status", "/resume", "/help",
    ] {
        assert!(screen.contains(command), "missing {command}: {screen}");
    }
    evidence("test-007-03-menu.txt", &screen)?;
    pty.send(b"\x03")?;
    let before = world.query("SELECT count(*) FROM commands")?;
    for (i, text) in [
        "/foo",
        "/agent",
        "/agent /compact",
        "/agent developer",
        "/agent absent /compact",
    ]
    .iter()
    .enumerate()
    {
        let screen = submit(&mut pty, text, &format!("invalid{i}"))?;
        assert_eq!(
            world.query("SELECT count(*) FROM commands")?,
            before,
            "{screen}"
        );
        if *text == "/foo" {
            assert!(screen.contains("unknown command"), "{screen}");
        }
        pty.send(b"\x03")?;
    }
    for (i, (text, expected)) in [
        ("/st", "状态 RUNNING"),
        ("/help", "Shift+Tab"),
        ("/team", "编辑属后续任务"),
        ("/model", "编辑属后续任务"),
    ]
    .into_iter()
    .enumerate()
    {
        let screen = submit(&mut pty, text, &format!("local{i}"))?;
        assert!(screen.contains(expected), "{screen}");
        assert_eq!(world.query("SELECT count(*) FROM commands")?, before);
        pty.send(b"\x03")?;
    }
    submit(&mut pty, "/plan", "mode")?;
    assert_eq!(
        world.query("SELECT count(*) FROM commands WHERE kind='SetMode'")?,
        "1"
    );
    assert!(agent.inputs.lock().unwrap().is_empty());
    pty.send(b"\x03")?;
    let screen = submit(&mut pty, "/agent developer /compact", "sent")?;
    assert!(screen.contains("→ developer"), "{screen}");
    world.wait(
        "SELECT count(*) FROM input_queue WHERE target_role='developer' AND state='DELIVERED'",
        "1",
        WAIT,
    )?;
    assert_eq!(
        *agent.inputs.lock().unwrap(),
        vec![("developer".into(), "/compact".into())]
    );
    assert_eq!(
        world
            .query("SELECT kind || ':' || json_extract(payload_json,'$.text') FROM input_queue")?,
        "STEER:/compact"
    );
    evidence("test-007-03-forward.txt", &screen)?;
    stop(&mut pty, &mut child)?;
    runtime.block_on(host.shutdown());
    Ok(())
}

#[test]
fn test_017_04_role_resolution_and_stale_epoch() -> R {
    let runtime = runtime()?;
    let world = world::World::named("s5-role")?;
    let agent = Arc::new(RecordingAgent::default());
    let _cleanup = Cleanup(agent.clone());
    let hold = Arc::new(HoldDelivery::default());
    let _release = ReleaseOnDrop(hold.clone());
    let host = fixture(&runtime, &world, true, agent.clone(), Some(hold.clone()))?;
    let (mut pty, mut child) = attached(&world)?;
    let screen = submit(&mut pty, "@claude 先写测试", "routed")?;
    assert_eq!(
        world.query("SELECT target_role FROM input_queue")?,
        "developer",
        "{screen}"
    );
    assert!(screen.contains("→ developer"), "{screen}");
    world.wait("SELECT state FROM input_queue", "DELIVERED", WAIT)?;
    assert_eq!(
        *agent.inputs.lock().unwrap(),
        vec![("developer".into(), "先写测试".into())]
    );
    evidence("test-017-04-resolved.txt", &screen)?;
    // ASK cannot interrupt this turn, so it remains queued for the next attempt. Hold `developer`'s per-role
    // dispatcher in `HostHooks::input_delivered` right after `late` is staged (no 10 s steer timeout) so
    // `late-outbox` stays PENDING:1 in outbox until after the rebind checkpoint commits (M4L2-100).
    let id = hoh_core::ids::child_id("late", "input");
    hold.arm(id.clone());
    let revision: i64 = world
        .query("SELECT revision FROM runs WHERE run_id='R'")?
        .parse()?;
    let ask = json!({"schema_version":"1.0","command_id":"late","idempotency_key":"late","kind":"SendInput","run_id":"R","expected_revision":revision,
        "payload":{"text":"late input","input_kind":"ASK","target_role":"developer"}});
    assert_eq!(
        runtime
            .block_on(world::exchange(&host, "POST", "/v1/commands", Some(&ask)))?
            .0,
        202
    );
    hold.wait_entered(WAIT)?;
    let receipt = world.query(&format!(
        "SELECT result_json FROM receipts WHERE message_id='{id}'"
    ))?;
    let revision: i64 = world
        .query("SELECT revision FROM runs WHERE run_id='R'")?
        .parse()?;
    let late_outbox = json!({"schema_version":"1.0","command_id":"late-outbox","idempotency_key":"late-outbox","kind":"SendInput","run_id":"R","expected_revision":revision,
        "payload":{"text":"late outbox input","input_kind":"STEER","target_role":"developer"}});
    assert_eq!(
        runtime
            .block_on(world::exchange(
                &host,
                "POST",
                "/v1/commands",
                Some(&late_outbox)
            ))?
            .0,
        202
    );
    let late_outbox_id = hoh_core::ids::child_id("late-outbox", "input");
    assert_eq!(
        world.query(&format!(
            "SELECT state || ':' || role_epoch FROM outbox WHERE message_id='{late_outbox_id}'"
        ))?,
        "PENDING:1"
    );
    // The fixture's file made no team revision (ADR-022 decision 6, M4-T08 S1 note): the client's expected revision is
    // the built-in revision 0 both roles are bound at, and no revision row exists before this first ConfigureTeam.
    let team_revision = current_team_revision(&runtime, &host)?;
    assert_eq!(team_revision, BUILTIN_TEAM_REVISION);
    assert_eq!(team_revisions(&world)?, json!([]));
    let change = json!({"schema_version":"1.0","command_id":"rebind","idempotency_key":"rebind","kind":"ConfigureTeam","run_id":"R","expected_revision":team_revision,
        "payload":{"bindings":{"developer":{"agent":"codex"}},"apply_at":"checkpoint"}});
    let (status, reply) = runtime.block_on(world::exchange(
        &host,
        "POST",
        "/v1/commands",
        Some(&change),
    ))?;
    assert_eq!(status, 202, "{reply}");
    assert_eq!(reply["revision"], 1, "{reply}");
    // Release the fake turn through its pipe; the host runner settles it and applies the rebind checkpoint itself.
    for mut stdin in agent.releases.lock().unwrap().drain(..) {
        use std::io::Write as _;
        stdin.write_all(b"done\n")?;
    }
    world.wait(
        "SELECT state FROM attempts WHERE task_id='T1'",
        "SETTLED",
        WAIT,
    )?;
    world.wait(
        "SELECT agent || ':' || role_epoch FROM role_bindings WHERE role='developer'",
        "codex:2",
        WAIT,
    )?;
    // The ConfigureTeam's transaction wrote the built-in revision 0 and its own revision 1 (decision 3); the developer
    // was rebound at revision 1.
    assert_eq!(
        team_revisions(&world)?,
        json!([
            {"revision": 0, "state": "APPLIED", "source": {"kind": "builtin"}},
            {"revision": 1, "state": "APPLIED", "source": {"kind": "command", "command_id": "rebind"}},
        ])
    );
    assert_eq!(
        world.query("SELECT config_revision FROM role_bindings WHERE role='developer'")?,
        "1"
    );
    // The attempt keeps the revision it was created at, the built-in one (ADR-022, M4-T08 S1 note).
    assert_eq!(
        world.query("SELECT config_revision FROM attempts WHERE task_id='T1'")?,
        BUILTIN_TEAM_REVISION.to_string()
    );
    // Release the delivery hook; `late` ACKs and the host's own delivery loop processes `late-outbox` (epoch 1)
    // against epoch 2 while the sweep rejects `late` (ASK, epoch 1).
    hold.release();
    for outbox_id in [&id, &late_outbox_id] {
        world.wait(
            &format!("SELECT state FROM outbox WHERE message_id='{outbox_id}'"),
            "ACKED",
            WAIT,
        )?;
    }
    for stale_id in [&late_outbox_id, &id] {
        world.wait(
            &format!("SELECT state FROM input_queue WHERE input_id='{stale_id}'"),
            "REJECTED",
            WAIT,
        )?;
        assert_eq!(
            world.query(&format!(
                "SELECT json_extract(payload_json,'$.reason') FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='{stale_id}'"
            ))?,
            "STALE_ROLE_EPOCH",
            "{stale_id}"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='{stale_id}'"
            ))?,
            "1",
            "{stale_id}"
        );
    }
    // Current-epoch inputs submitted through HTTP stay QUEUED across a positive host sweep barrier (M4L2-101):
    // queue both epoch-2 developer inputs into `input_queue` first, then queue an epoch-1 `cto` probe and rebind
    // `cto` so the host's sweep rejects the probe before we check the epoch-2 developer inputs.
    let mut current_ids = Vec::new();
    for (cmd_id, kind) in [("current-ask", "ASK"), ("current-steer", "STEER")] {
        let revision: i64 = world
            .query("SELECT revision FROM runs WHERE run_id='R'")?
            .parse()?;
        let body = json!({"schema_version":"1.0","command_id":cmd_id,"idempotency_key":cmd_id,"kind":"SendInput","run_id":"R","expected_revision":revision,
            "payload":{"text":cmd_id,"input_kind":kind,"target_role":"developer"}});
        assert_eq!(
            runtime
                .block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?
                .0,
            202
        );
        let input_id = hoh_core::ids::child_id(cmd_id, "input");
        assert_eq!(
            world.query(&format!(
                "SELECT state || ':' || json_extract(payload_json,'$.role_epoch') FROM input_queue WHERE input_id='{input_id}'"
            ))?,
            "QUEUED:2",
            "SendInput must enqueue current-epoch {input_id} before the sweep barrier"
        );
        current_ids.push(input_id);
    }
    let revision: i64 = world
        .query("SELECT revision FROM runs WHERE run_id='R'")?
        .parse()?;
    let probe = json!({"schema_version":"1.0","command_id":"sweep-probe","idempotency_key":"sweep-probe","kind":"SendInput","run_id":"R","expected_revision":revision,
        "payload":{"text":"sweep probe","input_kind":"ASK","target_role":"cto"}});
    assert_eq!(
        runtime
            .block_on(world::exchange(&host, "POST", "/v1/commands", Some(&probe)))?
            .0,
        202
    );
    let probe_id = hoh_core::ids::child_id("sweep-probe", "input");
    assert_eq!(
        world.query(&format!(
            "SELECT state || ':' || json_extract(payload_json,'$.role_epoch') FROM input_queue WHERE input_id='{probe_id}'"
        ))?,
        "QUEUED:1",
        "SendInput must enqueue epoch-1 cto probe before rebinding cto"
    );
    // The developer's ConfigureTeam made revision 1, the current one a client now reads.
    let team_revision = current_team_revision(&runtime, &host)?;
    assert_eq!(team_revision, 1);
    let cto_rebind = json!({"schema_version":"1.0","command_id":"rebind-cto","idempotency_key":"rebind-cto","kind":"ConfigureTeam","run_id":"R","expected_revision":team_revision,
        "payload":{"bindings":{"cto":{"agent":"codex"}},"apply_at":"checkpoint"}});
    let (status, reply) = runtime.block_on(world::exchange(
        &host,
        "POST",
        "/v1/commands",
        Some(&cto_rebind),
    ))?;
    assert_eq!(status, 202, "{reply}");
    assert_eq!(reply["revision"], 2, "{reply}");
    world.wait(
        "SELECT agent || ':' || role_epoch FROM role_bindings WHERE role='cto'",
        "codex:2",
        WAIT,
    )?;
    assert_eq!(
        team_revisions(&world)?,
        json!([
            {"revision": 0, "state": "APPLIED", "source": {"kind": "builtin"}},
            {"revision": 1, "state": "APPLIED", "source": {"kind": "command", "command_id": "rebind"}},
            {"revision": 2, "state": "APPLIED", "source": {"kind": "command", "command_id": "rebind-cto"}},
        ])
    );
    assert_eq!(
        world.query("SELECT config_revision FROM role_bindings WHERE role='cto'")?,
        "2"
    );
    world.wait(
        &format!("SELECT state FROM input_queue WHERE input_id='{probe_id}'"),
        "REJECTED",
        WAIT,
    )?;
    assert_eq!(
        world.query(&format!(
            "SELECT json_extract(payload_json,'$.reason') FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='{probe_id}'"
        ))?,
        "STALE_ROLE_EPOCH",
        "sweep probe must prove host sweep ran after current-epoch inputs were queued"
    );
    for current_id in current_ids {
        assert_eq!(
            world.query(&format!(
                "SELECT state || ':' || json_extract(payload_json,'$.role_epoch') FROM input_queue WHERE input_id='{current_id}'"
            ))?,
            "QUEUED:2",
            "host sweep must keep current-epoch {current_id}"
        );
    }
    assert_eq!(
        world.query(&format!(
            "SELECT result_json FROM receipts WHERE message_id='{id}'"
        ))?,
        receipt,
        "routing receipt remains immutable"
    );
    assert_eq!(
        world.query(
            "SELECT state FROM input_queue WHERE json_extract(payload_json,'$.text')='先写测试'"
        )?,
        "APPLIED"
    );
    let rows =
        world.rows("SELECT target_role,state,payload_json FROM input_queue ORDER BY rowid")?;
    evidence(
        "test-017-04-inputs.json",
        &serde_json::to_string_pretty(&rows)?,
    )?;
    stop(&mut pty, &mut child)?;
    runtime.block_on(host.shutdown());
    Ok(())
}

#[test]
fn test_017_04_ambiguous_agent_picker_cancel_and_select() -> R {
    // This test's host must stop on an early error or assertion panic too.
    struct StopHost<'a> {
        runtime: &'a tokio::runtime::Runtime,
        host: Option<Host>,
    }
    impl Drop for StopHost<'_> {
        fn drop(&mut self) {
            if let Some(host) = self.host.take() {
                let stopped = self.runtime.block_on(host.shutdown());
                assert!(
                    stopped || std::thread::panicking(),
                    "picker host shutdown incomplete"
                );
            }
        }
    }
    let runtime = runtime()?;
    let world = world::World::named("s5-picker")?;
    let agent = Arc::new(RecordingAgent::default());
    let host = fixture(&runtime, &world, false, agent, None)?;
    let _stop_host = StopHost {
        runtime: &runtime,
        host: Some(host),
    };
    let (mut pty, mut child) = attached(&world)?;
    pty.send("@claude 先写测试\r".as_bytes())?;
    let screen = pty::screen_until(&pty, 34, 150, WAIT, |s| s.contains("选择目标职位"))?;
    assert!(
        screen.contains("cto") && screen.contains("developer"),
        "{screen}"
    );
    assert_eq!(world.query("SELECT count(*) FROM input_queue")?, "0");
    pty.send(b"\x1b")?;
    // The held draft is already `> @claude 先写测试` while the picker is open. Wait until Esc
    // has closed the picker, not until that prompt line exists.
    pty::screen_until(&pty, 34, 150, WAIT, |s| {
        !s.contains("选择目标职位") && s.lines().any(|s| s == "> @claude 先写测试")
    })?;
    assert_eq!(world.query("SELECT count(*) FROM input_queue")?, "0");
    // AC-015-02: Esc disarms; an unchanged Enter cannot reopen the picker. Observe
    // either new frame so a broken guard fails the assertion instead of just timing out.
    pty.send(b"\r")?;
    let refused = pty::screen_until(&pty, 34, 150, WAIT, |s| {
        s.contains("已返回编辑，未发送") || s.contains("选择目标职位")
    })?;
    assert!(
        refused.contains("已返回编辑，未发送")
            && !refused.contains("选择目标职位")
            && refused.lines().any(|line| line == "> @claude 先写测试"),
        "unchanged Enter after Esc must remain disarmed: {refused}"
    );
    assert_eq!(world.query("SELECT count(*) FROM input_queue")?, "0");
    pty.send(b"!\r")?;
    pty::screen_until(&pty, 34, 150, WAIT, |s| s.contains("选择目标职位"))?;
    // Down and Enter in one write used to confirm `cto` before the highlight moved.
    pty.send(b"\x1b[B")?;
    let moved = pty::screen_until(&pty, 34, 150, WAIT, |s| s.contains("> developer"))?;
    assert!(
        moved.contains("选择目标职位"),
        "Down left the picker:\n{moved}"
    );
    pty.send(b"\r")?;
    pty::screen_until(&pty, 34, 150, WAIT, |s| {
        s.contains("→ developer")
            && !s.contains("选择目标职位")
            && s.lines().any(|line| line == ">")
    })?;
    pty.send(b"chosen")?;
    let screen = pty::screen_until(&pty, 34, 150, WAIT, |s| {
        s.lines().any(|line| line == "> chosen")
    })?;
    assert_eq!(
        world.query("SELECT target_role FROM input_queue")?,
        "developer",
        "{screen}"
    );
    assert!(screen.contains("→ developer"), "{screen}");
    assert_eq!(
        world.query("SELECT json_extract(payload_json,'$.text') FROM input_queue")?,
        "先写测试!",
        "the confirmed edit and selected target reach the same input"
    );
    evidence("test-017-04-picker.txt", &screen)?;
    stop(&mut pty, &mut child)?;
    Ok(())
}

// These direct-PTY keyboard regressions cover T07S1-100, not the complete TEST-015-02
// four-path/mouse matrix. They reuse S5's two-Claude-role product fixture.
fn fix1_target_picker_alt_enter(millis: u64) -> R {
    let label = format!("fix1-picker-alt-{millis}");
    keyboard::retry_escape_enter(&label, |number| picker_attempt(millis, number, &label))
}

fn picker_attempt(millis: u64, number: usize, label: &str) -> R<keyboard::EscapeOutcome> {
    struct StopHost<'a> {
        runtime: &'a tokio::runtime::Runtime,
        host: Option<Host>,
    }
    impl Drop for StopHost<'_> {
        fn drop(&mut self) {
            if let Some(host) = self.host.take() {
                let stopped = self.runtime.block_on(host.shutdown());
                assert!(stopped || std::thread::panicking(), "picker host shutdown");
            }
        }
    }
    let runtime = runtime()?;
    let world = world::World::named("m4t07-s1-fix1-picker")?;
    let host = fixture(
        &runtime,
        &world,
        false,
        Arc::new(RecordingAgent::default()),
        None,
    )?;
    let _stop_host = StopHost {
        runtime: &runtime,
        host: Some(host),
    };
    let commands = world.rows("SELECT command_id,kind FROM commands ORDER BY rowid")?;
    let mut c = super::keyboard::Client::open(&world, "R", label)?;
    c.send("@claude 先写测试\r".as_bytes())?;
    let deadline = std::time::Instant::now() + WAIT;
    while !c.screen()?.contains("选择目标职位") {
        assert!(std::time::Instant::now() < deadline, "picker did not open");
        std::thread::yield_now();
    }
    c.escape_enter(millis, number, Duration::ZERO, |c| {
        check_picker_recovery(c, &world, commands)
    })
}

fn check_picker_recovery(
    c: &mut keyboard::Client,
    world: &world::World,
    commands: Vec<serde_json::Value>,
) -> R {
    let screen = c.screen()?;
    assert!(screen.contains("已返回编辑，未发送"), "{screen}");
    assert!(!screen.contains("选择目标职位"), "{screen}");
    assert!(
        !screen.contains("提交中"),
        "closed target picker left its submission pending: {screen}"
    );
    assert_eq!(c.draft()?, "@claude 先写测试");
    c.no_bound_commands()?;
    assert_eq!(
        world.rows("SELECT command_id,kind FROM commands ORDER BY rowid")?,
        commands
    );
    // Repeated Enter is still disarmed; a confirmed edit can open a new picker.
    c.send(b"\r\r")?;
    c.no_bound_commands()?;
    c.send(b"!\r")?;
    let deadline = std::time::Instant::now() + WAIT;
    while !c.screen()?.contains("选择目标职位") {
        assert!(
            std::time::Instant::now() < deadline,
            "edited draft cannot reopen picker"
        );
        std::thread::yield_now();
    }
    c.send(b"\x1b[B")?;
    assert!(c.screen()?.contains("> developer"));
    c.send(b"\r")?;
    world.wait(
        "SELECT count(*) FROM commands WHERE kind='SendInput'",
        "1",
        WAIT,
    )?;
    c.bound_count(1)?;
    let inputs = world
        .rows("SELECT target_role,json_extract(payload_json,'$.text') AS text FROM input_queue")?;
    assert_eq!(
        inputs,
        vec![json!({"target_role":"developer","text":"先写测试!"})]
    );
    let after = world.rows("SELECT command_id,kind FROM commands ORDER BY rowid")?;
    assert_eq!(&after[..commands.len()], commands.as_slice());
    assert_eq!(after.len(), commands.len() + 1);
    assert_eq!(after.last().ok_or("command")?["kind"], "SendInput");
    Ok(())
}

#[test]
fn fix1_target_picker_alt_enter_single_write_recovers() -> R {
    fix1_target_picker_alt_enter(0)
}

#[test]
fn fix1_target_picker_esc_enter_within_30ms_recovers() -> R {
    // Two writes 20 ms apart while STOP is acknowledged: both are read in the decoder's
    // 30 ms Esc window. Client::escape_enter also asserts the actual Enter+ALT event.
    fix1_target_picker_alt_enter(20)
}

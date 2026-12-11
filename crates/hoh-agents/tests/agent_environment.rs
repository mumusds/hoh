//! DC-S2E-ENV T1: actual scripted child environments at every agent adapter entry point.
//! These are mock diagnostic checks; no installed CLI or model is called.
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
mod common;

use common::{R, World};
use hoh_agents::adapter::GateCommand;
use hoh_agents::{claude, codex, pi, probe};
use hoh_core::persistence::CancelLatch;
use hoh_core::spawn::{Helper, HelperStderr, Spawner, WaitOnly};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

const KEEP: &str = "HOH_AGENT_TEST_CONFIG";
const INHERITED: &[&str] = &[
    "HOH_PROJECT_ROOT",
    "HOH_DEBUG_S2E",
    "HOH_RUN_CHECK",
    "HOH_ASK",
    "HOH_ATTEMPT_ID",
    "HOH_LIVE_PROFILE",
    "HOH_LIVE_OUT",
    "HOH_AGENT_SNAPSHOT",
    "HOH_AGENT_SNAPSHOT_ROOT",
    "HOH_EVIDENCE_DIR",
];

// Change only the child test process's environment; parallel Rust tests never mutate global environ.
fn child(name: &str) -> R<bool> {
    if std::env::var("S2E_ENV_CHILD").as_deref() == Ok(name) {
        return Ok(true);
    }
    let home = tempfile::Builder::new().prefix("s2e-env-home-").tempdir()?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home.path())
        .env("TMPDIR", std::env::temp_dir())
        .env("S2E_ENV_CHILD", name)
        .env(KEEP, "scripted")
        .env("S2E_REMOVE", "inherited");
    for key in INHERITED {
        cmd.env(key, "inherited");
    }
    let out = cmd.output()?;
    // The fixture and assertions print names only, including on failure.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("1 passed"), "child test did not run");
    Ok(false)
}

fn fake(dir: &Path) -> R<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("scripted-agent");
    std::fs::write(
        &path,
        r#"#!/usr/bin/python3
import json, os
print(json.dumps({'names': sorted(k for k in os.environ if k.startswith('HOH_')),
                  'attempt_current': os.environ.get('HOH_ATTEMPT_ID') == 'current-attempt',
                  'helpers_current': all(os.environ.get(k) == 'current-helper' for k in ('HOH_RUN_CHECK', 'HOH_ASK')),
                  'removed': 'S2E_REMOVE' not in os.environ}))
"#,
    )?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

#[derive(Debug)]
struct EnvironmentProbe {
    gate: bool,
    helpers: bool,
    calls: AtomicUsize,
    codex_app: Option<bool>,
}
impl EnvironmentProbe {
    fn new(gate: bool, helpers: bool) -> Arc<Self> {
        Arc::new(Self {
            gate,
            helpers,
            calls: AtomicUsize::new(0),
            codex_app: None,
        })
    }
}
impl Spawner for EnvironmentProbe {
    fn helper(&self, command: &mut Command, _: HelperStderr) -> std::io::Result<Helper> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(app) = self.codex_app {
            assert!(
                command.get_args().next()
                    == Some(std::ffi::OsStr::new(if app {
                        "app-server"
                    } else {
                        "exec"
                    })),
                "Codex test must reach the requested transport"
            );
        }
        // This command is the private fake above (or that same fake acting as a gate).
        // Execute the exact environment the adapter handed to its spawner.
        let out = command.output()?;
        assert!(
            out.status.success(),
            "environment fake exited unsuccessfully"
        );
        let observed: Value = serde_json::from_slice(&out.stdout).map_err(std::io::Error::other)?;
        let names: Vec<&str> = observed["names"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("fake omitted names"))?
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| std::io::Error::other("fake name is not text"))
            })
            .collect::<Result<_, _>>()?;
        assert!(
            names.contains(&KEEP),
            "HOH_AGENT_TEST_CONFIG was not preserved"
        );
        for name in ["HOH_PROJECT_ROOT", "HOH_DEBUG_S2E"] {
            assert!(!names.contains(&name), "{name} reached the fake agent");
        }
        for name in &names {
            let allowed = *name == KEEP
                || self.gate
                    && (*name == "HOH_ATTEMPT_ID"
                        || self.helpers && ["HOH_RUN_CHECK", "HOH_ASK"].contains(name));
            assert!(allowed, "{name} reached the fake agent");
        }
        if self.gate {
            assert!(
                observed["attempt_current"] == true,
                "HOH_ATTEMPT_ID must be set after removals"
            );
            assert!(
                observed["removed"] == true,
                "GateCommand.env_remove did not remove S2E_REMOVE"
            );
            assert!(
                command
                    .get_envs()
                    .any(|(key, value)| key == "HOH_DEBUG_S2E_REQUESTED_REMOVE" && value.is_none()),
                "GateCommand.env_remove was not applied for HOH_DEBUG_S2E_REQUESTED_REMOVE"
            );
            if self.helpers {
                assert!(
                    observed["helpers_current"] == true,
                    "verification helpers must be set after removals"
                );
            }
        }
        Err(std::io::Error::other(
            "S2E names observed; intentional spawn refusal",
        ))
    }
    fn host(&self, _: &mut Command) -> std::io::Result<WaitOnly> {
        Err(std::io::Error::other(
            "environment probe cannot start a host",
        ))
    }
}

fn fixtures(name: &str) -> R<String> {
    Ok(std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/protocol")
            .join(name),
    )?)
}
fn claude_turn(dir: &Path, spawner: Arc<dyn Spawner>) -> R<claude::Turn> {
    Ok(claude::Turn {
        launch: claude::Launch {
            program: fake(dir)?,
            help: fixtures("claude/2.1.333/help.txt")?,
            cwd: dir.to_owned(),
            profile: hoh_agents::Profile::Plain,
            partial: false,
            resume: None,
            model: None,
            root: false,
            capabilities: Default::default(),
        },
        prompt: Vec::new(),
        logs: dir.join("claude-logs"),
        escalation: claude::Turn::default_escalation(),
        deadline: Some(Duration::from_secs(5)),
        observe: None,
        public: None,
        spawner,
    })
}
fn pi_turn(dir: &Path, spawner: Arc<dyn Spawner>) -> R<pi::Turn> {
    Ok(pi::Turn {
        launch: pi::Launch {
            program: fake(dir)?,
            help: fixtures("pi/1.8.0/help.txt")?,
            cwd: dir.to_owned(),
            profile: hoh_agents::Profile::Plain,
            session_dir: dir.join("pi-sessions"),
            session_id: "scripted".into(),
            skills: Vec::new(),
            resume: false,
            provider: None,
            model: None,
            settled_event: true,
            capabilities: Default::default(),
        },
        prompt: String::new(),
        input_id: None,
        logs: dir.join("pi-logs"),
        escalation: pi::Turn::default_escalation(),
        deadline: Some(Duration::from_secs(5)),
        clock: Arc::new(hoh_agents::clock::SystemClock),
        events: None,
        observe: None,
        public: None,
        spawner,
    })
}
fn codex_turn(dir: &Path, spawner: Arc<dyn Spawner>, app: bool) -> R<codex::Turn> {
    Ok(codex::Turn {
        launch: codex::Launch {
            program: fake(dir)?,
            app_server_help: if app {
                Some(fixtures("codex/0.174.0/help-app-server.txt")?)
            } else {
                None
            },
            exec_help: fixtures("codex/0.174.0/help-exec.txt")?,
            exec_resume_help: None,
            cwd: dir.to_owned(),
            profile: hoh_agents::Profile::Plain,
            resume: None,
            model: None,
            known: codex::APP_SERVER_NOTIFICATIONS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            requests: codex::APP_SERVER_REQUESTS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            client_notifications: codex::APP_SERVER_CLIENT_NOTIFICATIONS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            capabilities: Default::default(),
        },
        prompt: String::new(),
        logs: dir.join("codex-logs"),
        escalation: codex::Turn::default_escalation(),
        handshake_timeout: Duration::from_secs(2),
        deadline: Some(Duration::from_secs(5)),
        observe: None,
        public: None,
        spawner,
    })
}

#[tokio::test]
async fn claude_run_strips_inherited_hoh() -> R {
    if !child("claude_run_strips_inherited_hoh")? {
        return Ok(());
    }
    let world = World::new()?;
    let observer = EnvironmentProbe::new(false, false);
    let turn = claude_turn(world.dir.path(), observer.clone())?;
    let attempt = world
        .attempt_in("claude", "env", "session", "scripted")
        .await?;
    let error = claude::run(&world.store, &attempt, &turn, &CancelLatch::new())
        .await
        .err()
        .ok_or("fake must refuse")?;
    assert!(
        error.to_string().contains("S2E names observed"),
        "fake observation must finish before refusal"
    );
    assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    Ok(())
}
#[tokio::test]
async fn pi_run_strips_inherited_hoh() -> R {
    if !child("pi_run_strips_inherited_hoh")? {
        return Ok(());
    }
    let world = World::new()?;
    let observer = EnvironmentProbe::new(false, false);
    let turn = pi_turn(world.dir.path(), observer.clone())?;
    let attempt = world.attempt_in("pi", "env", "session", "scripted").await?;
    let error = pi::run(&world.store, &attempt, &turn, &CancelLatch::new())
        .await
        .err()
        .ok_or("fake must refuse")?;
    assert!(
        error.to_string().contains("S2E names observed"),
        "fake observation must finish before refusal"
    );
    assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    Ok(())
}
async fn codex_run(app: bool) -> R {
    let world = World::new()?;
    let observer = Arc::new(EnvironmentProbe {
        gate: false,
        helpers: false,
        calls: AtomicUsize::new(0),
        codex_app: Some(app),
    });
    let turn = codex_turn(world.dir.path(), observer.clone(), app)?;
    let attempt = world
        .attempt_in("codex", "env", "session", "scripted")
        .await?;
    let (_tx, rx) = tokio::sync::mpsc::channel(1);
    let error = codex::run(&world.store, &attempt, &turn, &CancelLatch::new(), rx)
        .await
        .err()
        .ok_or("fake must refuse")?;
    assert!(
        error.to_string().contains("S2E names observed"),
        "fake observation must finish before refusal"
    );
    assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    Ok(())
}
#[tokio::test]
async fn codex_exec_run_strips_inherited_hoh() -> R {
    if !child("codex_exec_run_strips_inherited_hoh")? {
        return Ok(());
    }
    codex_run(false).await
}
#[tokio::test]
async fn codex_app_server_run_strips_inherited_hoh() -> R {
    if !child("codex_app_server_run_strips_inherited_hoh")? {
        return Ok(());
    }
    codex_run(true).await
}

fn gate(dir: &Path, helpers: bool) -> R<GateCommand> {
    let mut env = vec![("HOH_ATTEMPT_ID".into(), "current-attempt".into())];
    if helpers {
        for name in ["HOH_RUN_CHECK", "HOH_ASK"] {
            env.push((name.into(), "current-helper".into()));
        }
    }
    Ok(GateCommand {
        program: fake(dir)?,
        args: Vec::new(),
        env_remove: [
            "S2E_REMOVE",
            "HOH_DEBUG_S2E_REQUESTED_REMOVE",
            "HOH_ATTEMPT_ID",
            "HOH_RUN_CHECK",
            "HOH_ASK",
        ]
        .map(Into::into)
        .to_vec(),
        env,
        expect: None,
        status: None,
    })
}
#[tokio::test]
async fn claude_start_strips_inherited_hoh_and_applies_gate_environment_in_order() -> R {
    if !child("claude_start_strips_inherited_hoh_and_applies_gate_environment_in_order")? {
        return Ok(());
    }
    let world = World::new()?;
    let attempt = world
        .attempt_in("claude", "env", "session", "scripted")
        .await?;
    for helpers in [false, true] {
        let observer = EnvironmentProbe::new(true, helpers);
        let turn = claude_turn(world.dir.path(), observer.clone())?;
        let refused = claude::start(&attempt, &turn, &gate(world.dir.path(), helpers)?)
            .err()
            .ok_or("fake must refuse")?;
        assert_eq!(refused.code, "SPAWN");
        assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    }
    Ok(())
}
#[tokio::test]
async fn pi_start_strips_inherited_hoh_and_applies_gate_environment_in_order() -> R {
    if !child("pi_start_strips_inherited_hoh_and_applies_gate_environment_in_order")? {
        return Ok(());
    }
    let world = World::new()?;
    let attempt = world.attempt_in("pi", "env", "session", "scripted").await?;
    for helpers in [false, true] {
        let observer = EnvironmentProbe::new(true, helpers);
        let turn = pi_turn(world.dir.path(), observer.clone())?;
        let refused = pi::start(&attempt, &turn, &gate(world.dir.path(), helpers)?)
            .err()
            .ok_or("fake must refuse")?;
        assert_eq!(refused.code, "SPAWN");
        assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    }
    Ok(())
}
#[test]
fn probe_capture_strips_inherited_hoh() -> R {
    if !child("probe_capture_strips_inherited_hoh")? {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("s2e-probe-").tempdir()?;
    let observer = EnvironmentProbe::new(false, false);
    let env = probe::ProbeEnv {
        path: "/usr/bin:/bin".into(),
        fixture_root: None,
        timeout: Duration::from_secs(5),
        log: None,
        deadline: None,
        cancel: None,
        spawner: observer.clone(),
    };
    let result = probe::run_status(
        &fake(dir.path())?,
        &["--version"],
        &env,
        hoh_agents::process::InheritedHoh::AgentKeepOnly(hoh_agents::process::AGENT_HOH_KEEP),
    );
    assert!(result.is_err(), "fake must refuse");
    assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    Ok(())
}

// S2E-R-200: both host transports must select the agent inheritance policy at codex::start.
#[tokio::test]
async fn codex_start_strips_inherited_hoh_and_applies_gate_environment_in_order() -> R {
    if !child("codex_start_strips_inherited_hoh_and_applies_gate_environment_in_order")? {
        return Ok(());
    }
    let world = World::new()?;
    let attempt = world
        .attempt_in("codex", "env", "session", "scripted")
        .await?;
    for app in [false, true] {
        for helpers in [false, true] {
            let observer = EnvironmentProbe::new(true, helpers);
            let turn = codex_turn(world.dir.path(), observer.clone(), app)?;
            assert_eq!(
                codex::transport(&turn),
                if app {
                    hoh_agents::compat::Transport::AppServer
                } else {
                    hoh_agents::compat::Transport::Exec
                }
            );
            let refused = codex::start(&attempt, &turn, &gate(world.dir.path(), helpers)?)
                .err()
                .ok_or("fake must refuse")?;
            assert_eq!(refused.code, "SPAWN");
            assert!(
                refused.detail.contains("S2E names observed"),
                "fake observation must finish before refusal"
            );
            assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
        }
    }
    Ok(())
}

// S2E-R-200: the sandbox probe has its own logged/capture call, separate from run_status.
#[test]
fn codex_sandbox_check_strips_inherited_hoh() -> R {
    if !child("codex_sandbox_check_strips_inherited_hoh")? {
        return Ok(());
    }
    let dir = tempfile::Builder::new()
        .prefix("s2e-sandbox-env-")
        .tempdir()?;
    let observer = EnvironmentProbe::new(false, false);
    let env = probe::ProbeEnv {
        path: "/usr/bin:/bin".into(),
        fixture_root: None,
        timeout: Duration::from_secs(5),
        log: None,
        deadline: None,
        cancel: None,
        spawner: observer.clone(),
    };
    let result = probe::codex_sandbox_check(&fake(dir.path())?, &env);
    assert!(
        matches!(result, probe::SandboxCheck::Unknown(ref detail) if detail.contains("S2E names observed")),
        "fake observation must finish before refusal"
    );
    assert_eq!(observer.calls.load(Ordering::SeqCst), 1);
    Ok(())
}

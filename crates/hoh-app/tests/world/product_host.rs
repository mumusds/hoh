//! The product's host (`hoh __host`, through `main`: a subreaper that reaps what it adopts, DC-FLAKE35) of a world's
//! project, run as a short-lived service of the user's systemd manager (`systemd-run --user`, no `--scope`): its
//! ancestors are the user's manager and init, not this test process. Its unit's name is this test's own
//! (`hoh-test-<pid>-<n>`); it is stopped (`systemctl --user stop` of that unit) when dropped, whatever the test did, and
//! ends by itself after [`UNIT_LIVES_AT_MOST`] seconds when the test is killed before that.
//! Without a user manager the test fails, it is not skipped.

use super::{R, World};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static UNITS: AtomicUsize = AtomicUsize::new(0);

/// How long a test's user service lives at most, in seconds (`RuntimeMaxSec`), well past any test's own waits: a test
/// killed before it drops its service (an outer timeout's SIGKILL) leaves none running past it (DCF35I-101).
pub const UNIT_LIVES_AT_MOST: u32 = 900;

/// Wait for a member's original parent to exit and the product host to adopt it. Publishing the member's pid can
/// precede that exit (FLAKE-19); the observed parent, not the pid file, establishes the premise.
pub fn wait_for_adoption(pid: u32, host_pid: u32, timeout: Duration) -> R {
    let end = Instant::now() + timeout;
    loop {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let parent: u32 = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .ok_or("no parent")?
            .parse()?;
        let observed_at = Instant::now();
        if parent == host_pid && observed_at <= end {
            return Ok(());
        }
        if observed_at >= end {
            return Err(format!(
                "premise: member {pid} was not observed adopted by product host {host_pid} within {timeout:?}; \
                 observed ppid {parent}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(20).min(end - observed_at));
    }
}

/// A running product host.
pub struct ProductHost {
    pub unit: String,
    /// `systemd-run --wait`: it exits once the unit has ended, with the host's exit code.
    waiter: Option<Child>,
    pub pid: u32,
    pub start: String,
    pub port: u16,
    pub token: String,
    /// The host's `host.log` (its stderr once ready).
    pub log: PathBuf,
}

impl ProductHost {
    /// Start the product host of `world`'s project with the world's environment, and wait (60 s at most) for its
    /// `host.json`.
    pub fn start(world: &World) -> R<ProductHost> {
        ProductHost::start_with(world, &[])
    }

    /// [`ProductHost::start`] with the unit's properties `properties` (`NAME=VALUE`).
    pub fn start_with(world: &World, properties: &[&str]) -> R<ProductHost> {
        let unit = format!(
            "hoh-test-{}-{}",
            std::process::id(),
            UNITS.fetch_add(1, Ordering::SeqCst)
        );
        let info = world.project().join(".hoh/host.json");
        let _ = std::fs::remove_file(&info);
        let mut command = Command::new("systemd-run");
        command.args([
            "--user",
            "--wait",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            &format!("--unit={unit}"),
            &format!("--property=RuntimeMaxSec={UNIT_LIVES_AT_MOST}"),
        ]);
        for property in properties {
            command.arg(format!("--property={property}"));
        }
        for (name, value) in world.env() {
            let mut set = std::ffi::OsString::from(format!("--setenv={name}="));
            set.push(value);
            command.arg(set);
        }
        // Under an M4 measurement the unit carries its mark (docs/adr/ADR-042.md decision 4b): its guardian proves
        // and registers the service by it, and its cleanup ends it.
        if let Some(mark) = std::env::var_os("HOH_M4_ORIGIN") {
            let mut set = std::ffi::OsString::from("--setenv=HOH_M4_ORIGIN=");
            set.push(mark);
            command.arg(set);
        }
        command
            .arg("--")
            .arg(super::HOH)
            .arg("__host")
            .arg(world.project())
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(
                world.root().join(format!("{unit}.out")),
            )?)
            .stderr(std::fs::File::create(
                world.root().join(format!("{unit}.err")),
            )?);
        let waiter = command.spawn()?;
        let mut host = ProductHost {
            unit,
            waiter: Some(waiter),
            pid: 0,
            start: String::new(),
            port: 0,
            token: String::new(),
            log: world.project().join(".hoh/host.log"),
        };
        let end = Instant::now() + Duration::from_secs(60);
        let announced: Value = loop {
            if let Ok(text) = std::fs::read_to_string(&info)
                && let Ok(announced) = serde_json::from_str::<Value>(&text)
            {
                break announced;
            }
            if let Some(waiter) = host.waiter.as_mut()
                && let Some(status) = waiter.try_wait()?
            {
                return Err(format!(
                    "the product host's unit {} ended before it announced itself: {status}: {}",
                    host.unit,
                    std::fs::read_to_string(world.root().join(format!("{}.err", host.unit)))
                        .unwrap_or_default()
                )
                .into());
            }
            if Instant::now() > end {
                return Err("the product host never announced itself".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        host.pid = u32::try_from(announced["pid"].as_u64().ok_or("no pid")?)?;
        host.start =
            hoh_agents::identity::start_id(host.pid)?.ok_or("the product host is not running")?;
        host.port = u16::try_from(announced["port"].as_u64().ok_or("no port")?)?;
        host.token = announced["token"].as_str().ok_or("no token")?.to_owned();
        Ok(host)
    }

    /// `method` `path` (with `body`) to the host over its TCP port, from an unmarked peer: the status and the JSON body.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> R<(u16, Value)> {
        let body = body.map(Value::to_string).unwrap_or_default();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n",
            port = self.port,
            token = self.token,
        );
        if !body.is_empty() {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        request.push_str("\r\n");
        request.push_str(&body);
        let (status, answer) = super::approval::request(false, &self.port.to_string(), &request)?;
        Ok((status, serde_json::from_str(&answer)?))
    }

    /// A command of `kind` for run `run` at its current revision, accepted (202).
    pub fn command(&self, run: &str, key: &str, kind: &str, payload: Value) -> R<Value> {
        let (_, read) = self.call("GET", &format!("/v1/runs/{run}"), None)?;
        let body = serde_json::json!({"schema_version": "1.0", "command_id": format!("cmd-{key}"),
            "idempotency_key": key, "expected_revision": read["revision"], "run_id": run, "kind": kind,
            "payload": payload});
        let (status, answer) = self.call("POST", "/v1/commands", Some(&body))?;
        if status != 202 {
            return Err(format!("{kind}: {status} {answer}").into());
        }
        Ok(answer)
    }

    /// Stop it with SIGTERM to its main process (held by a pidfd, its start time checked) and wait (60 s at most) for
    /// its unit to end: the host's exit code (`None`: it did not end in time, or not by an exit code).
    pub fn terminate(&mut self) -> R<Option<i32>> {
        if hoh_agents::identity::start_id(self.pid)?.as_deref() == Some(self.start.as_str()) {
            let raw = i32::try_from(self.pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
                .ok_or("no pid")?;
            let pidfd = rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty())?;
            if hoh_agents::identity::start_id(self.pid)?.as_deref() == Some(self.start.as_str()) {
                rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::TERM)?;
            }
        }
        let Some(mut waiter) = self.waiter.take() else {
            return Ok(None);
        };
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = waiter.try_wait()? {
                return Ok(status.code());
            }
            if Instant::now() > end {
                self.waiter = Some(waiter);
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// SIGKILL to its main process alone (held by a pidfd, its start time checked), as a crash: with the unit's
    /// `KillMode=process` what it started stays. Then wait (60 s at most) for its unit to end.
    pub fn crash(&mut self) -> R {
        let raw = i32::try_from(self.pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or("no pid")?;
        let pidfd = rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty())?;
        if hoh_agents::identity::start_id(self.pid)?.as_deref() == Some(self.start.as_str()) {
            rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL)?;
        }
        if let Some(mut waiter) = self.waiter.take() {
            let end = Instant::now() + Duration::from_secs(60);
            while waiter.try_wait()?.is_none() {
                if Instant::now() > end {
                    self.waiter = Some(waiter);
                    return Err("the crashed host's unit did not end".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(())
    }

    /// What its `host.log` says.
    pub fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for ProductHost {
    fn drop(&mut self) {
        // Its own unit only: whatever is left in it ends with it.
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &self.unit])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Some(mut waiter) = self.waiter.take() {
            let _ = waiter.wait();
        }
    }
}

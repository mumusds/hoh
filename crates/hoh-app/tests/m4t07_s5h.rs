//! M4-T07 S5h: the host half of AC-015-03 (REQ-015, REQ-064; CR-028 §4 "adapter 帧预算", §5's STORAGE_LOW_SPACE):
//! the HTTP request limits of `/v1/commands`, and the delivery chain's inline/file decision on the actual encoded
//! bytes. The product host is real (its store, HTTP, delivery loop); the agents are recording fakes, so every fixture
//! here is product+fake, never live. These tests are self-tests, not acceptance.
//!
//! M4-T07 S5b: every debug function of TEST-015-03 is here, in a target the integration check runs and tui-pty and unit
//! do not: the host half above, the paste bodies of keyboard/paste.rs (the 64 MiB one only here, once per check), and
//! the blocks the client shows and exports (keyboard/blocks.rs). The release row is m4measure's paste-RSS sub-case.
#![allow(dead_code)] // each step uses a part of the helpers
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
mod keyboard;
mod pty;
mod world;

use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use keyboard::evidence::{self, assert, assert_eq};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;
/// AC-015-03's numbers (CR-028 §4), written out here and not taken from the product: the largest inline text, the
/// largest frame of one, the largest reference, and the reader's frame limit.
const INLINE_BYTES: usize = 262_144;
const INLINE_FRAME_BYTES: usize = 786_432;
const REFERENCE_BYTES: usize = 16_384;
const FRAME_BYTES: usize = 1_048_576;
/// How long a state is waited for (the host polls every 200 ms; the fake executor answers at once).
const WAIT: Duration = Duration::from_secs(30);

fn runtime() -> R<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?)
}

fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

fn db(project: &Path) -> PathBuf {
    project.join(".hoh/state.db")
}

fn python(db: &Path, script: &str, input: &str) -> R<String> {
    use std::io::Write as _;
    let mut child = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(db)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(format!(
            "python3 {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn query(db: &Path, sql: &str) -> R<String> {
    python(
        db,
        "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print('' if r is None or r[0] is None else r[0])",
        sql,
    )
}

/// Seed `sql` (with `:p` the host's project id) into the project's database.
fn seed(project: &Path, sql: &str) -> R {
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); \
                  p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
                  c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()";
    python(&db(project), script, sql).map(drop)
}

async fn start_when_free(config: HostConfig) -> Result<Host, hoh_app::host::StartError> {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match Host::start(config.clone()).await {
            Err(e) if e.exit_code == 69 && std::time::Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

/// A test's in-process host under the DC-ATTACH-HOST owner pattern: the stop is registered when the host starts
/// (in [`Owner::start`]) and runs in `Drop` on every path (return, `Err`, panic), before the world's directory is
/// removed: the world is bound before its owner, so it is dropped after it. Without it, a failing test left its host
/// ticking on a store whose directory the world's `Drop` had removed (`hoh host: the runner: storage error: unable
/// to open database file`, the S5h green-3 log). An explicit early stop is [`Owner::stop`], the same stop.
struct Owner<'a> {
    runtime: &'a tokio::runtime::Runtime,
    host: Option<Host>,
}

impl<'a> Owner<'a> {
    fn start(runtime: &'a tokio::runtime::Runtime, config: HostConfig) -> R<Self> {
        let host = runtime.block_on(start_when_free(config))?;
        evidence::secret(&host.token);
        evidence::action("an in-process host starts on the project");
        Ok(Self {
            runtime,
            host: Some(host),
        })
    }

    fn host(&self) -> &Host {
        match self.host.as_ref() {
            Some(host) => host,
            None => panic!("the host was stopped"),
        }
    }

    /// Stops the host now (idempotent); `Drop` runs the same stop.
    fn stop(&mut self) -> bool {
        self.host
            .take()
            .is_some_and(|host| self.runtime.block_on(host.shutdown()))
    }
}

impl Drop for Owner<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `POST /v1/commands` with `body` over a raw socket, as [`world::exchange`], but one that survives the server
/// answering 400 and closing before the whole body is written (an over-limit request): the response is read even
/// when the write fails.
async fn post_raw(host: &Host, body: String) -> R<(u16, Value)> {
    let port = host.port;
    let token = host.token.clone();
    let sent = body.len();
    let head = format!(
        "POST /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut request = head.into_bytes();
    request.extend_from_slice(body.as_bytes());
    let raw = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        use std::io::{Read as _, Write as _};
        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|e| e.to_string())?;
        // Written in pieces so a server that stops reading is noticed before the whole body is sent.
        let mut written = 0;
        while written < request.len() {
            let end = (written + 64 * KIB).min(request.len());
            match stream.write_all(&request[written..end]) {
                Ok(()) => written = end,
                // The server refused the body and closed: its response is what matters.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::BrokenPipe
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw);
        Ok(raw)
    })
    .await??;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (_, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("no response head: {text:?}"))?;
    let status: u16 = text.split(' ').nth(1).ok_or("no status")?.parse()?;
    let answer = serde_json::from_str(body)?;
    evidence::http(format!("POST /v1/commands, {sent} bytes"), status, &answer);
    Ok((status, answer))
}

/// [`world::exchange`], kept in the open case's record.
async fn asked(host: &Host, method: &str, path: &str, body: Option<&Value>) -> R<(u16, Value)> {
    let (status, answer) = world::exchange(host, method, path, body).await?;
    let what = body.map_or(String::new(), |b| {
        format!(" {} {}", b["kind"], b["command_id"])
    });
    evidence::http(format!("{method} {path}{what}"), status, &answer);
    Ok((status, answer))
}

/// A world with run R RUNNING (the Commander bound to a claude session), its first host stopped: a test starts its
/// own host on it. Sync: each await is driven by its own `block_on`.
fn seeded_world(runtime: &tokio::runtime::Runtime, name: &str) -> R<world::World> {
    evidence::input(format!(
        "project {name}: run R RUNNING, a claude CTO and developer, no task"
    ));
    let world = world::World::named(name)?;
    world.configure(&[("cto", "claude"), ("developer", "claude")], "")?;
    let initial = runtime.block_on(world.start_plain_host(None))?;
    runtime.block_on(initial.shutdown());
    let p = world.query("SELECT project_id FROM projects")?;
    world.exec(&format!(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', '{p}', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
           ('R', '{p}', 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at)
           VALUES ('R', 'cto', 'claude', 1, 1, '2026-11-22T00:00:00Z');"
    ))?;
    Ok(world)
}

fn config(world: &world::World) -> HostConfig {
    let mut config = HostConfig::new(&world.project());
    config.port = 0;
    config.store.wal_probe = Some(world::probe());
    config
}

/// The number of command and event rows: what a refused request must not change.
fn counts(world: &world::World) -> R<(String, String)> {
    let commands = world.query("SELECT count(*) FROM commands")?;
    let events = world.query("SELECT count(*) FROM events")?;
    let row = json!({"commands": commands, "events": events});
    evidence::rows(
        "SELECT count(*) FROM commands, SELECT count(*) FROM events",
        &[row],
    );
    Ok((commands, events))
}

/// `command`'s JSON with `pad` spaces inserted before its closing brace (JSON whitespace the decoder accepts, and
/// raw bytes the route's limit counts).
fn padded(command: &Value, pad: usize) -> String {
    let mut text = command.to_string();
    assert!(text.ends_with('}'), "{text}");
    text.pop();
    text.push_str(&" ".repeat(pad));
    text.push('}');
    text
}

/// The whole error body of a request refused for its size (CR-028 §4: the 400 of a body that could not be read).
fn too_large(message: &str) -> Value {
    json!({"code": "BAD_REQUEST", "message": message, "retryable": false, "current_revision": null})
}

/// The route's own refusal: over 8 MiB, whatever the command.
const NOT_READ: &str = "the request body could not be read (too large or broken)";
/// Any other command over 2 MiB, once its kind is known.
const KIND_TOO_LARGE: &str = "the request body is too large (this command kind: at most 2097152 bytes): the input was not accepted";

#[test]
fn test_015_03_an_8_mib_send_input_is_read_to_its_limit_and_one_byte_more_is_400() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "an_8_mib_send_input_is_read_to_its_limit_and_one_byte_more_is_400",
        "product",
    );
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5h-http-8mib")?;
    let mut host = Owner::start(&runtime, config(&world))?;
    let before = counts(&world)?;
    // A SendInput whose text is exactly the decoded limit (1 MiB), its JSON padded with whitespace to 8 MiB + 1
    // bytes: over the route's limit.
    let legal = json!({
        "schema_version": "1.0", "command_id": "c-8mib", "idempotency_key": "k-8mib", "run_id": "R",
        "expected_revision": 1, "kind": "SendInput",
        "payload": {"text": "a".repeat(MIB), "target_role": null, "input_kind": "REPLY"}
    });
    let over = {
        let base = legal.to_string();
        let pad = 8 * MIB + 1 - base.len();
        assert!(pad > 0, "the legal body is under the limit: {}", base.len());
        padded(&legal, pad)
    };
    assert_eq!(over.len(), 8 * MIB + 1);
    let (status, body) = runtime.block_on(post_raw(host.host(), over))?;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body, too_large(NOT_READ));
    assert_eq!(
        counts(&world)?,
        before,
        "nothing may be written for a refused request"
    );
    // Exactly at the route's limit is read to its end: its text is exactly the decoded limit (1 MiB), so it is
    // accepted (a second acceptance of the same key replays the same 202).
    let at = {
        let base = legal.to_string();
        let pad = 8 * MIB - base.len();
        padded(&legal, pad)
    };
    assert_eq!(at.len(), 8 * MIB);
    let (status, body) = runtime.block_on(post_raw(host.host(), at))?;
    assert_eq!(status, 202, "{body}");
    // One byte over the decoded limit: 400, nothing written.
    let mut one_more = legal.clone();
    one_more["command_id"] = json!("c-8mib-2");
    one_more["idempotency_key"] = json!("k-8mib-2");
    one_more["payload"]["text"] = json!("a".repeat(MIB + 1));
    let after_one = world.query("SELECT count(*) FROM commands")?;
    let (status, body) = runtime.block_on(post_raw(host.host(), one_more.to_string()))?;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        body,
        too_large(
            "the request body is too large (a SendInput text: at most 1048576 bytes): the input was not accepted"
        )
    );
    assert_eq!(
        world.query("SELECT count(*) FROM commands")?,
        after_one,
        "a 1 MiB + 1 B text writes no command"
    );
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE input_id LIKE 'c-8mib-2%'")?,
        "0",
        "nor an input"
    );
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

#[test]
fn test_015_03_a_non_send_input_command_padded_with_json_whitespace_to_3_mib_is_400_before_any_write()
-> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "a_non_send_input_command_padded_with_json_whitespace_to_3_mib_is_400_before_any_write",
        "product",
    );
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5h-http-3mib")?;
    let mut host = Owner::start(&runtime, config(&world))?;
    let before = counts(&world)?;
    let pause = json!({
        "schema_version": "1.0", "command_id": "c-pause-3mib", "idempotency_key": "k-pause-3mib", "run_id": "R",
        "expected_revision": 1, "kind": "PauseRun", "payload": {"reason": "padded"}
    });
    let body = {
        let base = pause.to_string();
        padded(&pause, 3 * MIB - base.len())
    };
    assert_eq!(body.len(), 3 * MIB);
    let (status, refused) = runtime.block_on(post_raw(host.host(), body))?;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(refused, too_large(KIND_TOO_LARGE));
    assert_eq!(
        counts(&world)?,
        before,
        "no command or event row for a 3 MiB non-SendInput body"
    );
    let state = world.query("SELECT state FROM runs WHERE run_id='R'")?;
    assert_eq!(state, "RUNNING", "the run was not paused");
    // A non-SendInput body at exactly the 2 MiB limit is accepted (PauseRun applies).
    let pause = json!({
        "schema_version": "1.0", "command_id": "c-pause-2mib", "idempotency_key": "k-pause-2mib", "run_id": "R",
        "expected_revision": 1, "kind": "PauseRun", "payload": {"reason": "padded"}
    });
    let body = {
        let base = pause.to_string();
        padded(&pause, 2 * MIB - base.len())
    };
    assert_eq!(body.len(), 2 * MIB);
    let (status, accepted) = runtime.block_on(post_raw(host.host(), body))?;
    assert_eq!(status, 202, "{accepted}");
    // A SendInput with a legal text (well under 1 MiB) padded to 3 MiB is accepted: the 8 MiB route limit reads it
    // and its decoded body is within the decoded limit (at the revision the accepted pause left).
    let send = json!({
        "schema_version": "1.0", "command_id": "c-send-3mib", "idempotency_key": "k-send-3mib", "run_id": "R",
        "expected_revision": 3, "kind": "SendInput",
        "payload": {"text": "hello", "target_role": null, "input_kind": "REPLY"}
    });
    let body = {
        let base = send.to_string();
        padded(&send, 3 * MIB - base.len())
    };
    assert_eq!(body.len(), 3 * MIB);
    let (status, accepted) = runtime.block_on(post_raw(host.host(), body))?;
    assert_eq!(status, 202, "{accepted}");
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

// ---------------------------------------------------------------------------------------------
// The delivery chain: the inline/file decision on the actual encoded bytes, the file in the attempt's readable
// root, low space before the file, an unreadable file, and the idempotency of a replayed input (AC-015-03).

use hoh_app::host::{Executor, RunnerConfig, Started};
use hoh_core::persistence::FaultHooks;
use std::sync::{Arc, Mutex};

/// The product host's executor, replaced by a recording fake: an attempt is a `sh` held on its stdin until the test
/// ends (so a steer finds it RUNNING), every steer's text is recorded as received, and every start records the inputs
/// its prompt was to carry (product+fake, never live). The child's stdin stays open in `releases` after the start gate
/// opened it: dropped there, `sh`'s `read -r done` sees EOF at once, the attempt ends and later inputs take the
/// prompt path of a new attempt instead of being steered (the S5h green-3 log: 1 of 2 and 0 of 2 steers).
#[derive(Debug, Default)]
struct RecordingAgent {
    steers: Mutex<Vec<(String, String)>>,
    /// Each start's `(attempt_id, the inputs its prompt carries)`.
    prompts: Mutex<Vec<(String, Vec<Value>)>>,
    leaders: Mutex<Vec<(u32, String)>>,
    releases: Arc<Mutex<Vec<std::process::ChildStdin>>>,
    /// Set when the test is over: a start after it is refused, so no fake outlives the test.
    halted: std::sync::atomic::AtomicBool,
    /// When set, a start is refused as the product's packer refuses a prompt over its run's context budget
    /// (CONTEXT_BUDGET_TOO_SMALL, Decision; product.rs, docs/adr/ADR-026.md decision 9) when the estimated tokens of
    /// the lines its inputs are carried in ([`hoh_app::host::input_prompt_line`], the packer's own rendering) exceed
    /// it. This fake packs nothing else, so the inputs' lines are the whole of what it measures.
    budget: Option<u64>,
    /// Each start refused on that budget: `(attempt_id, the estimated tokens of its inputs' lines)`.
    over_budget: Mutex<Vec<(String, u64)>>,
}

impl Executor for RecordingAgent {
    fn deliver(
        &self,
        _work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (answer, ack) = tokio::sync::oneshot::channel();
        let _ = answer.send(Ok(()));
        ack
    }
    fn start(&self, work: &hoh_app::host::Work) -> Result<Started, hoh_app::host::Refusal> {
        use std::io::Write as _;
        use std::os::unix::process::CommandExt as _;
        if self.halted.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the test is over: no new fake attempt".to_owned().into());
        }
        if let Some(budget) = self.budget {
            let required: u64 = work
                .assignment
                .inputs
                .iter()
                .map(|input| hoh_core::context::estimate(&hoh_app::host::input_prompt_line(input)))
                .sum();
            if required > budget {
                self.over_budget
                    .lock()
                    .map_err(|e| e.to_string())?
                    .push((work.attempt_id.clone(), required));
                return Err(hoh_app::host::Refusal {
                    reason: "CONTEXT_BUDGET_TOO_SMALL".to_owned(),
                    class: hoh_core::retry::FailureClass::Decision,
                    detail: Some(format!(
                        "the inputs' lines need {required} estimated tokens, the budget is {budget}"
                    )),
                    details: Some(
                        json!({"required": required, "available": budget, "estimated": true}),
                    ),
                });
            }
        }
        self.prompts
            .lock()
            .map_err(|e| e.to_string())?
            .push((work.attempt_id.clone(), work.assignment.inputs.clone()));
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
                group_gone: true,
                class: hoh_core::retry::FailureClass::Decision,
                observed: Default::default(),
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(Started {
            pid,
            gate: hoh_app::host::Gate::new(move || {
                stdin.write_all(b"go\n").map_err(|e| e.to_string())?;
                // Kept open: the attempt ends only when the test ends it.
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
        let receipt = match (self.steers.lock(), input.payload["text"].as_str()) {
            (Ok(mut steers), Some(text)) => {
                steers.push((work.attempt_id.clone(), text.into()));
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

impl RecordingAgent {
    fn steers(&self) -> Vec<(String, String)> {
        self.steers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Each start's `(attempt_id, the inputs its prompt carries)`, in order.
    fn prompts(&self) -> Vec<(String, Vec<Value>)> {
        self.prompts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The inputs the prompt of attempt `attempt_id` carried.
    fn prompt_of(&self, attempt_id: &str) -> Option<Vec<Value>> {
        self.prompts()
            .into_iter()
            .find(|(id, _)| id == attempt_id)
            .map(|(_, inputs)| inputs)
    }
}

/// Kills the fake attempts' leaders at the end (by their recorded pid and start time), after refusing any further
/// start, so the host's shutdown cannot spawn a fake nobody kills.
struct Cleanup(Arc<RecordingAgent>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        self.0
            .halted
            .store(true, std::sync::atomic::Ordering::SeqCst);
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
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
        }
    }
}

/// The store's fault seam in these tests: the low-space seam of M4-T03's tests (fault injection), `available_bytes`
/// as the store's object preflight sees it; and the gate on the runner's writes ([`EndGate`]).
#[derive(Debug)]
struct SpaceFault {
    available: std::sync::atomic::AtomicU64,
    end: EndGate,
}

impl SpaceFault {
    fn new(available: Option<u64>) -> Arc<Self> {
        Arc::new(Self {
            available: std::sync::atomic::AtomicU64::new(available.unwrap_or(u64::MAX)),
            end: EndGate::default(),
        })
    }
    fn set_available(&self, bytes: Option<u64>) {
        self.available.store(
            bytes.unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::SeqCst,
        );
    }
}

impl FaultHooks for SpaceFault {
    fn public_available_bytes(&self) -> Option<u64> {
        let v = self.available.load(std::sync::atomic::Ordering::SeqCst);
        (v != u64::MAX).then_some(v)
    }

    fn before_job(&self, job: &'static str) {
        self.end.before_job(job);
    }
}

/// Holds the first of the runner's writes (the writer's `Runner` requests: an attempt's end, a tick's look) that the
/// writer takes once `fact` holds in the project's database, until the test opens it (T07S5H-300). An attempt that
/// ends before it starts commits its end (FAILED, its inputs' InputReleased) in such a write, after the write that
/// made `fact` true (an input's low-space diagnostic, its REJECTED); the writer takes one request at a time, so while
/// the gate holds, that end has not committed, whatever the timing. A test that read the end after waiting only for
/// `fact` would read it here, before it exists.
#[derive(Debug, Default)]
struct EndGate {
    state: Mutex<Gate>,
    cond: std::sync::Condvar,
}

#[derive(Debug, Default)]
struct Gate {
    /// The project's database and the fact (a query answering `1`) after which a runner write is held.
    armed: Option<(PathBuf, String)>,
    held: bool,
    open: bool,
}

impl EndGate {
    fn arm(&self, db: PathBuf, fact: String) {
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = Gate {
            armed: Some((db, fact)),
            held: false,
            open: false,
        };
    }

    /// The writer's thread, before it takes request `job`.
    fn before_job(&self, job: &'static str) {
        if job != "Runner" {
            return;
        }
        let armed = {
            let gate = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if gate.held || gate.open {
                return;
            }
            gate.armed.clone()
        };
        let Some((db, fact)) = armed else {
            return;
        };
        if (0..3).find_map(|_| query(&db, &fact).ok()).as_deref() != Some("1") {
            return;
        }
        let mut gate = self.state.lock().unwrap_or_else(|p| p.into_inner());
        gate.held = true;
        self.cond.notify_all();
        // Bounded: a test that failed before it opened the gate opens it when it unwinds ([`OpenEndOnDrop`]).
        drop(
            self.cond
                .wait_timeout_while(gate, 2 * WAIT, |g| !g.open)
                .unwrap_or_else(|p| p.into_inner()),
        );
    }

    /// Waits until a runner write is held at the gate.
    fn wait_held(&self, timeout: Duration) -> R {
        let gate = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (gate, result) = self
            .cond
            .wait_timeout_while(gate, timeout, |g| !g.held)
            .unwrap_or_else(|p| p.into_inner());
        if gate.held {
            Ok(())
        } else {
            Err(format!("no runner write was held within {timeout:?} ({result:?})").into())
        }
    }

    fn open(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).open = true;
        self.cond.notify_all();
    }
}

/// Opens the [`EndGate`] on every path out of a test, before its host stops.
struct OpenEndOnDrop(Arc<SpaceFault>);
impl Drop for OpenEndOnDrop {
    fn drop(&mut self) {
        self.0.end.open();
    }
}

/// A world with run R RUNNING: its developer bound to `agent` to a session that can be steered mid-turn, task T1
/// READY for the developer, and the store made (a plain host started and stopped). No attempt yet.
fn seeded_developer_world(
    runtime: &tokio::runtime::Runtime,
    name: &str,
    agent: &str,
) -> R<world::World> {
    evidence::input(format!(
        "project {name}: run R RUNNING, a {agent} developer session, task T1 READY"
    ));
    let world = world::World::named(name)?;
    world.configure(&[("cto", "claude"), ("developer", agent)], "")?;
    let initial = runtime.block_on(world.start_plain_host(None))?;
    runtime.block_on(initial.shutdown());
    let p = world.query("SELECT project_id FROM projects")?;
    world.exec(&format!(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', '{p}', printf('%064d', 1), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
           ('R', '{p}', 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sd', '{agent}', 'developer', '1', '{{\"structured_events\": true, \"command_exec\": true, \"mid_turn_steer\": true}}');
         INSERT OR REPLACE INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at)
           VALUES ('R', 'developer', '{agent}', 'sd', 1, 1, '2026-11-22T00:00:00Z');
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate)
           VALUES ('T1', 'R', 's1', 'READY', 1, 'developer', 1, 1, 1);
         -- The fact the store writes with every binding of a session (`bind_session`), in the same transaction.
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('{p}', 'sd/bound', 'R', 'team.session_bound', '{{\"run_id\": \"R\", \"role\": \"developer\", \"role_epoch\": 1, \"session_id\": \"sd\", \"agent\": \"{agent}\", \"agent_version\": \"1\"}}', '2026-11-22T00:00:00Z');"
    ))?;
    Ok(world)
}

/// The host configuration of a runner whose executor is `recording`, with the store's fault seam `faults` and the
/// host hooks `hooks` when given.
fn runner_config(
    world: &world::World,
    recording: &Arc<RecordingAgent>,
    faults: Option<Arc<SpaceFault>>,
    hooks: Option<Arc<dyn hoh_app::host::HostHooks>>,
) -> HostConfig {
    let mut config = config(world);
    config.runner = Some(RunnerConfig {
        executor: recording.clone(),
        context: hoh_core::decision::Context {
            required_capabilities: [("developer".to_owned(), Default::default())].into(),
            ..Default::default()
        },
    });
    if let Some(faults) = faults {
        config.store.faults = faults;
    }
    if let Some(hooks) = hooks {
        config.hooks = hooks;
    }
    config
}

/// A world with run R RUNNING: its developer bound to `agent` (a session that can be steered mid-turn), task T1
/// READY for the developer, and a host whose runner is [`RecordingAgent`], T1's attempt RUNNING and held (its
/// stdin kept open). `faults` is the store's fault seam. The host is the test's [`Owner`]: stopped on every path.
/// Sync, like the S5 fixture it mirrors: each await is driven by its own `block_on`, the rest runs outside the
/// runtime.
fn running_attempt<'a>(
    runtime: &'a tokio::runtime::Runtime,
    name: &str,
    agent: &str,
    faults: Option<Arc<SpaceFault>>,
    hooks: Option<Arc<dyn hoh_app::host::HostHooks>>,
) -> R<(world::World, Owner<'a>, Arc<RecordingAgent>)> {
    let world = seeded_developer_world(runtime, name, agent)?;
    let recording = Arc::new(RecordingAgent::default());
    let config = runner_config(&world, &recording, faults, hooks);
    let host = Owner::start(runtime, config)?;
    world.wait(
        "SELECT state FROM attempts WHERE task_id='T1' AND state='RUNNING'",
        "RUNNING",
        WAIT,
    )?;
    Ok((world, host, recording))
}

fn send_input(key: &str, text: &str, role: Option<&str>, revision: i64) -> Value {
    json!({
        "schema_version": "1.0", "command_id": format!("c-{key}"), "idempotency_key": format!("k-{key}"),
        "run_id": "R", "expected_revision": revision, "kind": "SendInput",
        "payload": {"text": text, "target_role": role, "input_kind": "STEER"}
    })
}

/// The run's current revision (each accepted command moves it, and so does the runner while an attempt runs).
fn revision(world: &world::World) -> R<i64> {
    Ok(world
        .query("SELECT revision FROM runs WHERE run_id='R'")?
        .parse()?)
}

/// `POST /v1/commands` with the body `make` builds for the run's current revision, tried again at the new revision
/// while the run moves under it (a refused command writes nothing, so the same key is free to be sent again). The
/// body sent is returned with the answer.
fn post_command(
    runtime: &tokio::runtime::Runtime,
    world: &world::World,
    host: &Host,
    make: impl Fn(i64) -> Value,
) -> R<(u16, Value, Value)> {
    for _ in 0..50 {
        let body = make(revision(world)?);
        let (status, answer) =
            runtime.block_on(asked(host, "POST", "/v1/commands", Some(&body)))?;
        if status == 409 && answer["code"] == "STALE_REVISION" {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        return Ok((status, answer, body));
    }
    Err("the run's revision moved 50 times under the command".into())
}

/// [`post_command`] for a steer text to the developer.
fn post_input(
    runtime: &tokio::runtime::Runtime,
    world: &world::World,
    host: &Host,
    make: impl Fn(i64) -> Value,
) -> R<(u16, Value)> {
    let (status, answer, _) = post_command(runtime, world, host, make)?;
    Ok((status, answer))
}

/// The sha256 of `bytes`, as the store writes it.
fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The file that reference `sent` names, read as `attempt`'s agent would: `sent` is exactly the reference's four lines,
/// its path is taken from it whole and lies in that Attempt's readable root, and a shell's `cat` in the project gives
/// the bytes of `want`, as many and of the digest it says.
fn reference_reads(world: &world::World, attempt: &str, sent: &str, want: &str) -> R<PathBuf> {
    let said = sent.chars().take(400).collect::<String>();
    assert!(
        sent.len() <= REFERENCE_BYTES,
        "{} bytes: {said}",
        sent.len()
    );
    let lines: Vec<&str> = sent.split('\n').collect();
    let [ask, path, bytes, digest] = lines[..] else {
        return Err(format!("not a reference's four lines: {said}").into());
    };
    assert!(ask.contains("完整读取该文件"), "{said}");
    assert_eq!(bytes, format!("字节数：{}", want.len()), "{said}");
    assert_eq!(digest, format!("sha256：{}", sha256(want.as_bytes())));
    let path = Path::new(path.strip_prefix("路径：").ok_or("no path line")?);
    let root = project_inputs(world, attempt);
    let real = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    assert_eq!(
        real.parent(),
        Some(std::fs::canonicalize(&root)?.as_path()),
        "not in the readable root of {attempt}: {}",
        real.display()
    );
    let out = std::process::Command::new("sh")
        .args(["-c", "cat -- \"$1\"", "sh"])
        .arg(path)
        .current_dir(world.project())
        .output()?;
    assert!(
        out.status.success() && out.stdout == want.as_bytes(),
        "{}: {} bytes read of {}: {}",
        path.display(),
        out.stdout.len(),
        want.len(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(path.to_owned())
}

/// The events and the store hold one user block for each of `inputs`, its own, in the order they were accepted in.
fn own_blocks(world: &world::World, inputs: &[&str]) -> R {
    let want: Vec<Value> = inputs
        .iter()
        .map(|id| json!({"input": id, "block": hoh_core::ids::child_id(id, "public")}))
        .collect();
    for sql in [
        "SELECT json_extract(payload_json,'$.input_id') AS input, json_extract(payload_json,'$.block_id') AS block \
         FROM events WHERE kind='public.message' ORDER BY seq",
        "SELECT input_id AS input, block_id AS block FROM public_input_blocks ORDER BY created_seq",
    ] {
        assert_eq!(
            terminal(world.rows(sql))?,
            want,
            "one block for each input: {sql}"
        );
    }
    Ok(())
}

/// Each of `inputs` is DELIVERED, by one delivery of its own.
fn delivered_once(world: &world::World, inputs: &[&str]) -> R {
    for id in inputs {
        assert_eq!(
            world.query(&format!(
                "SELECT state || '/' || (SELECT count(*) FROM events WHERE kind='input.delivered' AND \
                 json_extract(payload_json,'$.input_id')='{id}') FROM input_queue WHERE input_id='{id}'"
            ))?,
            "DELIVERED/1",
            "{id}"
        );
    }
    Ok(())
}

#[test]
fn test_015_03_each_adapter_sends_inline_up_to_256_kib_and_a_reference_for_1_mib() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "each_adapter_sends_inline_up_to_256_kib_and_a_reference_for_1_mib",
        "product",
    );
    for agent in ["claude", "codex", "pi"] {
        let runtime = runtime()?;
        let (world, mut host, recording) =
            running_attempt(&runtime, "s5h-adapters", agent, None, None)?;
        let _cleanup = Cleanup(recording.clone());
        let project = world.project();
        let attempt = world
            .query("SELECT attempt_id FROM attempts WHERE task_id='T1' AND state='RUNNING'")?;
        let inline = "a".repeat(INLINE_BYTES);
        let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
            send_input("inline", &inline, Some("developer"), rev)
        })?;
        assert_eq!(status, 202, "{agent}: {body}");
        // Exactly the decoded limit (1 MiB), a multi-byte character at its end.
        let large = format!("{}\n乙", "b".repeat(MIB - 4));
        assert_eq!(large.len(), MIB);
        let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
            send_input("large", &large, Some("developer"), rev)
        })?;
        assert_eq!(status, 202, "{agent}: {body}");
        world
            .wait(
                "SELECT count(*) FROM input_queue WHERE state='DELIVERED'",
                "2",
                WAIT,
            )
            .or_else(|e| -> R<()> {
                let q: Vec<String> = (0..2)
                    .map(|i| {
                        world.query(&format!(
                            "SELECT state FROM input_queue ORDER BY rowid LIMIT 1 OFFSET {i}"
                        ))
                    })
                    .collect::<Result<_, _>>()?;
                Err(format!("{agent}: inputs {q:?}: {e}").into())
            })?;
        let steers = recording.steers();
        assert_eq!(steers.len(), 2, "{agent}: two steers, got {steers:?}");
        assert_eq!(
            steers[0].0, attempt,
            "{agent}: steered into the running attempt"
        );
        assert_eq!(
            world.query("SELECT count(*) FROM attempts WHERE task_id='T1'")?,
            "1",
            "{agent}: the held attempt all along (a re-dispatch means the fake's attempt ended)"
        );
        assert_eq!(
            steers[0].1, inline,
            "{agent}: 256 KiB goes inline as itself"
        );
        assert_eq!(steers[1].0, attempt, "{agent}");
        let read = reference_reads(&world, &attempt, &steers[1].1, &large)?;
        let path = project
            .join(".hoh/attempts")
            .join(hoh_core::layout::component(&attempt))
            .join("inputs");
        let files: Vec<std::fs::DirEntry> = std::fs::read_dir(&path)?.collect::<Result<_, _>>()?;
        let names: Vec<String> = files
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 1, "{agent}: one file in {path:?}: {names:?}");
        let file = path.join(&names[0]);
        assert!(
            names[0].ends_with(".txt") && !names[0].starts_with('.'),
            "{names:?}"
        );
        let input_id =
            world.query("SELECT input_id FROM input_queue ORDER BY rowid LIMIT 1 OFFSET 1")?;
        assert_eq!(
            names[0],
            format!("{}.txt", hoh_core::layout::component(&input_id)),
            "{agent}: named by its input"
        );
        assert_eq!(read, file, "{agent}: the reference names that file");
        // The user block is the accepted text, not the reference (the UI's expansion is T05/T02's).
        let inline_id = hoh_core::ids::child_id("c-inline", "input");
        own_blocks(&world, &[&inline_id, &input_id])?;
        delivered_once(&world, &[&inline_id, &input_id])?;
        // The user block's segment is the accepted text's own 1 MiB piece (T09's producer), not the reference's.
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM public_segments WHERE input_id='{input_id}' AND sha256='{}'",
                sha256(large.as_bytes())
            ))?,
            "1",
            "{agent}: the segment carries the whole text's digest"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM public_segments WHERE input_id='{input_id}'"
            ))?,
            "1",
            "{agent}: one segment of 1 MiB, the whole text"
        );
        // What the adapter really sends and gets back for each of them.
        for (_, text) in &steers {
            frames_fit(&runtime, agent, text)?;
        }
        no_refused_frame(&world)?;
        assert!(host.stop(), "the host stopped");
    }
    Ok(case.done()?)
}

/// What `agent` is really sent for a user text: each request's bytes and the text that its receiver reads out of them.
/// codex's `turn/start` and `turn/steer` and pi's `prompt` are their drivers' own builders' at the longest ids, decoded
/// again; claude reads its stdin as the text, so its own driver writes it to a recording process.
fn adapter_requests(
    runtime: &tokio::runtime::Runtime,
    agent: &str,
    text: &str,
) -> R<Vec<(Vec<u8>, String)>> {
    const ID: &str = "01a1a3ff-0661-7af2-b012-07f03f3c06dc";
    let lines = match agent {
        "codex" => {
            use hoh_agents::codex::app_server::requests;
            vec![
                requests::turn_start(i64::MAX, Some(ID), text),
                requests::turn_steer(i64::MAX, Some(ID), Some(ID), text),
            ]
        }
        "pi" => vec![hoh_agents::pi::prompt_command(
            &format!("hoh-prompt-{}", usize::MAX),
            text,
        )],
        "claude" => {
            let stdin = claude_stdin(runtime, text)?;
            let read = String::from_utf8(stdin.clone())?;
            return Ok(vec![(stdin, read)]);
        }
        _ => return Err(agent.into()),
    };
    lines
        .iter()
        .map(|line| -> R<(Vec<u8>, String)> {
            let bytes = format!("{line}\n").into_bytes();
            let request: Value = serde_json::from_slice(&bytes)?;
            let read = if agent == "pi" {
                assert_eq!(request["type"], "prompt");
                &request["message"]
            } else {
                let input = request["params"]["input"].as_array().ok_or("no input")?;
                assert_eq!((input.len(), &input[0]["type"]), (1, &json!("text")));
                &input[0]["text"]
            };
            let read = read.as_str().ok_or("the request has no text")?.to_owned();
            Ok((bytes, read))
        })
        .collect()
}

/// The bytes claude's driver writes to the agent's stdin for the prompt `text`, after its gate's own line. The gate
/// here records them in the agent's place, so no agent runs.
fn claude_stdin(runtime: &tokio::runtime::Runtime, text: &str) -> R<Vec<u8>> {
    use hoh_agents::adapter::{AttemptRef, GateCommand};
    use hoh_agents::claude::{Launch, Turn, start};
    const HELP: &str = include_str!("../../../tests/fixtures/protocol/claude/2.1.318/help.txt");
    let dir = tempfile::Builder::new().prefix("s5h-stdin-").tempdir()?;
    let seen = dir.path().join("stdin");
    let turn = Turn {
        launch: Launch {
            program: "claude".into(), // the gate's argument, never run
            help: HELP.to_owned(),
            cwd: dir.path().to_owned(),
            profile: hoh_agents::Profile::Plain,
            partial: false,
            resume: None,
            model: None,
            root: false,
            capabilities: Default::default(),
        },
        spawner: hoh_core::spawn::Direct::shared(),
        prompt: text.as_bytes().to_vec(),
        logs: dir.path().join("logs"),
        escalation: Turn::default_escalation(),
        deadline: None,
        observe: None,
        public: None,
    };
    let gate = GateCommand {
        program: "sh".into(),
        args: vec![
            "-c".into(),
            "read -r go && [ \"$go\" = go ] && exec cat > \"$0\"".into(),
            seen.clone().into(),
        ],
        env_remove: Vec::new(),
        env: Vec::new(),
        expect: None,
        status: None,
    };
    let attempt = AttemptRef {
        attempt_id: "A1".into(),
        session_id: "sd".into(),
        role: "developer".into(),
        agent_version: "2.1.318".into(),
    };
    runtime.block_on(async {
        let held = start(&attempt, &turn, &gate).map_err(|e| format!("{e:?}"))?;
        held.open.send(()).map_err(|()| "the gate is closed")?;
        tokio::time::timeout(WAIT, held.ended).await??;
        R::Ok(())
    })?;
    Ok(std::fs::read(&seen)?)
}

/// The frames `agent` echoes a received text in: those recorded of the real agent (tests/fixtures/protocol) with this
/// text in the place of the recorded one.
fn adapter_echoes(agent: &str, received: &str) -> R<Vec<Vec<u8>>> {
    const CODEX: &str =
        include_str!("../../../tests/fixtures/protocol/codex/0.166.0/app-server-turn/stdout.jsonl");
    const PI: &str =
        include_str!("../../../tests/fixtures/protocol/pi/1.6.0/rpc-prompt/stdout.jsonl");
    const CLAUDE: &str =
        include_str!("../../../tests/fixtures/protocol/claude/2.1.318/tool-success/stdout.jsonl");
    let (stdout, count) = match agent {
        "codex" => (CODEX, 2), // item/started, item/completed
        "pi" => (PI, 2),       // message_start, message_end
        "claude" => (CLAUDE, 1),
        _ => return Err(agent.into()),
    };
    let mut echoes = Vec::new();
    for line in stdout.lines() {
        let mut frame: Value = serde_json::from_str(line)?;
        if agent == "codex" && frame["params"]["item"]["type"] == "userMessage" {
            frame["params"]["item"]["content"][0]["text"] = json!(received);
        } else if agent == "pi" && frame["message"]["role"] == "user" {
            frame["message"]["content"][0]["text"] = json!(received);
        } else if agent == "claude" && frame["type"] == "user" && echoes.is_empty() {
            // The recorded user frame is a tool result's: its envelope without the two keys that a tool result adds,
            // with a user text for its content.
            for key in ["tool_use_result", "tool_result_meta"] {
                frame
                    .as_object_mut()
                    .and_then(|f| f.remove(key))
                    .ok_or(key)?;
            }
            frame["message"]["content"] = json!([{"type": "text", "text": received}]);
        } else {
            continue;
        }
        echoes.push(format!("{frame}\n").into_bytes());
    }
    assert_eq!(echoes.len(), count, "{agent}: recorded echoes");
    Ok(echoes)
}

/// The longest request and the longest echo of `text`, in bytes, newlines included.
fn longest(runtime: &tokio::runtime::Runtime, agent: &str, text: &str) -> R<(usize, usize)> {
    let requests = adapter_requests(runtime, agent, text)?;
    let echoes = adapter_echoes(agent, &requests[0].1)?;
    Ok((
        requests.iter().map(|(b, _)| b.len()).max().unwrap_or(0),
        echoes.iter().map(Vec::len).max().unwrap_or(0),
    ))
}

/// A text of NULs (six bytes each, encoded) and a few letters whose longest request is exactly the inline frame's limit
/// and whose echo is over it; claude's request is the text itself, so there the echo is one byte over the limit.
fn echo_over(runtime: &tokio::runtime::Runtime, agent: &str) -> R<String> {
    let (request, echo) = longest(runtime, agent, "")?;
    let room = match agent {
        "claude" => INLINE_FRAME_BYTES + 1 - echo,
        _ => INLINE_FRAME_BYTES - request,
    };
    let text = format!("{}{}", "\0".repeat(room / 6), "a".repeat(room % 6));
    let (request, echo) = longest(runtime, agent, &text)?;
    assert!(
        text.len() <= INLINE_BYTES && request <= INLINE_FRAME_BYTES && echo > INLINE_FRAME_BYTES,
        "{agent}: {} bytes, request {request}, echo {echo}",
        text.len()
    );
    Ok(text)
}

/// `agent` really gets `text`, byte for byte, in every request it is sent; each of those requests, and each echo of what
/// it got, is at most the inline frame's 768 KiB, and the adapters' own reader takes it as one whole frame at its limit
/// of 1 MiB. The product's budget says so too: its limits are these, and its frame is no shorter than any of them. The
/// longest of them.
fn frames_fit(runtime: &tokio::runtime::Runtime, agent: &str, text: &str) -> R<usize> {
    use hoh_agents::frame::{FRAME_LIMIT, Frame, FrameReader};
    use hoh_agents::input_budget::{INLINE_FRAME_LIMIT, frame_bytes};
    let mut frames = Vec::new();
    for (bytes, received) in adapter_requests(runtime, agent, text)? {
        let differs = received
            .bytes()
            .zip(text.bytes())
            .position(|(got, sent)| got != sent);
        assert!(
            received == text,
            "{agent}: got {} bytes of {}, the first other at {differs:?}",
            received.len(),
            text.len()
        );
        frames.extend(adapter_echoes(agent, &received)?);
        if agent != "claude" {
            frames.push(bytes); // claude's stdin is no frame
        }
    }
    let mut longest = 0;
    for bytes in frames {
        assert!(
            bytes.len() <= INLINE_FRAME_BYTES,
            "{agent}: {} bytes: {}",
            bytes.len(),
            String::from_utf8_lossy(&bytes[..80])
        );
        longest = longest.max(bytes.len());
        let frame = runtime
            .block_on(FrameReader::new(bytes.as_slice(), FRAME_BYTES, 64 * KIB).next())?
            .ok_or("no frame")?;
        assert!(
            matches!(&frame, Frame::Line(read) if *read == bytes[..bytes.len() - 1]),
            "{agent}: the reader refuses {} bytes",
            bytes.len()
        );
    }
    let named = hoh_core::config::Agent::named(agent).ok_or("agent")?;
    let budget = frame_bytes(named, text);
    assert_eq!(
        (INLINE_FRAME_LIMIT, FRAME_LIMIT),
        (INLINE_FRAME_BYTES, FRAME_BYTES)
    );
    assert!(
        longest <= budget && budget <= INLINE_FRAME_LIMIT && budget < FRAME_LIMIT,
        "{agent}: {budget} bytes of frame budgeted, {longest} made"
    );
    Ok(longest)
}

/// Nothing the host recorded says a frame was refused.
fn no_refused_frame(world: &world::World) -> R {
    assert_eq!(
        world.query(
            "SELECT count(*) FROM events WHERE payload_json LIKE '%PROTOCOL_FRAME_TOO_LARGE%'"
        )?,
        "0"
    );
    Ok(())
}

#[test]
fn test_015_03_worst_case_escaping_under_256_kib_goes_to_a_file_and_quotes_stay_inline() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "worst_case_escaping_under_256_kib_goes_to_a_file_and_quotes_stay_inline",
        "product",
    );
    // `(key, text, inline)`: the text's limit and one byte over it; two bytes a character (quotes, backslashes) and
    // six (NUL). 131,072 NULs are 768 KiB encoded, so no frame of them fits; 130,901 leave 1,026 bytes for the
    // wrapper, which every adapter's needs less of. Between them, each adapter's own: its request fits, its echo not.
    let fixed = [
        ("nuls", "\0".repeat(INLINE_BYTES), false),
        ("nuls-768-kib", "\0".repeat(131_072), false),
        ("nuls-under", "\0".repeat(130_901), true),
        ("quotes", "\"".repeat(INLINE_BYTES), true),
        ("backslashes", "\\".repeat(INLINE_BYTES), true),
        ("backslashes-over", "\\".repeat(INLINE_BYTES + 1), false),
        ("plain-over", "p".repeat(INLINE_BYTES + 1), false),
    ];
    for agent in ["claude", "codex", "pi"] {
        let runtime = runtime()?;
        let mut cases = fixed.to_vec();
        cases.push(("echo-over", echo_over(&runtime, agent)?, false));
        let (world, mut host, recording) =
            running_attempt(&runtime, "s5h-escaping", agent, None, None)?;
        let _cleanup = Cleanup(recording.clone());
        for (key, text, _) in &cases {
            let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
                send_input(key, text, Some("developer"), rev)
            })?;
            assert_eq!(status, 202, "{agent} {key}: {body}");
        }
        world.wait(
            "SELECT count(*) FROM input_queue WHERE state='DELIVERED'",
            &cases.len().to_string(),
            WAIT,
        )?;
        let steers = recording.steers();
        assert_eq!(steers.len(), cases.len(), "{agent}");
        let inputs = project_inputs(
            &world,
            &world.query("SELECT attempt_id FROM attempts WHERE task_id='T1'")?,
        );
        for ((key, text, inline), (attempt, sent)) in cases.iter().zip(&steers) {
            let file = inputs.join(format!(
                "{}.txt",
                hoh_core::layout::component(&hoh_core::ids::child_id(&format!("c-{key}"), "input"))
            ));
            let longest = frames_fit(&runtime, agent, sent).map_err(|e| format!("{key}: {e}"))?;
            if *inline {
                assert!(sent == text, "{agent} {key}: inline as itself");
                assert!(!file.exists(), "{agent} {key}: no file");
                assert!(longest > text.len(), "{agent} {key}");
            } else {
                // The whole file is the text, as the agent's shell reads it, and the reference says so.
                let read = reference_reads(&world, attempt, sent, text)
                    .map_err(|e| format!("{agent} {key}: {e}"))?;
                assert_eq!(read, file, "{agent} {key}");
            }
        }
        assert_eq!(
            std::fs::read_dir(&inputs)?.count(),
            cases.iter().filter(|(_, _, inline)| !inline).count(),
            "{agent}: one file for each text that is not inline"
        );
        no_refused_frame(&world)?;
        assert!(host.stop(), "the host stopped");
    }
    Ok(case.done()?)
}

/// Pauses `HostHooks::input_delivered` for one target message_id, so the role's serial delivery loop stays inside
/// that row's delivery while the test changes the space (M4L2-100's seam).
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

const MIN_FREE: u64 = 32 << 20;
/// The room the prompt-path test leaves over `min_free`: enough for an attempt's context object, not for a 1 MiB
/// input file (the preflight needs the file's bytes plus `min_free`).
const ROOM: u64 = MIN_FREE + (512 << 10);

#[test]
fn test_015_03_low_space_before_the_file_keeps_an_accepted_input_queued_with_the_diagnostic() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "low_space_before_the_file_keeps_an_accepted_input_queued_with_the_diagnostic",
        "product",
    );
    let runtime = runtime()?;
    let faults = SpaceFault::new(None);
    let hold = Arc::new(HoldDelivery::default());
    let (world, mut host, recording) = running_attempt(
        &runtime,
        "s5h-low-space",
        "claude",
        Some(faults.clone()),
        Some(hold.clone()),
    )?;
    let _cleanup = Cleanup(recording.clone());
    let _release = ReleaseOnDrop(hold.clone());
    ignore_state(&world)?;
    // The first input's delivery is held in its hook (armed before it is posted, on the id the store gives it): the
    // developer's serial delivery loop stays there.
    let first = numbered(KIB);
    let first_id = hoh_core::ids::child_id("c-first", "input");
    hold.arm(first_id.clone());
    let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
        send_input("first", &first, Some("developer"), rev)
    })?;
    assert_eq!(status, 202, "{body}");
    assert_eq!(
        world.query("SELECT input_id FROM input_queue ORDER BY rowid LIMIT 1")?,
        first_id
    );
    hold.wait_entered(WAIT)?;
    // The large input is accepted while the space is fine (its user block's object is written).
    let large = numbered(MIB);
    let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
        send_input("large", &large, Some("developer"), rev)
    })?;
    assert_eq!(status, 202, "{body}");
    let large_id =
        world.query("SELECT input_id FROM input_queue ORDER BY rowid LIMIT 1 OFFSET 1")?;
    own_blocks(&world, &[&first_id, &large_id])?;
    // Space drops before the file is materialised; the held first delivery is let go.
    faults.set_available(Some(MIN_FREE));
    hold.release();
    world.wait(
        &format!(
            "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.input_id')='{large_id}' AND json_extract(payload_json,'$.reason')='STORAGE_LOW_SPACE'"
        ),
        "1",
        WAIT,
    )?;
    // Keep the loop from delivering while the space is low: the diagnostic is idempotent, the input stays QUEUED.
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        world.query(&format!(
            "SELECT state FROM input_queue WHERE input_id='{large_id}'"
        ))?,
        "QUEUED",
        "never DELIVERED or APPLIED under low space"
    );
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE state IN ('DELIVERED','APPLIED')")?,
        "1",
        "only the first, inline input was delivered"
    );
    assert_eq!(
        world.query(&format!(
            "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.input_id')='{large_id}'"
        ))?,
        "1",
        "one diagnostic, whatever the number of retries"
    );
    let diagnostic: String = python(
        &db(&world.project()),
        "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print(r[0] if r else '')",
        &format!(
            "SELECT payload_json FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.input_id')='{large_id}'"
        ),
    )?;
    let diagnostic: Value = serde_json::from_str(&diagnostic)?;
    assert_eq!(diagnostic["available_bytes"], MIN_FREE, "{diagnostic}");
    assert_eq!(
        diagnostic["required_bytes"],
        MIN_FREE + large.len() as u64,
        "the file's bytes plus min_free: {diagnostic}"
    );
    assert_eq!(diagnostic["min_free_bytes"], MIN_FREE, "{diagnostic}");
    assert!(
        recording.steers().iter().all(|(_, t)| t == &first),
        "the large text was not sent"
    );
    // Space returns: the same input_id is delivered once, its file written once, no second user block.
    faults.set_available(Some(1 << 30));
    world.wait(
        &format!("SELECT state FROM input_queue WHERE input_id='{large_id}'"),
        "DELIVERED",
        WAIT,
    )?;
    let steers = recording.steers();
    assert_eq!(steers.len(), 2, "{steers:?}");
    reference_reads(&world, &steers[1].0, &steers[1].1, &large)?;
    for id in [&first_id, &large_id] {
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM receipts WHERE message_id='{id}'"
            ))?,
            "1",
            "{id}: delivered once"
        );
    }
    delivered_once(&world, &[&first_id, &large_id])?;
    own_blocks(&world, &[&first_id, &large_id])?;
    let files = std::fs::read_dir(
        world
            .project()
            .join(".hoh/attempts")
            .join(hoh_core::layout::component(&world.query(
                "SELECT attempt_id FROM attempts WHERE task_id='T1'",
            )?))
            .join("inputs"),
    )?
    .count();
    assert_eq!(files, 1, "one file, for the large input");
    both_views(
        &world,
        "s5h-low-space",
        &[("first", &first), ("large", &large)],
    )?;
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

/// A world with run R RUNNING and task T1 READY for the developer, the STEER inputs `texts` QUEUED for the developer
/// (posted to a host without a runner, which has no input loop, then stopped), and the runner host whose
/// [`RecordingAgent`] will dispatch T1: its prompt carries the inputs (`carry_inputs`). `available` is the space the
/// store's preflight sees when the runner host starts. Returns the world, the runner host's owner, the recording
/// agent, the fault seam, the inputs' ids in posting order and the hold ([`DispatchHold`]) on the developer's first
/// attempt: entered when that attempt was dispatched, while the inputs loop, finding no RUNNING attempt, marks the
/// inputs `next_attempt` and acknowledges their rows; the test releases it when its fault or hook is in place, so
/// the prompt path (not a steer) is what carries them.
#[allow(clippy::type_complexity)]
fn prompt_attempt<'a>(
    runtime: &'a tokio::runtime::Runtime,
    name: &str,
    agent: &str,
    texts: &[(&str, &str)],
    available: Option<u64>,
    budget: Option<u64>,
) -> R<PromptWorld<'a>> {
    let world = seeded_developer_world(runtime, name, agent)?;
    let faults = SpaceFault::new(None);
    {
        let mut plain = config(&world);
        plain.store.faults = faults.clone();
        let mut host = Owner::start(runtime, plain)?;
        for (key, text) in texts {
            let (status, body) = post_input(runtime, &world, host.host(), |rev| {
                send_input(key, text, Some("developer"), rev)
            })?;
            assert_eq!(status, 202, "{key}: {body}");
        }
        assert!(host.stop(), "the plain host stopped");
    }
    let ids: Vec<String> = (0..texts.len())
        .map(|i| {
            world.query(&format!(
                "SELECT input_id FROM input_queue ORDER BY rowid LIMIT 1 OFFSET {i}"
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let recording = Arc::new(RecordingAgent {
        budget,
        ..RecordingAgent::default()
    });
    let hold = Arc::new(DispatchHold::default());
    hold.arm();
    let config = runner_config(
        &world,
        &recording,
        Some(faults.clone()),
        Some(hold.clone() as Arc<dyn hoh_app::host::HostHooks>),
    );
    let host = Owner::start(runtime, config)?;
    let release = ReleaseDispatchOnDrop(hold.clone());
    // With room: a new writing attempt needs min_free plus its own reserve (CR-028 §5), so the space the test asks
    // for is set only once the attempt was dispatched and acknowledged, before it reserves its inputs
    // (T07S5H-100/204).
    hold.wait_entered(WAIT)
        .map_err(|e| format!("{e}\n{}", dispatch_state(&world, &faults)))?;
    let quoted = ids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(",");
    world
        .wait(
            &format!(
                "SELECT count(*) FROM outbox WHERE state='ACKED' AND message_id IN ({quoted})"
            ),
            &ids.len().to_string(),
            WAIT,
        )
        .map_err(|e| format!("the inputs loop did not acknowledge the inputs: {e}"))?;
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE json_extract(payload_json,'$.boundary')='next_attempt' AND json_extract(payload_json,'$.attempt_id') IS NULL")?,
        ids.len().to_string(),
        "the inputs wait for the next attempt, reserved by none"
    );
    faults.set_available(available);
    std::mem::forget(release);
    Ok(PromptWorld {
        world,
        host,
        recording,
        faults,
        ids,
        hold,
    })
}

/// Why T1's attempt may not have been dispatched: its attempts, the space the store's seam reports, and the rounds'
/// low-space refusals (a writing attempt refused STORAGE_LOW_SPACE, M4-T03, with its byte counts). The runner's tick
/// errors themselves go to this test's stderr (`hoh host: the runner: ...`).
fn dispatch_state(world: &world::World, faults: &SpaceFault) -> String {
    let rows = |sql: &str| {
        python(
            &db(&world.project()),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); print([tuple(r) for r in c.execute(sys.stdin.read()).fetchall()])",
            sql,
        )
        .unwrap_or_else(|e| format!("query failed: {e}"))
    };
    format!(
        "attempts={}\navailable={:?} min_free={MIN_FREE}\nround refusals={}",
        rows("SELECT attempt_id,state,failure_reason FROM attempts WHERE task_id='T1'"),
        faults.public_available_bytes(),
        rows(
            "SELECT seq,json_extract(payload_json,'$.rejected') FROM events WHERE kind='schedule.round' AND json_array_length(json_extract(payload_json,'$.rejected'))>0 ORDER BY seq DESC LIMIT 3"
        ),
    )
}

/// What [`prompt_attempt`] returns; bound in this order so that the owner drops before the world.
struct PromptWorld<'a> {
    world: world::World,
    host: Owner<'a>,
    recording: Arc<RecordingAgent>,
    faults: Arc<SpaceFault>,
    ids: Vec<String>,
    hold: Arc<DispatchHold>,
}

/// Holds the developer's first attempt right after its dispatch was acknowledged ([`RunnerPoint::AfterAck`], the
/// seam of drafting.rs's DraftBarrier): before it reserves inputs, so the inputs loop, finding no RUNNING attempt,
/// marks the QUEUED inputs `next_attempt` and acknowledges their rows first; the prompt path then carries them.
/// [`DispatchHold::release`] lets the attempt go on; [`DispatchHold::attempt`] names it.
#[derive(Debug, Default)]
struct DispatchHold {
    armed: std::sync::atomic::AtomicBool,
    entered: Mutex<bool>,
    attempt: Mutex<Option<String>>,
    released: Mutex<bool>,
    cond: std::sync::Condvar,
}

impl DispatchHold {
    fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn release(&self) {
        *self.released.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.cond.notify_all();
    }

    fn wait_entered(&self, timeout: Duration) -> R {
        let guard = self.entered.lock().unwrap_or_else(|p| p.into_inner());
        let (guard, result) = self
            .cond
            .wait_timeout_while(guard, timeout, |e| !*e)
            .unwrap_or_else(|p| p.into_inner());
        if *guard {
            Ok(())
        } else {
            Err(format!("the attempt was not dispatched within {timeout:?} ({result:?})").into())
        }
    }

    /// The attempt held at its dispatch.
    fn attempt(&self) -> R<String> {
        Ok(self
            .attempt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or("no attempt was held at its dispatch")?)
    }
}

impl hoh_app::host::HostHooks for DispatchHold {
    fn runner_of(&self, point: hoh_app::host::RunnerPoint, attempt_id: &str) {
        use std::sync::atomic::Ordering::SeqCst;
        // T1's attempt only (any other attempt reaching the point first goes on).
        if point != hoh_app::host::RunnerPoint::AfterAck
            || !attempt_id.starts_with("T1/")
            || !self.armed.swap(false, SeqCst)
        {
            return;
        }
        *self.attempt.lock().unwrap_or_else(|p| p.into_inner()) = Some(attempt_id.to_owned());
        let mut entered = self.entered.lock().unwrap_or_else(|p| p.into_inner());
        *entered = true;
        self.cond.notify_all();
        drop(
            self.cond
                .wait_while(entered, |_| {
                    !*self.released.lock().unwrap_or_else(|p| p.into_inner())
                })
                .unwrap_or_else(|p| p.into_inner()),
        );
    }
}

struct ReleaseDispatchOnDrop(Arc<DispatchHold>);
impl Drop for ReleaseDispatchOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// What became of the inputs, the attempts and their outbox rows, with what the fake recorded: a failure's detail.
fn dump(world: &world::World, recording: &RecordingAgent, ids: &[String]) -> String {
    let quoted = ids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(",");
    let rows = |sql: String| {
        python(
            &db(&world.project()),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); print([tuple(r) for r in c.execute(sys.stdin.read()).fetchall()])",
            &sql,
        )
        .unwrap_or_else(|e| format!("query failed: {e}"))
    };
    format!(
        "input_queue={}\nattempts={}\noutbox={}\nevents={}\nsteers={:?}\nprompts={:?}",
        rows(format!(
            "SELECT input_id,state,json_extract(payload_json,'$.boundary'),json_extract(payload_json,'$.attempt_id'),json_extract(payload_json,'$.reason') FROM input_queue WHERE input_id IN ({quoted})"
        )),
        rows("SELECT attempt_id,state,failure_reason FROM attempts WHERE task_id='T1'".to_owned()),
        rows(format!(
            "SELECT message_id,state,last_error FROM outbox WHERE message_id IN ({quoted})"
        )),
        rows(format!(
            "SELECT kind,json_extract(payload_json,'$.input_id'),json_extract(payload_json,'$.reason') FROM events WHERE kind IN ('input.reserved','input.delivered','input.rejected','input.released','runner.diagnostic','attempt.start_refused') AND (json_extract(payload_json,'$.input_id') IN ({quoted}) OR kind='attempt.start_refused') ORDER BY seq"
        )),
        recording.steers(),
        recording
            .prompts()
            .iter()
            .map(|(a, inputs)| {
                (
                    a.clone(),
                    inputs
                        .iter()
                        .map(|i| i["text"].as_str().map(|t| t.len()))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>(),
    )
}

/// The `STORAGE_LOW_SPACE` diagnostic of `input_id`'s runner.diagnostic event, as JSON.
fn low_space_diagnostic(world: &world::World, input_id: &str) -> R<Value> {
    let diagnostic = python(
        &db(&world.project()),
        "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print(r[0] if r else '')",
        &format!(
            "SELECT payload_json FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.input_id')='{input_id}' AND json_extract(payload_json,'$.reason')='STORAGE_LOW_SPACE'"
        ),
    )?;
    Ok(serde_json::from_str(&diagnostic)?)
}

#[test]
fn test_015_03_the_prompt_carries_an_inline_text_as_itself_and_a_file_text_as_its_reference_once_after_low_space()
-> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "the_prompt_carries_an_inline_text_as_itself_and_a_file_text_as_its_reference_once_after_low_space",
        "product",
    );
    let runtime = runtime()?;
    let inline = numbered(INLINE_BYTES);
    let large = numbered(MIB);
    let PromptWorld {
        world,
        mut host,
        recording,
        faults,
        ids,
        hold,
    } = prompt_attempt(
        &runtime,
        "s5h-prompt",
        "claude",
        &[("inline", &inline), ("large", &large)],
        Some(ROOM),
        None,
    )?;
    let _cleanup = Cleanup(recording.clone());
    let _release = ReleaseDispatchOnDrop(hold.clone());
    let _open = OpenEndOnDrop(faults.clone());
    let (inline_id, large_id) = (ids[0].clone(), ids[1].clone());
    ignore_state(&world)?;
    let diagnosed = format!(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.input_id')='{large_id}' AND json_extract(payload_json,'$.reason')='STORAGE_LOW_SPACE'"
    );
    // The diagnostic and the attempt's end are two writes: the end is held after the diagnostic until the test lets
    // it go (T07S5H-300).
    faults.end.arm(db(&world.project()), diagnosed.clone());
    // The attempt goes on under low space.
    hold.release();
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE state='QUEUED'")?,
        "2",
        "accepted, queued for the next attempt of the developer"
    );
    // Low space before the file: the attempt, dispatched with room, does not start (its prompt carried nothing), the
    // input stays QUEUED with its diagnostic, and nothing is DELIVERED or APPLIED. (Low space before the dispatch
    // holds the writing attempt back in the round: M4-T03's STORAGE_LOW_SPACE, the task waiting, no input
    // diagnostic.)
    world.wait(&diagnosed, "1", WAIT).map_err(|e| {
        format!(
            "no low-space diagnostic: {e}\n{}",
            dump(&world, &recording, &ids)
        )
    })?;
    // The diagnostic tells nothing of the attempt's end: that is a later write, held here.
    let first = hold.attempt()?;
    faults
        .end
        .wait_held(WAIT)
        .map_err(|e| format!("{e}\n{}", dump(&world, &recording, &ids)))?;
    assert_eq!(
        world.query(&format!(
            "SELECT state || '/' || ifnull(failure_reason, '') FROM attempts WHERE attempt_id='{first}'"
        ))?,
        "STARTING/",
        "not ended yet when its diagnostic is: {}",
        dump(&world, &recording, &ids)
    );
    assert_eq!(
        world.query(&format!(
            "SELECT state FROM input_queue WHERE input_id='{large_id}'"
        ))?,
        "QUEUED",
        "never DELIVERED or APPLIED under low space: {}",
        dump(&world, &recording, &ids)
    );
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE state IN ('DELIVERED','APPLIED')")?,
        "0"
    );
    assert!(
        recording.prompts().is_empty(),
        "no attempt started under low space: {:?}",
        recording
            .prompts()
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    );
    // Its end, in one write: the attempt FAILED and both inputs it reserved released back to QUEUED. What the end
    // says is read once it is there.
    faults.end.open();
    world
        .wait(
            &format!("SELECT state FROM attempts WHERE attempt_id='{first}'"),
            "FAILED",
            WAIT,
        )
        .map_err(|e| format!("{e}\n{}", dump(&world, &recording, &ids)))?;
    world
        .wait(
            &format!(
                "SELECT count(*) FROM events WHERE kind='input.released' AND json_extract(payload_json,'$.attempt_id')='{first}' AND json_extract(payload_json,'$.input_id') IN ('{inline_id}','{large_id}')"
            ),
            "2",
            WAIT,
        )
        .map_err(|e| format!("{e}\n{}", dump(&world, &recording, &ids)))?;
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE state='QUEUED'")?,
        "2",
        "released back to QUEUED: {}",
        dump(&world, &recording, &ids)
    );
    let failure = world.query(&format!(
        "SELECT failure_reason FROM attempts WHERE attempt_id='{first}'"
    ))?;
    assert!(
        failure.contains("STORAGE_LOW_SPACE"),
        "the attempt ended transient on it: {failure}"
    );
    let diagnostic = low_space_diagnostic(&world, &large_id)?;
    assert_eq!(diagnostic["available_bytes"], ROOM, "{diagnostic}");
    assert_eq!(
        diagnostic["required_bytes"],
        MIN_FREE + large.len() as u64,
        "the file's bytes plus min_free: {diagnostic}"
    );
    assert_eq!(diagnostic["min_free_bytes"], MIN_FREE, "{diagnostic}");
    // Space returns: the next attempt's prompt carries both inputs, once.
    faults.set_available(Some(1 << 30));
    world.wait(
        "SELECT count(*) FROM attempts WHERE task_id='T1' AND state='RUNNING'",
        "1",
        WAIT,
    )?;
    let attempt =
        world.query("SELECT attempt_id FROM attempts WHERE task_id='T1' AND state='RUNNING'")?;
    let carried = recording
        .prompt_of(&attempt)
        .ok_or("the running attempt's start was not recorded")?;
    assert_eq!(carried.len(), 2, "{carried:?}");
    assert_eq!(carried[0]["input_id"], inline_id, "{carried:?}");
    assert_eq!(carried[0]["text"], inline, "the inline text as itself");
    assert_eq!(carried[1]["input_id"], large_id, "{carried:?}");
    let reference = carried[1]["text"].as_str().ok_or("the reference")?;
    assert_eq!(carried[1]["file"]["bytes"], MIB, "{carried:?}");
    assert_eq!(
        carried[1]["file"]["sha256"],
        sha256(large.as_bytes()),
        "{carried:?}"
    );
    let path = Path::new(carried[1]["file"]["path"].as_str().ok_or("the path")?);
    assert_eq!(
        path,
        &project_inputs(&world, &attempt)
            .join(format!("{}.txt", hoh_core::layout::component(&large_id))),
        "the file in the attempt's readable root, named by its input"
    );
    assert_eq!(reference_reads(&world, &attempt, reference, &large)?, path);
    // Both inputs delivered once, one user block each, nothing carried twice.
    delivered_once(&world, &[&inline_id, &large_id])?;
    own_blocks(&world, &[&inline_id, &large_id])?;
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue")?,
        "2",
        "no second input for a retry"
    );
    assert_eq!(
        std::fs::read_dir(project_inputs(&world, &attempt))?.count(),
        1,
        "one file"
    );
    assert_eq!(
        recording
            .prompts()
            .iter()
            .filter(|(id, _)| id == &attempt)
            .count(),
        1,
        "the running attempt started once"
    );
    for text in [inline.as_str(), reference] {
        frames_fit(&runtime, "claude", text)?;
    }
    no_refused_frame(&world)?;
    both_views(
        &world,
        "s5h-prompt",
        &[("inline", &inline), ("large", &large)],
    )?;
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

#[test]
fn test_015_03_a_prompt_text_that_would_overflow_its_frame_or_the_context_budget_is_carried_as_a_file()
-> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "a_prompt_text_that_would_overflow_its_frame_or_the_context_budget_is_carried_as_a_file",
        "product",
    );
    // T07S5H-200: on the prompt path a text is in its line's JSON, which the adapter encodes once more, and the line
    // is a mandatory item of a prompt packed within the run's context budget. The reviewer's 256 KiB of quotes fits
    // inline by its own encoding (about 512 KiB) but its line's frame is over 1 MiB and its line alone is about
    // 175,000 estimated tokens; 128 KiB of plain text has a small frame, yet its line alone is over the 32,000-token
    // budget. Each goes to a file: the attempt starts (it does not end CONTEXT_BUDGET_TOO_SMALL with the inputs
    // stuck), and its prompt carries their references.
    use hoh_agents::input_budget::Plan;
    let claude = hoh_core::config::Agent::named("claude").ok_or("claude")?;
    let quotes = "\"".repeat(INLINE_BYTES);
    let plain = "x".repeat(128 << 10);
    for text in [&quotes, &plain] {
        assert_eq!(
            hoh_agents::input_budget::plan(claude, text),
            Plan::Inline,
            "inline by its own encoding"
        );
    }
    let budget = hoh_core::context::CONTEXT_V1.budget_tokens;
    let runtime = runtime()?;
    let PromptWorld {
        world,
        mut host,
        recording,
        faults: _faults,
        ids,
        hold,
    } = prompt_attempt(
        &runtime,
        "s5h-prompt-budget",
        "claude",
        &[("quotes", &quotes), ("plain", &plain)],
        None,
        Some(budget),
    )?;
    let _cleanup = Cleanup(recording.clone());
    let _release = ReleaseDispatchOnDrop(hold.clone());
    hold.release();
    // Its first attempt either starts or ends (a Decision end does not come back for the task).
    world
        .wait(
            "SELECT count(*) FROM attempts WHERE task_id='T1' AND state IN ('RUNNING','FAILED')",
            "1",
            WAIT,
        )
        .map_err(|e| format!("{e}\n{}", dump(&world, &recording, &ids)))?;
    assert_eq!(
        world.query("SELECT count(*) FROM attempts WHERE task_id='T1' AND state='RUNNING'")?,
        "1",
        "the attempt started, not ended on its inputs: {}",
        dump(&world, &recording, &ids)
    );
    let attempt =
        world.query("SELECT attempt_id FROM attempts WHERE task_id='T1' AND state='RUNNING'")?;
    let carried = recording
        .prompt_of(&attempt)
        .ok_or("the running attempt's start was not recorded")?;
    assert_eq!(carried.len(), 2, "{carried:?}");
    for ((input, text), id) in carried.iter().zip([&quotes, &plain]).zip(&ids) {
        assert_eq!(&input["input_id"], id, "{input}");
        let reference = input["text"].as_str().ok_or("the reference")?;
        assert_eq!(input["file"]["bytes"], text.len(), "{input}");
        let path = Path::new(input["file"]["path"].as_str().ok_or("the path")?);
        assert_eq!(
            path,
            &project_inputs(&world, &attempt)
                .join(format!("{}.txt", hoh_core::layout::component(id))),
        );
        assert_eq!(reference_reads(&world, &attempt, reference, text)?, path);
        // What the prompt carries for it fits one frame and the budget.
        let line = hoh_app::host::input_prompt_line(input);
        frames_fit(&runtime, "claude", &line)?;
    }
    let lines: u64 = carried
        .iter()
        .map(|input| hoh_core::context::estimate(&hoh_app::host::input_prompt_line(input)))
        .sum();
    assert!(lines <= budget, "{lines} estimated tokens of input lines");
    // The plain text's line was over the budget in the attempt's first packing: one refused start, then the start
    // with both files. The quotes went to a file before it.
    let over = recording
        .over_budget
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    assert_eq!(over.len(), 1, "{over:?}");
    assert_eq!(over[0].0, attempt, "{over:?}");
    for id in &ids {
        assert_eq!(
            world.query(&format!(
                "SELECT state FROM input_queue WHERE input_id='{id}'"
            ))?,
            "DELIVERED",
            "{}",
            dump(&world, &recording, &ids)
        );
    }
    assert_eq!(
        world.query("SELECT count(*) FROM attempts WHERE task_id='T1'")?,
        "1",
        "one attempt"
    );
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

/// The `inputs` directory of `attempt`'s readable root.
fn project_inputs(world: &world::World, attempt: &str) -> PathBuf {
    world
        .project()
        .join(".hoh/attempts")
        .join(hoh_core::layout::component(attempt))
        .join("inputs")
}

/// Each adapter with each fault of a delivered file.
#[cfg(debug_assertions)]
const REFUSED_FILES: [(&str, &str); 6] = [
    ("claude", "digest"),
    ("claude", "unreadable"),
    ("codex", "digest"),
    ("codex", "unreadable"),
    ("pi", "digest"),
    ("pi", "unreadable"),
];

/// Fault injection through the debug-only seam (CR-028 §5.1: fault injection runs in the debug libtest only).
#[cfg(debug_assertions)]
#[test]
fn test_015_03_an_unreadable_file_or_a_digest_mismatch_rejects_the_input_explicitly() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "an_unreadable_file_or_a_digest_mismatch_rejects_the_input_explicitly",
        "product",
    );
    for (agent, case) in REFUSED_FILES {
        let runtime = runtime()?;
        let (world, mut host, recording) = running_attempt(
            &runtime,
            &format!("s5h-reject-{agent}-{case}"),
            agent,
            None,
            None,
        )?;
        let _cleanup = Cleanup(recording.clone());
        host.host()
            .debug_before_input_file_verify(move |path| match case {
                "digest" => {
                    let mut bytes = std::fs::read(path).unwrap();
                    bytes[0] = b'X';
                    std::fs::write(path, bytes).unwrap();
                }
                _ => {
                    use std::os::unix::fs::PermissionsExt as _;
                    let mut permissions = std::fs::metadata(path).unwrap().permissions();
                    permissions.set_mode(0o000);
                    std::fs::set_permissions(path, permissions).unwrap();
                }
            });
        let large = "r".repeat(MIB);
        let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
            send_input("large", &large, Some("developer"), rev)
        })?;
        assert_eq!(status, 202, "{agent} {case}: {body}");
        let large_id = world.query("SELECT input_id FROM input_queue ORDER BY rowid LIMIT 1")?;
        world.wait(
            &format!("SELECT state FROM input_queue WHERE input_id='{large_id}'"),
            "REJECTED",
            WAIT,
        )?;
        let reason = world.query(&format!(
            "SELECT json_extract(payload_json,'$.reason') FROM input_queue WHERE input_id='{large_id}'"
        ))?;
        let want = match case {
            "digest" => "INPUT_FILE_DIGEST_MISMATCH",
            _ => "INPUT_FILE_UNREADABLE",
        };
        assert_eq!(reason, want, "{agent} {case}");
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='{large_id}' AND json_extract(payload_json,'$.reason')='{want}'"
            ))?,
            "1",
            "{agent} {case}: the rejection is an event with its reason"
        );
        assert_eq!(
            world
                .query("SELECT count(*) FROM input_queue WHERE state IN ('DELIVERED','APPLIED')")?,
            "0",
            "{agent} {case}: nothing delivered"
        );
        assert!(
            recording.steers().is_empty(),
            "{agent} {case}: the agent was sent nothing"
        );
        // The user block stays.
        own_blocks(&world, &[&large_id])?;
        assert!(host.stop(), "the host stopped");
    }
    Ok(case.done()?)
}

/// The same two refusals on the prompt path: a reserved input whose file cannot be read back, or is not the
/// text's, is rejected by name and its attempt ends on it; nothing is carried or sent.
#[cfg(debug_assertions)]
#[test]
fn test_015_03_an_unreadable_file_or_a_digest_mismatch_rejects_a_prompt_carried_input_explicitly()
-> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "an_unreadable_file_or_a_digest_mismatch_rejects_a_prompt_carried_input_explicitly",
        "product",
    );
    for (agent, case) in REFUSED_FILES {
        let runtime = runtime()?;
        let large = "r".repeat(MIB);
        let PromptWorld {
            world,
            mut host,
            recording,
            faults,
            ids,
            hold,
        } = prompt_attempt(
            &runtime,
            &format!("s5h-prompt-reject-{agent}-{case}"),
            agent,
            &[("large", &large)],
            None,
            None,
        )?;
        let _cleanup = Cleanup(recording.clone());
        let _release = ReleaseDispatchOnDrop(hold.clone());
        let _open = OpenEndOnDrop(faults.clone());
        let large_id = ids[0].clone();
        host.host()
            .debug_before_input_file_verify(move |path| match case {
                "digest" => {
                    let mut bytes = std::fs::read(path).unwrap();
                    bytes[0] = b'X';
                    std::fs::write(path, bytes).unwrap();
                }
                _ => {
                    use std::os::unix::fs::PermissionsExt as _;
                    let mut permissions = std::fs::metadata(path).unwrap().permissions();
                    permissions.set_mode(0o000);
                    std::fs::set_permissions(path, permissions).unwrap();
                }
            });
        // The input's REJECTED and the attempt's end are two writes: the end is held after the rejection until the
        // test lets it go (T07S5H-300).
        faults.end.arm(
            db(&world.project()),
            format!(
                "SELECT count(*) FROM input_queue WHERE input_id='{large_id}' AND state='REJECTED'"
            ),
        );
        // The attempt goes on: it reserves the input and finds its file changed or unreadable.
        hold.release();
        world
            .wait(
                &format!("SELECT state FROM input_queue WHERE input_id='{large_id}'"),
                "REJECTED",
                WAIT,
            )
            .map_err(|e| format!("not rejected: {e}\n{}", dump(&world, &recording, &ids)))?;
        let want = match case {
            "digest" => "INPUT_FILE_DIGEST_MISMATCH",
            _ => "INPUT_FILE_UNREADABLE",
        };
        let reason = world.query(&format!(
            "SELECT json_extract(payload_json,'$.reason') FROM input_queue WHERE input_id='{large_id}'"
        ))?;
        assert_eq!(reason, want, "{agent} {case}");
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE kind='input.rejected' AND json_extract(payload_json,'$.input_id')='{large_id}' AND json_extract(payload_json,'$.reason')='{want}'"
            ))?,
            "1",
            "{agent} {case}: the rejection is an event with its reason"
        );
        assert_eq!(
            world
                .query("SELECT count(*) FROM input_queue WHERE state IN ('DELIVERED','APPLIED')")?,
            "0",
            "{agent} {case}: nothing delivered"
        );
        // No prompt carries it (a later attempt of T1 may start without it: the input is rejected for good).
        assert!(
            recording
                .prompts()
                .iter()
                .all(|(_, inputs)| inputs.iter().all(|i| i["input_id"] != large_id)),
            "{agent} {case}: no prompt carries it: {:?}",
            recording.prompts()
        );
        assert!(
            recording.steers().is_empty(),
            "{agent} {case}: the agent was sent nothing"
        );
        // The REJECTED tells nothing of the attempt's end: that is a later write, held here.
        let first = hold.attempt()?;
        faults
            .end
            .wait_held(WAIT)
            .map_err(|e| format!("{agent} {case}: {e}\n{}", dump(&world, &recording, &ids)))?;
        assert_eq!(
            world.query(&format!(
                "SELECT state || '/' || ifnull(failure_reason, '') FROM attempts WHERE attempt_id='{first}'"
            ))?,
            "STARTING/",
            "{agent} {case}: not ended yet when its input is rejected: {}",
            dump(&world, &recording, &ids)
        );
        // What the end says is read once it is there.
        faults.end.open();
        world
            .wait(
                &format!("SELECT state FROM attempts WHERE attempt_id='{first}'"),
                "FAILED",
                WAIT,
            )
            .map_err(|e| format!("{agent} {case}: {e}\n{}", dump(&world, &recording, &ids)))?;
        let failure = world.query(&format!(
            "SELECT failure_reason FROM attempts WHERE attempt_id='{first}'"
        ))?;
        assert!(
            failure.contains(want),
            "{agent} {case}: the attempt ended on it: {failure}"
        );
        // The user block stays.
        own_blocks(&world, &[&large_id])?;
        assert!(host.stop(), "the host stopped");
    }
    Ok(case.done()?)
}

/// The owner on the two paths a test can end without stopping its host itself (DC-ATTACH-HOST's two red cases):
/// after a panic and after an `Err`, the project is free at once (the stop ran in `Drop`, awaited), so the next
/// host starts without waiting for a lock a winding-down host would still hold.
#[test]
fn a_panic_or_an_error_after_the_host_started_leaves_the_project_free_after_the_owner_drops() -> R {
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5h-owner")?;
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R<()> {
        let host = Owner::start(&runtime, config(&world))?;
        let _ = host.host().port;
        panic!("after the host started");
    }));
    assert!(panicked.is_err(), "the path panics");
    let started = std::time::Instant::now();
    let mut host = Owner::start(&runtime, config(&world))?;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the next start waited {:?}: the stopped host still held the project",
        started.elapsed()
    );
    assert!(host.stop(), "the host stopped");
    let failed: R<()> = (|| {
        let host = Owner::start(&runtime, config(&world))?;
        let _ = host.host().port;
        Err("after the host started".into())
    })();
    assert_eq!(
        failed.unwrap_err().to_string(),
        "after the host started",
        "the path returns Err"
    );
    let mut host = Owner::start(&runtime, config(&world))?;
    assert!(host.stop(), "the host stopped");
    Ok(())
}

#[test]
fn test_015_03_two_inputs_with_the_same_text_keep_two_blocks_and_a_replayed_input_id_keeps_one() -> R
{
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "two_inputs_with_the_same_text_keep_two_blocks_and_a_replayed_input_id_keeps_one",
        "product",
    );
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5h-duplicates")?;
    let mut host = Owner::start(&runtime, config(&world))?;
    // Over the public copy's 16 KiB inline limit, so each input has a segment of its own.
    let text = "the same text, twice\n".repeat(1000);
    assert!(text.len() > 16 * KIB);
    let request = |key: &str, revision: i64| {
        json!({
            "schema_version": "1.0", "command_id": format!("c-{key}"), "idempotency_key": format!("k-{key}"),
            "run_id": "R", "expected_revision": revision, "kind": "SendInput",
            "payload": {"text": text, "target_role": null, "input_kind": "REPLY"}
        })
    };
    let (status, first, a) = post_command(&runtime, &world, host.host(), |rev| request("a", rev))?;
    assert_eq!(status, 202, "{first}");
    let (status, second, _b) =
        post_command(&runtime, &world, host.host(), |rev| request("b", rev))?;
    assert_eq!(status, 202, "{second}");
    // Two inputs with the same text: two user blocks, two segments (not deduplicated by content).
    let [a_id, b_id] = ["c-a", "c-b"].map(|c| hoh_core::ids::child_id(c, "input"));
    own_blocks(&world, &[&a_id, &b_id])?;
    let segments =
        world.query("SELECT count(*) FROM public_segments WHERE input_id IS NOT NULL")?;
    assert_eq!(segments, "2", "one segment per input, same bytes allowed");
    assert_eq!(world.query("SELECT count(*) FROM input_queue")?, "2");
    // Reopen: a new host on the same store, the same request replayed (same idempotency key, same bytes).
    assert!(host.stop(), "the first host stopped");
    let mut host = Owner::start(&runtime, config(&world))?;
    // The same bytes as the first acceptance, at its own (now stale) revision: a replay, not a new command.
    let (status, replayed) =
        runtime.block_on(asked(host.host(), "POST", "/v1/commands", Some(&a)))?;
    assert_eq!(status, 202, "{replayed}");
    assert_eq!(
        replayed, first,
        "the replay is the first answer, byte for byte"
    );
    // The replayed input_id adds no block.
    own_blocks(&world, &[&a_id, &b_id])?;
    assert_eq!(
        world.query("SELECT count(*) FROM public_segments WHERE input_id IS NOT NULL")?,
        "2",
        "no second segment for the replayed input"
    );
    assert_eq!(world.query("SELECT count(*) FROM input_queue")?, "2");
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

// ---------------------------------------------------------------------------------------------
// The paste clauses in the client's own terminal (M4-T07 S5a's bodies, S5b).

fn terminal<T>(result: pty::R<T>) -> R<T> {
    result.map_err(|e| e.to_string().into())
}

#[test]
fn test_015_03_paste_of_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "paste_of_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused",
        "product",
    );
    keyboard::transport::clear_active();
    terminal(keyboard::paste::s5_paste_final_body_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused())?;
    Ok(case.done()?)
}

#[test]
fn test_015_03_paste_split_at_utf8_crlf_and_marker_boundaries() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "paste_split_at_utf8_crlf_and_marker_boundaries",
        "product",
    );
    keyboard::transport::clear_active();
    terminal(keyboard::paste::s5_paste_split_at_utf8_crlf_and_marker_boundaries())?;
    Ok(case.done()?)
}

#[test]
fn test_015_03_unfinished_paste_then_signal_exits_without_sending() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "unfinished_paste_then_signal_exits_without_sending",
        "product",
    );
    keyboard::transport::clear_active();
    terminal(keyboard::paste::s5_unfinished_paste_then_signal_exits_without_sending())?;
    Ok(case.done()?)
}

#[test]
fn test_015_03_unfinished_64_mib_paste_holds_at_most_the_limit() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "unfinished_64_mib_paste_holds_at_most_the_limit",
        "product",
    );
    keyboard::transport::clear_active();
    terminal(keyboard::paste::s5_unfinished_64_mib_paste_holds_at_most_the_limit())?;
    Ok(case.done()?)
}

#[test]
fn test_015_03_legal_paste_ctrl_c_and_slash_are_data() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "legal_paste_ctrl_c_and_slash_are_data",
        "product",
    );
    keyboard::transport::clear_active();
    terminal(keyboard::paste::s5_legal_paste_ctrl_c_and_slash_are_data())?;
    Ok(case.done()?)
}

// ---------------------------------------------------------------------------------------------
// What the client shows and exports of an accepted text, and what a refused request leaves (S5b).

use keyboard::blocks::{Reader, Refusing, numbered, read_through};

/// The user block of command `c-<key>`.
fn user_block(key: &str) -> String {
    let input = hoh_core::ids::child_id(&format!("c-{key}"), "input");
    hoh_core::ids::child_id(&input, "public")
}

/// The project has a commit whose ignore rule covers `.hoh/` (an export asks for it).
fn ignore_state(world: &world::World) -> R {
    std::fs::write(world.project().join(".gitignore"), ".hoh/\n")?;
    terminal(world.git(&["init", "-q"]))?;
    Ok(())
}

/// The reader's own judge: a row shown twice is one too many also where one page ends and the next begins, and a row that
/// is missing there, or a second one after the end, is seen too (T07S5B-R-200).
#[test]
fn s5b_a_row_twice_across_two_pages_is_seen() {
    let text = numbered(KIB);
    let rows: Vec<String> = text.lines().map(str::to_owned).collect();
    let n = rows.len();
    let read = |pages: &[&[String]], after: &[String]| {
        let pages: Vec<Vec<String>> = pages.iter().map(|p| p.to_vec()).collect();
        read_through(&pages, after, n).map_err(|e| e.to_string())
    };
    let end = &rows[n - 1..];
    assert_eq!(read(&[&rows], end).as_ref(), Ok(&text));
    assert_eq!(read(&[&rows[..2], &rows[2..]], end).as_ref(), Ok(&text));
    for (what, pages, after) in [
        (
            "a row twice across two pages",
            [&rows[..2], &rows[1..]],
            end,
        ),
        ("a row missing between them", [&rows[..2], &rows[3..]], end),
        ("the first page again", [&rows[..2], &rows[..2]], end),
        (
            "two rows after the end",
            [&rows[..2], &rows[2..]],
            &rows[n - 2..],
        ),
        ("nothing after the end", [&rows[..2], &rows[2..]], &[]),
    ] {
        assert!(read(&pages, after).is_err(), "{what} passed");
    }
}

/// The view's blocks hold `id` once, its fullscreen text is `text`, and so are the bytes `y` writes.
fn shows(reader: &mut Reader, id: &str, text: &str, what: &str) -> R {
    let blocks = terminal(reader.blocks())?;
    assert_eq!(
        blocks.iter().filter(|b| *b == id).count(),
        1,
        "{what}: {id} once in {blocks:?}"
    );
    let shown = terminal(reader.text(id, text.lines().count()))?;
    assert_eq!(
        (shown.len(), sha256(shown.as_bytes())),
        (text.len(), sha256(text.as_bytes())),
        "{what}: the expanded block is the accepted text (bytes, sha256)"
    );
    let copy = terminal(reader.export(id, &sha256(text.as_bytes())))?;
    assert!(copy == text.as_bytes(), "{what}: the export's bytes");
    Ok(())
}

/// The user blocks among the view's, in its order.
fn users_in(world: &world::World, reader: &mut Reader) -> R<Vec<String>> {
    Ok(terminal(reader.blocks())?
        .into_iter()
        .filter(|id| {
            world
                .query(&format!(
                    "SELECT count(*) FROM events WHERE kind='public.message' AND \
                     json_extract(payload_json,'$.block_id')='{id}'"
                ))
                .is_ok_and(|n| n != "0")
        })
        .collect())
}

/// The Workspace and the developer's Focus each hold the user blocks of commands `c-<key>`, those and once each, and
/// export each one's own text (the tests of [`shows`] read such texts on the screen).
fn both_views(world: &world::World, label: &str, texts: &[(&str, &str)]) -> R {
    let want: Vec<String> = texts.iter().map(|(key, _)| user_block(key)).collect();
    let mut reader = terminal(Reader::open(world, "R", label))?;
    terminal(reader.list())?;
    for view in ["workspace", "focus"] {
        if view == "focus" {
            terminal(reader.focus("developer"))?;
        }
        assert_eq!(users_in(world, &mut reader)?, want, "{view}");
        for (key, text) in texts {
            let copy = terminal(reader.export(&user_block(key), &sha256(text.as_bytes())))?;
            assert!(copy == text.as_bytes(), "{view} {key}: the export's bytes");
        }
    }
    terminal(reader.close())
}

/// A running attempt of `agent` that got a 1 MiB text as a file reference: the world, its host and the text.
fn delivered_by_file<'a>(
    runtime: &'a tokio::runtime::Runtime,
    name: &str,
    agent: &str,
) -> R<(world::World, Owner<'a>, Arc<RecordingAgent>, String)> {
    let (world, host, recording) = running_attempt(runtime, name, agent, None, None)?;
    ignore_state(&world)?;
    let text = numbered(MIB);
    let (status, body) = post_input(runtime, &world, host.host(), |rev| {
        send_input("file", &text, Some("developer"), rev)
    })?;
    assert_eq!(status, 202, "{agent}: {body}");
    world.wait("SELECT state FROM input_queue", "DELIVERED", WAIT)?;
    let steers = recording.steers();
    assert_eq!(steers.len(), 1, "{agent}");
    // The adapter got a short reference.
    reference_reads(&world, &steers[0].0, &steers[0].1, &text)?;
    Ok((world, host, recording, text))
}

#[test]
fn test_015_03_workspace_expands_the_accepted_text_of_a_file_delivery_for_each_adapter() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "workspace_expands_the_accepted_text_of_a_file_delivery_for_each_adapter",
        "product",
    );
    for agent in ["claude", "codex", "pi"] {
        let runtime = runtime()?;
        let (world, mut host, recording, text) = delivered_by_file(&runtime, "s5b-ws", agent)?;
        let _cleanup = Cleanup(recording);
        let mut reader = terminal(Reader::open(&world, "R", "s5b-workspace"))?;
        terminal(reader.list())?;
        shows(&mut reader, &user_block("file"), &text, agent)?;
        terminal(reader.close())?;
        assert!(host.stop(), "the host stopped");
    }
    Ok(case.done()?)
}

#[test]
fn test_015_03_focus_expands_the_accepted_text_of_a_file_delivery_for_each_adapter() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "focus_expands_the_accepted_text_of_a_file_delivery_for_each_adapter",
        "product",
    );
    for agent in ["claude", "codex", "pi"] {
        let runtime = runtime()?;
        let (world, mut host, recording, text) = delivered_by_file(&runtime, "s5b-focus", agent)?;
        let _cleanup = Cleanup(recording);
        let mut reader = terminal(Reader::open(&world, "R", "s5b-focus"))?;
        terminal(reader.focus("developer"))?;
        shows(&mut reader, &user_block("file"), &text, agent)?;
        terminal(reader.close())?;
        assert!(host.stop(), "the host stopped");
    }
    Ok(case.done()?)
}

/// Every page of `attempt`'s timeline at `h` as the client's Focus asks for it, `limit` blocks a page, newest first: the
/// answers' items.
fn attempt_pages(
    runtime: &tokio::runtime::Runtime,
    host: &Host,
    attempt: &str,
    h: i64,
    limit: usize,
) -> R<Vec<Value>> {
    let mut query = hoh_client::focus::FocusQuery::for_attempt(
        "R",
        "developer",
        1,
        attempt,
        Some("sd".to_owned()),
    );
    query.limit = limit;
    let (mut cursor, mut pages): (Option<String>, Vec<Value>) = (None, Vec::new());
    loop {
        let path = format!("{}&order=desc", query.path(Some(h), cursor.as_deref()));
        let (status, page) = runtime.block_on(asked(host, "GET", &path, None))?;
        assert_eq!(status, 200, "{path}: {page}");
        assert_eq!(page["watermark"], h, "{path}");
        pages.push(page["items"].clone());
        assert!(pages.len() < 200, "no end: {path}");
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            return Ok(pages);
        }
    }
}

/// The block ids of the user's texts in [`attempt_pages`]' answer, in the order of their seq.
fn texts_of(pages: &[Value]) -> Vec<String> {
    let mut rows: Vec<(i64, String)> = pages
        .iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter(|b| b["kind"] == "public.message")
        .filter_map(|b| Some((b["seq"].as_i64()?, b["block_id"].as_str()?.to_owned())))
        .collect();
    rows.sort_unstable();
    rows.into_iter().map(|(_, id)| id).collect()
}

/// S5B-F1: at an H below its delivery a text is in the role's timeline only; from its delivery on it is in its
/// Attempt's, once, and every page at an H is the same after a later delivery, and after a rebuild of the index.
#[cfg(debug_assertions)] // the rebuild is a debug seam
#[test]
fn test_015_03_an_attempts_timeline_has_a_text_from_its_delivery_on_and_keeps_its_pages() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "an_attempts_timeline_has_a_text_from_its_delivery_on_and_keeps_its_pages",
        "product",
    );
    let runtime = runtime()?;
    let hold = Arc::new(HoldDelivery::default());
    let (world, mut host, recording) =
        running_attempt(&runtime, "s5b2-h", "claude", None, Some(hold.clone()))?;
    let _cleanup = Cleanup(recording);
    let _release = ReleaseOnDrop(hold.clone());
    let attempt = world.query("SELECT attempt_id FROM attempts WHERE task_id='T1'")?;
    // The developer's serial delivery loop stays behind the first text's committed delivery, so the second is QUEUED.
    hold.arm(hoh_core::ids::child_id("c-a", "input"));
    for key in ["a", "b"] {
        let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
            send_input(key, "the same text", Some("developer"), rev)
        })?;
        assert_eq!(status, 202, "{body}");
        if key == "a" {
            hold.wait_entered(WAIT)?;
        }
    }
    let max = || -> R<i64> { Ok(world.query("SELECT max(seq) FROM events")?.parse()?) };
    let seq = |kind: &str, key: &str| -> R<i64> {
        let input = hoh_core::ids::child_id(&format!("c-{key}"), "input");
        Ok(world
            .query(&format!(
                "SELECT seq FROM events WHERE kind='{kind}' AND json_extract(payload_json,'$.input_id')='{input}'"
            ))?
            .parse()?)
    };
    let delivered_a = seq("input.delivered", "a")?;
    let queued_b = max()?;
    assert_eq!(
        world.query("SELECT count(*) FROM input_queue WHERE state='QUEUED'")?,
        "1"
    );
    let at = |h: i64| attempt_pages(&runtime, host.host(), &attempt, h, 1);
    assert_eq!(texts_of(&at(delivered_a - 1)?), [] as [String; 0]);
    let first = at(queued_b)?;
    assert_eq!(texts_of(&first), [user_block("a")], "b is queued");
    hold.release();
    world.wait(
        "SELECT count(*) FROM input_queue WHERE state='DELIVERED'",
        "2",
        WAIT,
    )?;
    let delivered_b = seq("input.delivered", "b")?;
    let both = at(delivered_b)?;
    assert_eq!(texts_of(&both), [user_block("a"), user_block("b")]);
    for item in both.iter().filter_map(Value::as_array).flatten() {
        assert_eq!(item["attempt_id"], attempt.as_str(), "{item}");
    }
    assert_eq!(at(queued_b)?, first, "the same H after a later delivery");
    let rebuilt = runtime.block_on(host.host().store().debug_rebuild_ui_index(true))?;
    assert!(rebuilt.index_ready, "{rebuilt:?}");
    assert_eq!(at(queued_b)?, first, "the same H after a rebuild");
    assert_eq!(at(delivered_b)?, both, "the same H after a rebuild");
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

/// S5B-F1: an open Focus gets each text when it is delivered to its Attempt, once, as a reopened one shows it. The
/// recording agent writes nothing, so no other event of the Attempt can bring the block.
#[test]
fn test_015_03_an_open_focus_gets_each_delivered_text_once_as_a_reopened_one_shows_it() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "an_open_focus_gets_each_delivered_text_once_as_a_reopened_one_shows_it",
        "product",
    );
    let runtime = runtime()?;
    let (world, mut host, recording) =
        running_attempt(&runtime, "s5b2-live", "claude", None, None)?;
    let _cleanup = Cleanup(recording);
    ignore_state(&world)?;
    let mut reader = terminal(Reader::open(&world, "R", "s5b2-live"))?;
    terminal(reader.focus("developer"))?;
    // Two inputs of one text, over the inline limit of the public copy: a block's row names its kind until it is
    // expanded.
    let text = numbered(20 * KIB);
    let shown = |rows: &[String]| -> Vec<String> {
        rows.iter()
            .filter(|row| row.contains("public.message"))
            .map(|row| row.trim_start_matches("> ").to_owned())
            .collect()
    };
    let (mut want, mut live) = (Vec::new(), Vec::new());
    for (n, key) in ["one", "two"].into_iter().enumerate() {
        let (status, body) = post_input(&runtime, &world, host.host(), |rev| {
            send_input(key, &text, Some("developer"), rev)
        })?;
        assert_eq!(status, 202, "{body}");
        world.wait(
            "SELECT count(*) FROM input_queue WHERE state='DELIVERED'",
            &(n + 1).to_string(),
            WAIT,
        )?;
        want.push(user_block(key));
        live = shown(&terminal(
            reader.until(&format!("the live block of {key}"), |rows| {
                shown(rows).len() == n + 1
            }),
        )?);
        assert_eq!(terminal(reader.blocks())?, want, "live, after {key}");
    }
    for key in ["one", "two"] {
        shows(&mut reader, &user_block(key), &text, "live")?;
    }
    terminal(reader.close())?;
    let mut reader = terminal(Reader::open(&world, "R", "s5b2-reopened"))?;
    terminal(reader.focus("developer"))?;
    let rows = terminal(reader.until("the reopened blocks", |rows| shown(rows).len() == 2))?;
    assert_eq!(shown(&rows), live, "the live Focus's own rows");
    assert_eq!(terminal(reader.blocks())?, want, "reopened");
    terminal(reader.close())?;
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

#[test]
fn test_015_03_the_same_text_twice_is_two_blocks_in_workspace_and_focus_and_a_replay_adds_none() -> R
{
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "the_same_text_twice_is_two_blocks_in_workspace_and_focus_and_a_replay_adds_none",
        "product",
    );
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5b-twice")?;
    ignore_state(&world)?;
    let mut host = Owner::start(&runtime, config(&world))?;
    // Over the 16 KiB inline limit: each input has a segment of its own, of the same bytes.
    let text = numbered(20 * KIB);
    let request = |key: &str, rev: i64| {
        let mut body = send_input(key, &text, Some("cto"), rev);
        body["payload"]["input_kind"] = json!("REPLY");
        body
    };
    let (status, first, sent) =
        post_command(&runtime, &world, host.host(), |rev| request("a", rev))?;
    assert_eq!(status, 202, "{first}");
    let (status, second, _) = post_command(&runtime, &world, host.host(), |rev| request("b", rev))?;
    assert_eq!(status, 202, "{second}");
    for round in ["first", "reopened"] {
        if round == "reopened" {
            assert!(host.stop(), "the first host stopped");
            host = Owner::start(&runtime, config(&world))?;
            let (status, replayed) =
                runtime.block_on(asked(host.host(), "POST", "/v1/commands", Some(&sent)))?;
            assert_eq!((status, &replayed), (202, &first), "the replay's answer");
        }
        let mut reader = terminal(Reader::open(&world, "R", &format!("s5b-twice-{round}")))?;
        terminal(reader.list())?;
        for view in ["workspace", "focus"] {
            if view == "focus" {
                terminal(reader.focus("cto"))?;
            }
            let what = format!("{round} {view}");
            let users = users_in(&world, &mut reader)?;
            assert_eq!(users, [user_block("a"), user_block("b")], "{what}");
            for key in ["a", "b"] {
                shows(&mut reader, &user_block(key), &text, &what)?;
            }
        }
        terminal(reader.close())?;
    }
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

#[test]
fn test_015_03_equal_segments_at_two_offsets_are_shown_and_exported_by_offset() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "equal_segments_at_two_offsets_are_shown_and_exported_by_offset",
        "product",
    );
    use hoh_core::public_output::{PublicKind, PublicPart};
    let runtime = runtime()?;
    let world = seeded_developer_world(&runtime, "s5b-offsets", "claude")?;
    ignore_state(&world)?;
    let mut host = Owner::start(&runtime, config(&world))?;
    runtime.block_on(
        host.host()
            .store()
            .create_attempt(hoh_core::persistence::NewAttempt {
                attempt_id: "A1".into(),
                task_id: "T1".into(),
                session_id: Some("sd".into()),
                role_epoch: 1,
                host_epoch: 1,
                config_revision: 1,
                agent: None,
            }),
    )?;
    // One block of four segments: the first and the third have the same bytes, and no other order of them, reversed or
    // by content, gives this text. Each is over the 16 KiB inline limit, so each is a sealed object.
    let same = format!("{}\n", numbered(18 * KIB));
    let middle = same.replace("L0000", "L0009");
    let last = same.replace("L0000", "L0005");
    let segments = [&same, &middle, &same, &last];
    // Each segment's own offset and digest, in their order.
    let mut offset = 0;
    let placed: Vec<Value> = segments
        .iter()
        .map(|text| {
            let row = json!({"at": offset, "sha256": sha256(text.as_bytes())});
            offset += text.len();
            row
        })
        .collect();
    let part = |n: usize| {
        let offset = segments[..n].iter().map(|s| s.len() as u64).sum();
        PublicPart {
            native_stream: "claude".into(),
            native_item_id: "m1".into(),
            part: n as u64,
            received_offset: offset,
            block_key: "m1".into(),
            stream: "text".into(),
            first_offset: offset,
            kind: PublicKind::Message,
            speaker: Some("assistant".into()),
            name: None,
            text: segments[n].clone(),
            activity: None,
            model: None,
            usage: None,
            redacted: false,
            complete: n + 1 == segments.len(),
            frame_kind: None,
            count: None,
            input_id: None,
            withheld_bytes: None,
        }
    };
    let record = |host: &Owner| -> R {
        for n in 0..segments.len() {
            runtime.block_on(host.host().store().record_public("A1", 1, part(n)))?;
        }
        Ok(())
    };
    record(&host)?;
    let id = PublicPart::block_id("A1", "claude", "m1");
    let facts = |what: &str| -> R {
        for sql in [
            "SELECT json_extract(payload_json,'$.first_offset') AS at, json_extract(payload_json,'$.sha256') AS sha256 \
             FROM events WHERE kind='public.message' ORDER BY seq",
            "SELECT first_offset AS at, sha256 FROM public_segments ORDER BY first_offset",
        ] {
            assert_eq!(terminal(world.rows(sql))?, placed, "{what}: {sql}");
        }
        // The two equal ones share their object; the others have their own.
        let objects = terminal(
            world.rows("SELECT artifact_id AS id FROM public_segments ORDER BY first_offset"),
        )?;
        let first = |n: usize| objects.iter().position(|o| *o == objects[n]);
        assert_eq!(
            [first(0), first(1), first(2), first(3)],
            [Some(0), Some(1), Some(0), Some(3)],
            "{what}: {objects:?}"
        );
        Ok(())
    };
    let whole = segments.map(String::as_str).concat();
    for round in ["first", "reopened"] {
        if round == "reopened" {
            assert!(host.stop(), "the first host stopped");
            host = Owner::start(&runtime, config(&world))?;
            // The same native identities and offsets again.
            record(&host)?;
        }
        facts(round)?;
        let mut reader = terminal(Reader::open(&world, "R", &format!("s5b-offsets-{round}")))?;
        terminal(reader.list())?;
        for view in ["workspace", "focus"] {
            if view == "focus" {
                terminal(reader.focus("developer"))?;
            }
            let what = format!("{round} {view}");
            let blocks = terminal(reader.blocks())?;
            assert_eq!(blocks.iter().filter(|b| **b == id).count(), 1, "{what}");
            let rows = terminal(reader.one_page(&id))?;
            let mut shown = rows.as_slice();
            for (n, text) in segments.iter().enumerate() {
                let (these, rest) = shown.split_at(text.lines().count().min(shown.len()));
                assert!(
                    these.iter().eq(text.lines()),
                    "{what}: segment {n} is not at its place"
                );
                shown = rest;
            }
            assert_eq!(
                shown,
                [] as [String; 0],
                "{what}: rows after the last segment"
            );
            let copy = terminal(reader.export(&id, &sha256(whole.as_bytes())))?;
            assert!(copy == whole.as_bytes(), "{what}: the export's bytes");
        }
        terminal(reader.close())?;
    }
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

/// The client cannot make a request over the limits itself (its editor stops at 1 MiB): a relay on the host's socket
/// makes its own requests that large, the real host refuses them, and the client handles the real 400.
#[test]
fn test_015_03_a_refused_request_keeps_the_draft_and_writes_nothing() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "a_refused_request_keeps_the_draft_and_writes_nothing",
        "product",
    );
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5b-refused")?;
    let mut host = Owner::start(&runtime, config(&world))?;
    let relay = terminal(Refusing::new(&world))?;
    let mut reader = terminal(Reader::open(&world, "R", "s5b-refused"))?;
    let before = counts(&world)?;
    let draft = "甲乙 the draft";
    terminal(reader.key(draft.as_bytes()))?;
    terminal(reader.key(b"\r"))?;
    let refused = terminal(relay.wait(1))?;
    assert_eq!(
        (refused.kind.as_str(), refused.bytes, refused.status),
        ("SendInput", 8 * MIB + 1, 400),
        "{refused:?}"
    );
    assert_eq!(refused.answer, too_large(NOT_READ));
    terminal(reader.until("the refusal", |rows| {
        rows.iter().any(|r| r.contains("BAD_REQUEST"))
    }))?;
    assert_eq!(terminal(reader.draft())?, draft, "over 8 MiB");
    assert_eq!(counts(&world)?, before, "no command or event row");
    // The same draft goes through once the request is its own size again.
    relay.arm(false);
    terminal(reader.key(b"\r"))?;
    assert_eq!(terminal(relay.wait(2))?.status, 202);
    world.wait("SELECT count(*) FROM input_queue", "1", WAIT)?;
    assert_eq!(
        world.query("SELECT json_extract(payload_json,'$.text') FROM input_queue")?,
        draft
    );
    let end = std::time::Instant::now() + WAIT;
    while !terminal(reader.draft())?.is_empty() {
        assert!(std::time::Instant::now() < end, "the accepted draft stays");
        std::thread::sleep(Duration::from_millis(20));
    }
    // A PauseRun of the client's own at 3 MiB; the draft is typed while its answer is held.
    relay.arm(true);
    relay.hold(true);
    let before = counts(&world)?;
    terminal(reader.pause())?;
    let refused = terminal(relay.wait(3))?;
    assert_eq!(
        (refused.kind.as_str(), refused.bytes, refused.status),
        ("PauseRun", 3 * MIB, 400),
        "{refused:?}"
    );
    assert_eq!(refused.answer, too_large(KIND_TOO_LARGE));
    terminal(reader.key(draft.as_bytes()))?;
    relay.hold(false);
    terminal(reader.until("the control's refusal", |rows| {
        rows.iter()
            .any(|r| r.contains("PauseRun") && r.contains("BAD_REQUEST"))
    }))?;
    assert_eq!(terminal(reader.draft())?, draft, "3 MiB");
    assert_eq!(counts(&world)?, before, "no command or event row");
    assert_eq!(
        world.query("SELECT state FROM runs WHERE run_id='R'")?,
        "RUNNING"
    );
    terminal(reader.close())?;
    drop(relay);
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

// ---------------------------------------------------------------------------------------------
// The session of a delivered text, and the text sent from this very terminal (S5b review 1).

/// Two texts to the developer of `run`, accepted over HTTP and taken by the start of `attempt`, a new Attempt of
/// `task` in session `sd`, which runs then.
#[cfg(debug_assertions)]
fn two_texts_delivered(
    runtime: &tokio::runtime::Runtime,
    world: &world::World,
    host: &Host,
    (run, task, attempt): (&str, &str, &str),
) -> R {
    use hoh_core::lifecycle::AttemptState::{Prepared, Running, Starting};
    use hoh_core::persistence::{InputRouting, NewAttempt};
    for n in 0..2 {
        let revision = world.query(&format!("SELECT revision FROM runs WHERE run_id='{run}'"))?;
        let mut body = send_input(
            &format!("{run}-{n}"),
            &format!("text {n} of {run}"),
            Some("developer"),
            revision.parse()?,
        );
        body["run_id"] = json!(run);
        let (status, answer) =
            runtime.block_on(asked(host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{answer}");
    }
    let store = host.store();
    runtime.block_on(store.create_attempt(NewAttempt {
        attempt_id: attempt.into(),
        task_id: task.into(),
        session_id: Some("sd".into()),
        role_epoch: 1,
        host_epoch: 1,
        config_revision: 1,
        agent: None,
    }))?;
    attempt_moves(runtime, host, attempt, (Prepared, Starting), None)?;
    let taken = runtime.block_on(store.route_input(InputRouting::Take {
        attempt: attempt.into(),
    }))?;
    assert_eq!(taken.inputs.len(), 2, "{run}");
    attempt_moves(runtime, host, attempt, (Starting, Running), None)
}

/// The store's own move of `attempt`, with the session it names, if any.
#[cfg(debug_assertions)]
fn attempt_moves(
    runtime: &tokio::runtime::Runtime,
    host: &Host,
    attempt: &str,
    (from, to): (
        hoh_core::lifecycle::AttemptState,
        hoh_core::lifecycle::AttemptState,
    ),
    session: Option<&str>,
) -> R {
    use hoh_core::persistence::{AttemptFacts, AttemptMove};
    let started = to == hoh_core::lifecycle::AttemptState::Starting;
    runtime.block_on(host.store().move_attempt(AttemptMove {
        attempt_id: attempt.into(),
        from,
        to,
        facts: AttemptFacts {
            session_id: session.map(str::to_owned),
            started_at: started.then(|| "2026-12-01T00:00:00Z".to_owned()),
            ..Default::default()
        },
    }))?;
    Ok(())
}

/// What the session's timeline of `run` (of the project without one) and `attempt` holds at `h`, read one block a page.
#[cfg(debug_assertions)]
fn session_blocks(
    host: &Host,
    run: Option<&str>,
    attempt: Option<&str>,
    session: &str,
    h: i64,
) -> R<Vec<(i64, String)>> {
    use hoh_core::persistence::TimelineFilter;
    let (mut found, mut cursor) = (Vec::new(), None);
    let route = run.map_or("project_timeline", |_| "run_timeline");
    for _ in 0..64 {
        let filter = TimelineFilter {
            level: Some(hoh_core::kinds::Layer::Agent),
            run_id: run.map(str::to_owned),
            attempt_id: attempt.map(str::to_owned),
            session_id: Some(session.to_owned()),
            watermark: Some(h),
            limit: 1,
            cursor: cursor.take(),
            ..Default::default()
        };
        let page = host
            .store()
            .reader()?
            .timeline_page(route, &filter)
            .map_err(|e| format!("{e:?}"))?;
        for item in &page.items {
            assert_eq!(item.session_id.as_deref(), Some(session), "{}", item.seq);
            found.push((item.seq, item.block_id.clone()));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(found);
        }
    }
    Err("the session's pages do not end".into())
}

/// S5B R-100: the session of a delivered text is the one the index names at H. The Attempt's session column names
/// another one later; every page at H stays, before and after a rebuild of the index.
#[cfg(debug_assertions)] // the rebuild is a debug seam
#[test]
fn test_015_03_a_later_session_of_an_attempt_moves_no_delivered_text_at_its_h() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "a_later_session_of_an_attempt_moves_no_delivered_text_at_its_h",
        "product",
    );
    use hoh_core::lifecycle::AttemptState::{Running, Settled};
    let runtime = runtime()?;
    let world = seeded_developer_world(&runtime, "s5b3-later", "claude")?;
    seed(
        &world.project(),
        "UPDATE tasks SET writer=0 WHERE task_id='T1';
         INSERT INTO sessions VALUES('sd2','claude','developer',NULL,NULL,'1','{}');",
    )?;
    let mut host = Owner::start(&runtime, config(&world))?;
    two_texts_delivered(&runtime, &world, host.host(), ("R", "T1", "A1"))?;
    let h = host.host().store().reader()?.max_seq()?;
    let pages = |host: &Owner, session: &str| {
        session_blocks(host.host(), Some("R"), Some("A1"), session, h)
    };
    let before = pages(&host, "sd")?;
    for n in 0..2 {
        let id = user_block(&format!("R-{n}"));
        assert_eq!(before.iter().filter(|b| b.1 == id).count(), 1, "{before:?}");
    }
    attempt_moves(&runtime, host.host(), "A1", (Running, Settled), Some("sd2"))?;
    for round in ["after the move", "after a rebuild"] {
        assert_eq!(pages(&host, "sd")?, before, "{round}");
        assert_eq!(pages(&host, "sd2")?, [], "{round}: named by no fact at H");
        runtime.block_on(host.host().store().debug_rebuild_ui_index(true))?;
    }
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

/// S5B R-102: a session the store holds in two Runs has the texts of both in the project's timeline.
#[cfg(debug_assertions)]
#[test]
fn test_015_03_a_session_of_two_runs_has_the_delivered_texts_of_both() -> R {
    let case = evidence::case(
        "TEST-015-03",
        "host",
        "a_session_of_two_runs_has_the_delivered_texts_of_both",
        "product",
    );
    let runtime = runtime()?;
    let world = seeded_developer_world(&runtime, "s5b3-runs", "claude")?;
    seed(
        &world.project(),
        "UPDATE tasks SET writer=0 WHERE task_id='T1';
         INSERT INTO runs(run_id, project_id,spec_id,state,mode,revision,created_at) VALUES
           ('R2',:p,'s1','RUNNING','AUTO',1,'2026-11-07T00:00:00Z');
         INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES
           ('R2','developer','claude','sd',1,1,'2026-11-22T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,revision,role,writer,created_seq,cost_estimate) VALUES
           ('T2','R2','s1','READY',1,'developer',0,1,1);",
    )?;
    let mut host = Owner::start(&runtime, config(&world))?;
    two_texts_delivered(&runtime, &world, host.host(), ("R", "T1", "A1"))?;
    two_texts_delivered(&runtime, &world, host.host(), ("R2", "T2", "A2"))?;
    let h = host.host().store().reader()?.max_seq()?;
    let mut both = Vec::new();
    for run in ["R", "R2"] {
        let own = session_blocks(host.host(), Some(run), None, "sd", h)?;
        for n in 0..2 {
            let id = user_block(&format!("{run}-{n}"));
            assert_eq!(
                own.iter().filter(|b| b.1 == id).count(),
                1,
                "{run}: {own:?}"
            );
        }
        both.extend(own);
    }
    both.sort_unstable();
    let mut project = session_blocks(host.host(), None, None, "sd", h)?;
    project.sort_unstable();
    assert_eq!(project, both, "the project's timeline of the session");
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

/// S5B R-101 (S5B-F2 on the local path): a text sent from this terminal is, in this terminal, the block that a
/// reopened Workspace and the Focus show: selected, expanded, exported and folded, pinned and settled.
#[test]
fn test_015_03_a_text_sent_from_this_terminal_is_the_block_a_reopened_one_and_the_focus_show() -> R
{
    let case = evidence::case(
        "TEST-015-03",
        "terminal",
        "a_text_sent_from_this_terminal_is_the_block_a_reopened_one_and_the_focus_show",
        "product",
    );
    let runtime = runtime()?;
    let (world, mut host, recording) =
        running_attempt(&runtime, "s5b3-local", "claude", None, None)?;
    let _cleanup = Cleanup(recording);
    ignore_state(&world)?;
    let users = "SELECT group_concat(id, ' ') FROM (SELECT json_extract(payload_json,'$.block_id') id FROM events \
                 WHERE kind='public.message' AND json_extract(payload_json,'$.speaker')='user' ORDER BY seq)";
    // One paste each, below what the terminal's queue takes while the client stands still (`Client::send`).
    let texts = [numbered(3 * KIB), numbered(2 * KIB)];
    let mut live = terminal(Reader::open(&world, "R", "s5b3-live"))?;
    let mut want: Vec<String> = Vec::new();
    for (n, text) in texts.iter().enumerate() {
        let paste = format!("\x1b[200~@developer {text}\x1b[201~");
        terminal(live.key(paste.as_bytes()))?;
        terminal(live.key(b"\r"))?;
        world.wait(
            "SELECT count(*) FROM input_queue WHERE state='DELIVERED'",
            &(n + 1).to_string(),
            WAIT,
        )?;
        want = world.query(users)?.split(' ').map(str::to_owned).collect();
        assert_eq!(want.len(), n + 1);
        terminal(live.until("the accepted text", |rows| {
            rows.iter().any(|row| row.contains("已接受"))
                && rows
                    .iter()
                    .filter(|row| row.contains("你：@developer L000000"))
                    .count()
                    == n + 1
        }))?;
        terminal(live.list())?;
        shows(&mut live, &want[n], text, "sent here, pinned")?;
        terminal(live.key(b"\t"))?;
    }
    let own = |reader: &mut Reader| -> R<Vec<String>> {
        let blocks = terminal(reader.blocks())?;
        Ok(blocks.into_iter().filter(|id| want.contains(id)).collect())
    };
    terminal(live.list())?;
    assert_eq!(own(&mut live)?, want, "sent here");
    shows(&mut live, &want[0], &texts[0], "sent here, settled")?;
    terminal(live.focus("developer"))?;
    let mut reopened = Vec::new();
    for view in ["workspace", "focus"] {
        let mut reader = terminal(Reader::open(&world, "R", &format!("s5b3-{view}")))?;
        if view == "focus" {
            terminal(reader.focus("developer"))?;
        } else {
            terminal(reader.list())?;
        }
        reopened.push(own(&mut reader)?);
        for (id, text) in want.iter().zip(&texts) {
            shows(&mut reader, id, text, &format!("reopened {view}"))?;
        }
        terminal(reader.close())?;
    }
    assert_eq!(reopened, [want.clone(), want.clone()], "reopened");
    assert_eq!(
        own(&mut live)?,
        want,
        "this terminal's Focus after the delivery"
    );
    for (id, text) in want.iter().zip(&texts) {
        shows(&mut live, id, text, "this terminal's Focus")?;
    }
    terminal(live.close())?;
    assert!(host.stop(), "the host stopped");
    Ok(case.done()?)
}

//! M4-T07 S5h: the host half of AC-015-03 (REQ-015, REQ-064; CR-028 §4 "adapter 帧预算", §5's STORAGE_LOW_SPACE):
//! the HTTP request limits of `/v1/commands`, and the delivery chain's inline/file decision on the actual encoded
//! bytes. No TUI file is touched; the PTY and release halves of the AC are another slice's. The product host is real
//! (its store, HTTP, delivery loop); the agents are recording fakes, so every fixture here is product+fake, never
//! live. These tests are self-tests, not acceptance; none is named `test_015_03_*` until the whole AC is proven.
#![allow(dead_code)] // each step uses a part of the helpers
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
mod pty;
mod world;

use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;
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

/// `POST /v1/commands` with `body` over a raw socket, as [`world::exchange`], but one that survives the server
/// answering 400 and closing before the whole body is written (an over-limit request): the response is read even
/// when the write fails.
async fn post_raw(host: &Host, body: String) -> R<(u16, Value)> {
    let port = host.port;
    let token = host.token.clone();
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
    Ok((status, serde_json::from_str(body)?))
}

/// A world with run R RUNNING (the Commander bound to a claude session), its first host stopped: a test starts its
/// own host on it. Sync: each await is driven by its own `block_on`.
fn seeded_world(runtime: &tokio::runtime::Runtime, name: &str) -> R<world::World> {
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
    Ok((
        world.query("SELECT count(*) FROM commands")?,
        world.query("SELECT count(*) FROM events")?,
    ))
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

#[test]
fn an_8_mib_send_input_is_read_to_its_limit_and_one_byte_more_is_400() -> R {
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5h-http-8mib")?;
    let host = runtime.block_on(start_when_free(config(&world)))?;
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
    let (status, body) = runtime.block_on(post_raw(&host, over))?;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "BAD_REQUEST", "{body}");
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
    let (status, body) = runtime.block_on(post_raw(&host, at))?;
    assert_eq!(status, 202, "{body}");
    // One byte over the decoded limit: 400, nothing written.
    let mut one_more = legal.clone();
    one_more["command_id"] = json!("c-8mib-2");
    one_more["idempotency_key"] = json!("k-8mib-2");
    one_more["payload"]["text"] = json!("a".repeat(MIB + 1));
    let after_one = counts(&world)?;
    let (status, body) = runtime.block_on(post_raw(&host, one_more.to_string()))?;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "BAD_REQUEST", "{body}");
    assert_eq!(
        counts(&world)?,
        after_one,
        "a 1 MiB + 1 B text writes nothing"
    );
    runtime.block_on(host.shutdown());
    Ok(())
}

#[test]
fn a_non_send_input_command_padded_with_json_whitespace_to_3_mib_is_400_before_any_write() -> R {
    let runtime = runtime()?;
    let world = seeded_world(&runtime, "s5h-http-3mib")?;
    let host = runtime.block_on(start_when_free(config(&world)))?;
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
    let (status, refused) = runtime.block_on(post_raw(&host, body))?;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(refused["code"], "BAD_REQUEST", "{refused}");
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
    let (status, accepted) = runtime.block_on(post_raw(&host, body))?;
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
    let (status, accepted) = runtime.block_on(post_raw(&host, body))?;
    assert_eq!(status, 202, "{accepted}");
    runtime.block_on(host.shutdown());
    Ok(())
}

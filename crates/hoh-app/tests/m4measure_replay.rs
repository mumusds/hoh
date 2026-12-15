//! M4-T10 S2-B r6 phase A: the proxy's record and replay at the call boundary (DC-T10S2B-OBS r6 Amendment 1 A1.1,
//! A1.2, A1.4, A1.9, A1.10; Amendment 2 B2, B3, B4, B5, B8, B9). Component evidence with a scripted host socket,
//! never gate evidence.
//!
//! Each test runs the plain `m4_measure` example (built once by the cargo running the test, as m4measure_tui.rs does)
//! in its `proxy` role in front of a scripted upstream at `<dir>/.hoh/host.sock`, whose `.hoh/host.json` carries a
//! SYNTHETIC token, then `m4_measure replay` over the proxy's write-out, and reads `replay.json`, the files written and
//! the A1.2 checks (scripts/product/m4measure/proxy_checks.py). No test prints a token value: a failure names the file
//! and the count only.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MS: i64 = 1_000_000;
/// The synthetic token of every test here (never a host's).
const TOKEN: &str = "m4t10-synthetic-token-0123456789abcdef";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn mono_ns() -> i64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    now.tv_sec * 1_000_000_000 + now.tv_nsec
}

/// The plain `m4_measure` example, built once by the cargo running this test (its path from cargo's artifact line).
fn example() -> R<PathBuf> {
    static BUILT: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let out = Command::new(cargo)
                .args([
                    "build",
                    "--workspace",
                    "--locked",
                    "--offline",
                    "--example",
                    "m4_measure",
                    "--message-format=json-render-diagnostics",
                ])
                .current_dir(repository())
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("cargo build --example m4_measure: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "cargo build --example m4_measure: {}\n{}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter(|m| {
                    m["reason"] == "compiler-artifact" && m["target"]["name"] == "m4_measure"
                })
                .find_map(|m| m["executable"].as_str().map(PathBuf::from))
                .ok_or_else(|| "cargo reported no m4_measure executable".to_owned())
        })
        .clone()
        .map_err(Into::into)
}

/// A host socket the test serves itself, in a project whose host.json names `token`.
struct Host {
    dir: tempfile::TempDir,
    listener: UnixListener,
}

impl Host {
    fn start(token: &str) -> R<Host> {
        let dir = tempfile::Builder::new().prefix("m4t10s2b-r6-").tempdir()?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        let listener = UnixListener::bind(dir.path().join(".hoh/host.sock"))?;
        listener.set_nonblocking(true)?;
        std::fs::write(
            dir.path().join(".hoh/host.json"),
            json!({"pid": std::process::id(), "socket": dir.path().join(".hoh/host.sock"), "token": token})
                .to_string(),
        )?;
        std::fs::create_dir(dir.path().join("cap"))?;
        Ok(Host { dir, listener })
    }

    fn project(&self) -> &Path {
        self.dir.path()
    }

    fn cap(&self) -> PathBuf {
        self.dir.path().join("cap")
    }

    /// The host's side of the next connection the proxy makes (blocking, 10 s read timeout), within 10 s.
    fn accept(&self) -> R<UnixStream> {
        let end = mono_ns() + 10_000 * MS;
        loop {
            match self.listener.accept() {
                Ok((host, _)) => {
                    host.set_nonblocking(false)?;
                    host.set_read_timeout(Some(Duration::from_secs(10)))?;
                    return Ok(host);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(mono_ns() < end, "the proxy did not connect within 10 s");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// A client through the proxy (10 s timeouts) and the host's side of its connection.
    fn pair(&self) -> R<(UnixStream, UnixStream)> {
        let client = UnixStream::connect(self.project().join(".hoh/host.sock"))?;
        client.set_read_timeout(Some(Duration::from_secs(10)))?;
        client.set_write_timeout(Some(Duration::from_secs(10)))?;
        let server = self.accept()?;
        Ok((client, server))
    }
}

struct Proxy {
    child: Child,
    cap: PathBuf,
    log: PathBuf,
}

impl Proxy {
    fn start(host: &Host, extra: &[&str]) -> R<Proxy> {
        let ready = host.project().join("proxy-ready.json");
        let log = host.cap().join("proxy.jsonl");
        let mut child = Command::new(example()?)
            .arg("proxy")
            .args(["--project", &host.project().to_string_lossy()])
            .args(["--log", &log.to_string_lossy()])
            .args(["--capture", &host.cap().to_string_lossy()])
            .args([
                "--token-file",
                &host.project().join(".hoh/host.json").to_string_lossy(),
            ])
            .args(["--ready", &ready.to_string_lossy()])
            .args(["--parent", &std::process::id().to_string()])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(host.project().join("proxy.stderr"))?)
            .spawn()?;
        let end = mono_ns() + 20_000 * MS;
        while !ready.exists() {
            if let Some(status) = child.try_wait()? {
                return Err(format!("the proxy ended before it was ready: {status}").into());
            }
            assert!(mono_ns() < end, "the proxy was not ready within 20 s");
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Proxy {
            child,
            cap: host.cap(),
            log,
        })
    }

    /// SIGTERM to the proxy (this test's own child): its exit status.
    fn stop(mut self) -> R<(std::process::ExitStatus, PathBuf, PathBuf)> {
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        )?;
        let status = self.child.wait()?;
        Ok((status, self.cap.clone(), self.log.clone()))
    }
}

/// `m4_measure replay` over the write-out in `cap`: (its exit code, replay.json).
fn replay(cap: &Path, log: &Path) -> R<(i32, Value)> {
    replay_seeded(cap, log, &[])
}

/// The replay with `extra` arguments (`--seed N`: one split for a capture and its mutations).
fn replay_seeded(cap: &Path, log: &Path, extra: &[&str]) -> R<(i32, Value)> {
    let out = Command::new(example()?)
        .args(["replay", "--dir", &cap.to_string_lossy()])
        .args(["--log", &log.to_string_lossy()])
        .args(extra)
        .stdin(Stdio::null())
        .output()?;
    let path = cap.join("replay.json");
    assert!(
        path.exists(),
        "replay wrote no replay.json (exit {:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((
        out.status.code().unwrap_or(-1),
        serde_json::from_slice(&std::fs::read(path)?)?,
    ))
}

/// The A1.2 and B5b checks (scripts/product/m4measure/proxy_checks.py) over the write-out in `cap`: the problems.
fn primitive(cap: &Path) -> R<Vec<String>> {
    let out = Command::new("python3")
        .arg("-c")
        .arg(
            "import json, sys\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')\n\
             import proxy_checks\nprint(json.dumps(proxy_checks.primitive_problems(Path(sys.argv[2]))))",
        )
        .arg(repository())
        .arg(cap)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// The B4 relations (proxy_checks.relation_problems) over a journal: the problems.
fn relations(journal: &Value) -> R<Vec<String>> {
    let mut child = Command::new("python3")
        .arg("-c")
        .arg(
            "import json, sys\nsys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')\nimport proxy_checks\n\
             print(json.dumps(proxy_checks.relation_problems(json.load(sys.stdin))))",
        )
        .arg(repository())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(journal.to_string().as_bytes())?;
    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Every file under `dir` (recursively) that holds `needle`: their names (never the bytes).
fn holders(dir: &Path, needle: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if std::fs::read(&path)
                .is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle))
            {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

fn lines_of<'a>(journal: &'a Value, kind: &str) -> Vec<&'a Value> {
    journal
        .as_array()
        .map(|a| a.iter().filter(|l| l["kind"] == kind).collect())
        .unwrap_or_default()
}

fn int(v: &Value) -> i64 {
    v.as_i64().unwrap_or_else(|| panic!("not an integer: {v}"))
}

fn head(method: &str, path: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {TOKEN}\r\n{extra}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out
}

fn take(s: &mut UnixStream, n: usize) -> R<Vec<u8>> {
    let mut got = vec![0u8; n];
    s.read_exact(&mut got)?;
    Ok(got)
}

/// Poll `s` until its peer closed it (POLLHUP: the proxy's relay ended and dropped its side), within `seconds`.
fn wait_hup(s: &UnixStream, seconds: i64) -> bool {
    let end = mono_ns() + seconds * 1000 * MS;
    while mono_ns() < end {
        let mut fds = [rustix::event::PollFd::new(
            s,
            rustix::event::PollFlags::empty(),
        )];
        let t = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 20_000_000,
        };
        if rustix::event::poll(&mut fds, Some(&t)).is_ok()
            && fds[0].revents().contains(rustix::event::PollFlags::HUP)
        {
            return true;
        }
    }
    false
}

/// The scenario every replay test captures: pipelined requests (a JSON page with its items, a HEAD, a 204), an
/// interim 100 before a length-framed response, a command, a chunked SSE stream with events split across writes and
/// left open at the stop, a close-framed body, a request head split across client writes.
/// Returns each ended response's (items, decoded bytes, wire bytes) as sent.
fn scenario(host: &Host) -> R<Vec<(Value, usize, usize)>> {
    let mut ends = Vec::new();
    // One connection: a JSON page and a HEAD pipelined in one write, a 204 after.
    let (mut client, mut server) = host.pair()?;
    let page = head("GET", "/v1/runs/r1/descriptors?limit=3", "", b"");
    let probe = head("HEAD", "/v1/runs/r1", "", b"");
    client.write_all(&[page.clone(), probe.clone()].concat())?;
    take(&mut server, page.len() + probe.len())?;
    let body = br#"{"items":[{"a":1},{"a":2},{"a":3}],"next":null}"#;
    let mut wire = format!(
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(body);
    ends.push((json!(3), body.len(), wire.len()));
    let head_only =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 999\r\n\r\n";
    ends.push((Value::Null, 0, head_only.len()));
    wire.extend_from_slice(head_only);
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    let gone = head("DELETE", "/v1/runs/r1/x", "", b"");
    client.write_all(&gone)?;
    take(&mut server, gone.len())?;
    let none = b"HTTP/1.1 204 No Content\r\n\r\n";
    ends.push((Value::Null, 0, none.len()));
    server.write_all(none)?;
    assert_eq!(take(&mut client, none.len())?, none);
    drop(client);
    assert!(wait_hup(&server, 10), "the first relay did not end");
    drop(server);
    // A command, its head split across two client writes.
    let (mut client, mut server) = host.pair()?;
    let cmd = head(
        "POST",
        "/v1/commands",
        "Content-Type: application/json\r\n",
        br#"{"kind":"SendInput","command_id":"m4-r6-1","payload":{"text":"hi"}}"#,
    );
    let at = cmd.len() / 3;
    client.write_all(&cmd[..at])?;
    std::thread::sleep(Duration::from_millis(60));
    client.write_all(&cmd[at..])?;
    take(&mut server, cmd.len())?;
    let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
    ends.push((Value::Null, 11, ok.len()));
    server.write_all(ok)?;
    assert_eq!(take(&mut client, ok.len())?, ok);
    drop(client);
    assert!(wait_hup(&server, 10), "the command's relay did not end");
    drop(server);
    // A close-framed body: the host's end of file ends it.
    let (mut client, mut server) = host.pair()?;
    let get = head("GET", "/v1/artifacts/a1", "Range: bytes=0-99\r\n", b"");
    client.write_all(&get)?;
    take(&mut server, get.len())?;
    let close = b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\n\r\nclose-framed body";
    ends.push((Value::Null, 17, close.len()));
    server.write_all(close)?;
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got)?;
    assert_eq!(got, close);
    drop(client);
    // The SSE stream: events split across host writes, open at the stop.
    let (mut client, mut server) = host.pair()?;
    let events = head("GET", "/v1/runs/r1/events?after=5", "", b"");
    client.write_all(&events)?;
    take(&mut server, events.len())?;
    let data = b"id: 6\ndata: {\"payload\":{\"text\":\"one\"}}\n\nid: 7\ndata: {\"payload\":{\"text\":\"two!\"}}\n\n";
    let wire = [
        &b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
        &chunk(&data[..30]),
        &chunk(&data[30..]),
    ]
    .concat();
    for piece in wire.chunks(17) {
        server.write_all(piece)?;
        assert_eq!(take(&mut client, piece.len())?, piece);
    }
    std::mem::forget((client, server));
    Ok(ends)
}

/// A1.1, B4, B9: a real capture replays without divergence, its journal equals the live one byte for byte, the
/// metamorphic check finds no difference, the A1.2 checks and the B4 relations hold; the journal carries B4's facts:
/// the final head's framing and declared length (the interim 100 skipped, its bytes in the response's wire bytes),
/// a HEAD and a 204 with framing none, wire and decoded bytes at each end, the Env's totals at each relay's end and
/// the open SSE stream as unfinished_response.
#[test]
fn t10s2b_r6_a_capture_replays_to_the_live_journal_byte_for_byte() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let sent = scenario(&host)?;
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "the proxy's exit: {status}");
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(code, 0, "{}", rep["verdict"]);
    assert_eq!(rep["verdict"]["valid"], true, "{}", rep["verdict"]);
    assert_eq!(rep["verdict"]["journal_equal"], true);
    assert_eq!(rep["metamorphic"]["differences"], json!([]));
    assert_eq!(
        rep["metamorphic"]["connections"].as_array().map(Vec::len),
        Some(4)
    );
    let live: Vec<Value> = std::fs::read_to_string(&log)?
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rep["journal"], json!(live), "the replay journal differs");
    assert_eq!(primitive(&cap)?, Vec::<String>::new());
    assert_eq!(relations(&rep["journal"])?, Vec::<String>::new());
    let j = &rep["journal"];
    let heads: Vec<(Value, Value, Value)> = lines_of(j, "response")
        .iter()
        .map(|r| {
            (
                r["status"].clone(),
                r["framing"].clone(),
                r["declared_len"].clone(),
            )
        })
        .collect();
    assert_eq!(
        heads,
        vec![
            (json!(200), json!("length"), json!(47)),
            (json!(200), json!("none"), Value::Null),
            (json!(204), json!("none"), Value::Null),
            (json!(200), json!("length"), json!(11)),
            (json!(206), json!("close"), Value::Null),
            (json!(200), json!("chunked"), Value::Null),
        ]
    );
    let ends: Vec<(Value, Value, Value)> = lines_of(j, "body_end")
        .iter()
        .map(|e| {
            (
                e["items"].clone(),
                e["decoded_bytes"].clone(),
                e["wire_bytes"].clone(),
            )
        })
        .collect();
    let sent: Vec<(Value, Value, Value)> = sent
        .into_iter()
        .map(|(items, decoded, wire)| (items, json!(decoded), json!(wire)))
        .collect();
    assert_eq!(ends, sent);
    let relay_ends = lines_of(j, "relay_end");
    assert_eq!(relay_ends.len(), 4);
    let sse = relay_ends[3];
    assert!(int(&sse["unfinished_response"]) > 0, "{sse}");
    assert_eq!(sse["client_written"], sse["unfinished_response"]);
    assert_eq!(lines_of(j, "event").len(), 2);
    Ok(())
}

/// B3: every write-out names its files; none holds the token's bytes.
fn assert_no_token(host: &Host) {
    let found = holders(host.project(), TOKEN.as_bytes());
    let found: Vec<&String> = found
        .iter()
        .filter(|f| !f.ends_with(".hoh/host.json"))
        .collect();
    assert!(found.is_empty(), "the token's bytes are in {found:?}");
}

/// B3: a token header split across two client reads (in its value) is masked; the replay of the masked capture still
/// equals the live journal.
#[test]
fn t10s2b_r6_b3_a_token_header_split_across_reads_is_masked() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let (mut client, mut server) = host.pair()?;
    let raw = head("GET", "/v1/runs", "", b"");
    let at = raw.windows(6).position(|w| w == b"synthe").unwrap() + 3;
    client.write_all(&raw[..at])?;
    take(&mut server, at)?;
    client.write_all(&raw[at..])?;
    take(&mut server, raw.len() - at)?;
    let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 12\r\n\r\n{\"items\":[]}";
    server.write_all(ok)?;
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got)?;
    drop(client);
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "{status}");
    assert_no_token(&host);
    let (_, rep) = replay(&cap, &log)?;
    assert_eq!(rep["verdict"]["valid"], true, "{}", rep["verdict"]);
    assert_eq!(rep["capture"]["token"]["header_values"], 1);
    assert_eq!(sealed_end(&cap)?["token"]["elsewhere"], 0);
    Ok(())
}

/// B3: a lowercase header name is masked as well.
#[test]
fn t10s2b_r6_b3_a_lowercase_token_header_is_masked() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let (mut client, mut server) = host.pair()?;
    let raw = format!("GET /v1/runs HTTP/1.1\r\nhost: localhost\r\nx-hoh-token: {TOKEN}\r\n\r\n");
    client.write_all(raw.as_bytes())?;
    take(&mut server, raw.len())?;
    server.write_all(b"HTTP/1.1 204 No Content\r\n\r\n")?;
    take(&mut client, 27)?;
    drop((client, server));
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "{status}");
    assert_no_token(&host);
    let (_, rep) = replay(&cap, &log)?;
    assert_eq!(rep["verdict"]["valid"], true, "{}", rep["verdict"]);
    assert_eq!(rep["capture"]["token"]["header_values"], 1);
    Ok(())
}

/// B3: a Partial head at the connection's end (its token line cut before its CRLF) is masked to the stream's end;
/// the observation is INVALID only for the upload not delivered (R-406: the proxy's exit), never for the mask.
#[test]
fn t10s2b_r6_b3_a_partial_head_at_the_end_is_masked() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let (mut client, mut server) = host.pair()?;
    let raw = format!("GET /v1/runs HTTP/1.1\r\nX-HoH-Token: {TOKEN}");
    client.write_all(raw.as_bytes())?;
    take(&mut server, raw.len())?;
    drop(client);
    assert!(wait_hup(&server, 10), "the relay did not end");
    drop(server);
    let (status, cap, log) = proxy.stop()?;
    assert!(
        !status.success(),
        "an upload not in complete requests: exit 1"
    );
    assert_no_token(&host);
    let (_, rep) = replay(&cap, &log)?;
    assert_eq!(rep["verdict"]["journal_equal"], true, "{}", rep["verdict"]);
    assert_eq!(rep["capture"]["token"]["header_values"], 1);
    assert_eq!(sealed_end(&cap)?["token"]["elsewhere"], 0);
    let end = lines_of(&rep["journal"], "relay_end")[0];
    assert_eq!(int(&end["unfinished_request"]), i64::try_from(raw.len())?);
    Ok(())
}

/// B3, C1.4: the token in a request body is an occurrence elsewhere: `token_elsewhere`, INVALID, and (Amendment 3
/// C1.4 withdraws "the masked files still written") nothing but token-verdict.json is written.
#[test]
fn t10s2b_r6_b3_a_token_in_a_request_body_is_token_elsewhere() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let (mut client, mut server) = host.pair()?;
    let body =
        format!(r#"{{"kind":"SendInput","command_id":"m4-r6-2","payload":{{"text":"{TOKEN}"}}}}"#);
    let raw = head(
        "POST",
        "/v1/commands",
        "Content-Type: application/json\r\n",
        body.as_bytes(),
    );
    client.write_all(&raw)?;
    take(&mut server, raw.len())?;
    let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
    server.write_all(ok)?;
    take(&mut client, ok.len())?;
    drop((client, server));
    let (status, _, _) = proxy.stop()?;
    assert!(!status.success(), "token_elsewhere: exit 1");
    assert_no_token(&host);
    assert_only_the_verdict(&host, "token_elsewhere")?;
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    Ok(())
}

/// B3: a token under 16 bytes is refused before anything is measured: no ready file, no capture.
#[test]
fn t10s2b_r6_b3_a_short_token_is_refused() -> R {
    let host = Host::start("short-token")?;
    let got = Proxy::start(&host, &[]);
    let Err(e) = got else {
        let (status, _, _) = got?.stop()?;
        panic!("a short token was measured with (exit {status})");
    };
    assert!(e.to_string().contains("ended before it was ready"), "{e}");
    let stderr = std::fs::read_to_string(host.project().join("proxy.stderr"))?;
    assert!(stderr.contains("token_invalid"), "{stderr}");
    assert!(!stderr.contains("short-token"), "the value was printed");
    assert!(!host.cap().join("proxy-calls.jsonl").exists());
    assert!(holders(&host.cap(), b"short-token").is_empty());
    Ok(())
}

/// R-1503's class for the proxy (Amendment 5 C7.4): its ready file is proved in memory before it is written. The token is
/// the end of the socket's path as that file prints it: no ready file, no content, token-verdict.json only, a non-zero
/// exit, the names exchanged back, no value in the message.
#[test]
fn t10s2b_r6b_fix1_a_token_in_the_ready_file_writes_no_such_file() -> R {
    let token = "/.hoh/host.sock\"";
    let host = Host::start(token)?;
    let got = Proxy::start(&host, &[]);
    let Err(e) = got else {
        let (status, _, _) = got?.stop()?;
        panic!("the ready file that holds the token was written (exit {status})");
    };
    assert!(e.to_string().contains("ended before it was ready"), "{e}");
    assert!(!host.project().join("proxy-ready.json").exists());
    let verdict = assert_only_the_verdict(&host, "token_in_protocol_file")?;
    assert_eq!(verdict["hits"][0]["in"], "proxy-ready.json", "{verdict}");
    let stderr = std::fs::read_to_string(host.project().join("proxy.stderr"))?;
    assert!(stderr.contains("token_in_protocol_file"), "{stderr}");
    assert!(!stderr.contains(token), "the value was printed");
    let (client, server) = {
        let client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
        (client, host.accept()?)
    };
    drop((client, server));
    Ok(())
}

/// B3: the proxy runs with core dumps off (RLIMIT_CORE 0, soft and hard), so an abnormal exit writes no buffer.
#[test]
fn t10s2b_r6_b3_the_proxy_runs_with_core_dumps_off() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", proxy.child.id()))?;
    let core: Vec<&str> = limits
        .lines()
        .find(|l| l.starts_with("Max core file size"))
        .ok_or("no core limit in /proc/<pid>/limits")?
        .split_whitespace()
        .collect();
    let (status, _, _) = proxy.stop()?;
    assert!(status.success(), "the proxy's exit: {status}");
    assert_eq!(core.get(4..6), Some(&["0", "0"][..]), "{core:?}");
    Ok(())
}

/// B3, B8: a kill during the write-out leaves only masked bytes on disk and the socket names restored (the
/// write-out pauses after its first file under the test-only `--pause-write-out`).
#[test]
fn t10s2b_r6_b3_a_kill_during_the_write_out_leaves_only_masked_bytes() -> R {
    let host = Host::start(TOKEN)?;
    let marker = host.project().join("paused");
    let proxy = Proxy::start(&host, &["--pause-write-out", &marker.to_string_lossy()])?;
    use std::os::unix::fs::MetadataExt as _;
    let sock = host.project().join(".hoh/host.sock");
    let hosts = std::fs::symlink_metadata(host.project().join(".hoh/m4px.sock"))?.ino();
    let (mut client, mut server) = host.pair()?;
    let raw = head("GET", "/v1/runs", "", b"");
    client.write_all(&raw)?;
    take(&mut server, raw.len())?;
    drop((client, server));
    let mut child = proxy.child;
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
    let end = mono_ns() + 20_000 * MS;
    while !marker.exists() {
        assert!(mono_ns() < end, "the write-out did not reach its pause");
        assert!(
            child.try_wait()?.is_none(),
            "the proxy ended before its pause"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    rustix::process::kill_process(pid, rustix::process::Signal::KILL)?;
    child.wait()?;
    assert!(host.cap().join("proxy-c2h.bin").exists());
    assert!(!host.cap().join("proxy-calls.jsonl").exists());
    assert_no_token(&host);
    let ours = std::fs::symlink_metadata(host.project().join(".hoh/m4px.sock"));
    assert!(ours.is_err(), "the proxy's socket is left at the side name");
    assert_eq!(
        std::fs::symlink_metadata(&sock)?.ino(),
        hosts,
        "the host's socket is not back at its name"
    );
    Ok(())
}

/// A1.4, B3, C1.4: an overflow of the (test-only, recorded) cap stops the capture, relaying continues, the observation
/// is INVALID (`capture_overflow`: the dry replay cannot cover bytes not captured) and nothing but token-verdict.json
/// is written (the cap and the option named there).
#[test]
fn t10s2b_r6_b3_an_overflow_is_invalid_and_masked() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &["--capture-cap", "4096"])?;
    let (mut client, mut server) = host.pair()?;
    let raw = head("POST", "/v1/upload", "", &[b'u'; 20_000]);
    client.write_all(&raw)?;
    assert_eq!(take(&mut server, raw.len())?, raw, "relaying continued");
    let ok = b"HTTP/1.1 204 No Content\r\n\r\n";
    server.write_all(ok)?;
    take(&mut client, ok.len())?;
    drop((client, server));
    let (status, _, _) = proxy.stop()?;
    assert!(!status.success(), "an overflow: exit 1");
    assert_no_token(&host);
    let verdict = assert_only_the_verdict(&host, "capture_overflow")?;
    assert_eq!(verdict["capture"]["cap"], 4096, "{verdict}");
    assert_eq!(verdict["capture"]["cap_option"], true, "{verdict}");
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    Ok(())
}

// ---- A1.9, A1.10: mutations of a capture ----------------------------------------------------------------------------

/// The metamorphic seeds an output-equivalent mutation is compared under (Amendment 5 C7.6: at least two).
const SEEDS: [u64; 2] = [4242, 77];

/// The output-equivalent rows of the mutation table (C7.6): (the row's name, the fields of replay.json that change,
/// each with its reason). Every other field is equal under each seed of [`SEEDS`], the capture's account too.
type Row = (&'static str, &'static [(&'static str, &'static str)]);
const EQUIVALENT_ROWS: [Row; 2] = [
    // A key no page digest, count or line reads: the parser's lengths and structure stay.
    (
        "a host byte of a JSON key, resealed",
        &[(
            "capture.h2c.sha256",
            "the resealed capture's own digest, the mutation itself: replay.json copies the end record",
        )],
    ),
    // A poll's own stamp: no line takes it, the order of the records stays.
    ("a clock value of a poll, order kept", &[]),
];

/// The leaves of one JSON value (a scalar, null, an empty array or object), each with its path.
fn leaves(value: &Value, path: &str, found: &mut std::collections::BTreeMap<String, Value>) {
    let name = |key: &str| {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        }
    };
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, v) in map {
                leaves(v, &name(key), found);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (i, v) in items.iter().enumerate() {
                leaves(v, &name(&i.to_string()), found);
            }
        }
        leaf => {
            found.insert(path.to_owned(), leaf.clone());
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The fields where two replay.json differ (a field of one that the other lacks too).
fn changed(a: &Value, b: &Value) -> std::collections::BTreeSet<String> {
    let map = |v: &Value| {
        let mut found = std::collections::BTreeMap::new();
        leaves(v, "", &mut found);
        found
    };
    let (a, b) = (map(a), map(b));
    a.keys()
        .chain(b.keys())
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect()
}

/// C7.6: the replay of `dir` is output-equivalent to `base` (one replay.json a seed of [`SEEDS`]) but for exactly the
/// fields `may` names. None, or why it is not.
fn not_equivalent(dir: &Path, base: &[Value], may: &[(&str, &str)]) -> R<Option<String>> {
    for (seed, base) in SEEDS.into_iter().zip(base) {
        let (code, rep) = replay_seeded(
            dir,
            &dir.join("proxy.jsonl"),
            &["--seed", &seed.to_string()],
        )?;
        // The edited file's own digest is another (C12.2: the report names the bytes it was made from), no other one.
        let mut got = changed(base, &rep);
        for (i, source) in rep["sources"].as_array().into_iter().flatten().enumerate() {
            let name = source["name"].as_str().ok_or("a source without a name")?;
            let of = format!("sources.{i}.sha256");
            if got.contains(&of) && source["sha256"] == sha256_hex(&std::fs::read(dir.join(name))?)
            {
                got.remove(&of);
            }
        }
        let want: std::collections::BTreeSet<String> =
            may.iter().map(|(f, _)| (*f).to_owned()).collect();
        if code != 0 || got != want {
            return Ok(Some(format!(
                "seed {seed}: exit {code}, the changed fields {got:?}, declared {want:?}"
            )));
        }
    }
    Ok(None)
}

/// The checks of one write-out: (A1.2 problems, replay exit, replay.json).
fn checks(cap: &Path, log: &Path) -> R<(Vec<String>, i32, Value)> {
    let prim = primitive(cap)?;
    let (code, rep) = replay_seeded(cap, log, &["--seed", "4242"])?;
    Ok((prim, code, rep))
}

fn copy_dir(from: &Path, to: &Path) -> R {
    std::fs::create_dir_all(to)?;
    for name in [
        "proxy-calls.jsonl",
        "proxy-c2h.bin",
        "proxy-h2c.bin",
        "proxy.jsonl",
    ] {
        std::fs::copy(from.join(name), to.join(name))?;
    }
    Ok(())
}

fn records(cap: &Path) -> R<Vec<Value>> {
    Ok(std::fs::read_to_string(cap.join("proxy-calls.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

/// The sealed end record: what is only within bounds there (its `token.elsewhere`) is not in replay.json (C12.4).
fn sealed_end(cap: &Path) -> R<Value> {
    Ok(records(cap)?.pop().ok_or("no records")?)
}

fn write_records(cap: &Path, recs: &[Value]) -> R {
    let text: String = recs.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(cap.join("proxy-calls.jsonl"), text)?;
    Ok(())
}

/// The capture's end record resealed to the mutated capture files (their lengths and digests), so the deeper checks
/// decide rather than the digest.
fn reseal(cap: &Path) -> R {
    let mut recs = records(cap)?;
    let end = recs.last_mut().ok_or("no records")?;
    for (name, file) in [("c2h", "proxy-c2h.bin"), ("h2c", "proxy-h2c.bin")] {
        let bytes = std::fs::read(cap.join(file))?;
        end[name] = json!({"len": bytes.len(), "sha256": sha256_hex(&bytes)});
    }
    write_records(cap, &recs)
}

/// A1.9 (R-957), A1.10: each mutation class of the primitive layer on a real capture is refused by a named A1.2
/// invariant, a replay divergence, the journal comparison or the metamorphic check, or is output-equivalent as
/// [`EQUIVALENT_ROWS`] declares it, field by field, under two seeds (C7.6). The table goes to stdout.
#[test]
fn t10s2b_r6_mutations_of_a_capture_are_refused_or_output_equivalent() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    scenario(&host)?;
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "{status}");
    let (prim, code, base) = checks(&cap, &log)?;
    assert!(prim.is_empty() && code == 0, "{prim:?} {}", base["verdict"]);
    let bases: Vec<Value> = SEEDS
        .iter()
        .map(|seed| replay_seeded(&cap, &log, &["--seed", &seed.to_string()]).map(|r| r.1))
        .collect::<R<_>>()?;
    let recs = records(&cap)?;
    let h2c = std::fs::read(cap.join("proxy-h2c.bin"))?;
    let page = h2c
        .windows(10)
        .position(|w| w == br#"{"items":["#)
        .ok_or("no page body in the host stream")?;
    let find = |pred: &dyn Fn(&Value) -> bool| -> usize {
        recs.iter()
            .position(pred)
            .unwrap_or_else(|| panic!("no such record"))
    };
    let first_read = find(&|r| r["k"] == "read" && r["s"] == "c" && r["r"] == "n");
    let host_read = find(&|r| r["k"] == "read" && r["s"] == "h" && r["r"] == "n");
    let client_write = find(&|r| r["k"] == "write" && r["s"] == "c" && r["r"] == "n");
    let a_line = find(&|r| r["k"] == "line" && r["jk"] == "request");
    let a_poll = find(&|r| {
        r["k"] == "poll" && r["c"].is_u64() && r["rc"].as_u64().is_some_and(|b| b & 1 == 1)
    });
    let a_stop = find(&|r| r["k"] == "stop" && r["r"] == false && r["c"].is_u64());
    let quiet_poll = find(&|r| r["k"] == "poll" && r["c"].is_u64() && r["r"] == 0);
    type Mutate = Box<dyn Fn(&Path) -> R>;
    let edit = |i: usize, f: fn(&mut Value)| -> Mutate {
        Box::new(move |dir: &Path| {
            let mut recs = records(dir)?;
            f(&mut recs[i]);
            write_records(dir, &recs)
        })
    };
    let byte_at = |file: &'static str, at: usize, reseal_it: bool| -> Mutate {
        Box::new(move |dir: &Path| {
            let mut bytes = std::fs::read(dir.join(file))?;
            bytes[at] ^= 0x20;
            std::fs::write(dir.join(file), bytes)?;
            if reseal_it {
                reseal(dir)?;
            }
            Ok(())
        })
    };
    // The first request line's path byte in the client stream: `GET /v1/...` at offset 5.
    let cases: Vec<(&str, Mutate, &str)> = vec![
        (
            "a byte, digest kept",
            byte_at("proxy-c2h.bin", 5, false),
            "a12",
        ),
        (
            "a byte, resealed",
            byte_at("proxy-c2h.bin", 5, true),
            "journal",
        ),
        (
            "a host byte of the page's JSON structure, resealed",
            byte_at("proxy-h2c.bin", page + 9, true),
            "journal",
        ),
        (
            "a host byte of a JSON key, resealed",
            byte_at("proxy-h2c.bin", page + 12, true),
            "equivalent",
        ),
        (
            "a clock value of a poll, order kept",
            Box::new(move |dir: &Path| {
                let mut recs = records(dir)?;
                let (a, b) = (
                    int(&recs[quiet_poll - 1]["ns"]),
                    int(&recs[quiet_poll]["ns"]),
                );
                recs[quiet_poll]["ns"] = json!(a + (b - a) / 2);
                write_records(dir, &recs)
            }),
            "equivalent",
        ),
        (
            "a length",
            edit(first_read, |r| r["n"] = json!(int(&r["n"]) - 1)),
            "a12",
        ),
        (
            "an offset",
            edit(host_read, |r| r["off"] = json!(int(&r["off"]) + 1)),
            "a12",
        ),
        (
            "a write's accepted count",
            edit(client_write, |r| r["n"] = json!(int(&r["n"]) - 1)),
            "replay",
        ),
        (
            "a clock value of a line",
            edit(a_line, |r| r["ns"] = json!(int(&r["ns"]) + 1)),
            "journal",
        ),
        (
            "a revents",
            edit(a_poll, |r| {
                r["rc"] = json!(0);
                r["r"] = json!(int(&r["r"]) - 1);
            }),
            "replay",
        ),
        // Not what a poll returns (C13.3): refused before the relays are re-run.
        (
            "a revents, the ready count kept",
            edit(a_poll, |r| r["rc"] = json!(0)),
            "problems",
        ),
        (
            "a stop-flag result",
            edit(a_stop, |r| r["r"] = json!(true)),
            "a12",
        ),
        (
            "a record dropped",
            Box::new(move |dir: &Path| {
                let mut recs = records(dir)?;
                recs.remove(first_read);
                write_records(dir, &recs)
            }),
            "a12",
        ),
        (
            "a record duplicated",
            Box::new(move |dir: &Path| {
                let mut recs = records(dir)?;
                let r = recs[a_poll].clone();
                recs.insert(a_poll, r);
                write_records(dir, &recs)
            }),
            "a12",
        ),
        (
            "a record moved",
            Box::new(move |dir: &Path| {
                let mut recs = records(dir)?;
                let r = recs.remove(first_read);
                recs.insert(first_read + 3, r);
                write_records(dir, &recs)
            }),
            "a12",
        ),
        (
            "a capture truncated",
            Box::new(|dir: &Path| {
                let bytes = std::fs::read(dir.join("proxy-h2c.bin"))?;
                std::fs::write(dir.join("proxy-h2c.bin"), &bytes[..bytes.len() - 10])?;
                Ok(())
            }),
            "a12",
        ),
        (
            "a capture truncated, resealed",
            Box::new(|dir: &Path| {
                let bytes = std::fs::read(dir.join("proxy-h2c.bin"))?;
                std::fs::write(dir.join("proxy-h2c.bin"), &bytes[..bytes.len() - 10])?;
                reseal(dir)
            }),
            "a12",
        ),
    ];
    let mut table = Vec::new();
    for (i, (name, mutate, want)) in cases.iter().enumerate() {
        let dir = host.project().join(format!("m{i}"));
        copy_dir(&cap, &dir)?;
        mutate(&dir)?;
        let (prim, code, rep) = checks(&dir, &dir.join("proxy.jsonl"))?;
        let v = &rep["verdict"];
        let refused_by: Vec<&str> = [
            ("a12", !prim.is_empty()),
            (
                "replay",
                !v["divergences"].as_array().is_none_or(Vec::is_empty),
            ),
            ("journal", v["journal_equal"] == false),
            (
                "metamorphic",
                rep["metamorphic"]["differences"] != json!([]),
            ),
            (
                "problems",
                !v["problems"].as_array().is_none_or(Vec::is_empty),
            ),
        ]
        .iter()
        .filter(|(_, hit)| *hit)
        .map(|(n, _)| *n)
        .collect();
        let row = EQUIVALENT_ROWS.iter().find(|(n, _)| n == name);
        let apart = match row {
            Some((_, may)) => not_equivalent(&dir, &bases, may)?,
            None => Some("not a declared row".to_owned()),
        };
        let equivalent = refused_by.is_empty() && apart.is_none();
        table.push(json!({"mutation": name, "refused_by": refused_by, "a12": prim.iter().take(2).collect::<Vec<_>>(),
            "divergence": v["divergences"].get(0), "replay_exit": code, "equivalent": equivalent,
            "apart": row.and(apart)}));
        assert!(
            refused_by.contains(want) || (*want == "equivalent" && equivalent),
            "mutation {name:?}: expected refusal by {want}, got {}",
            table.last().unwrap()
        );
        assert!(
            !refused_by.is_empty() || equivalent,
            "mutation {name:?} accepted with another output"
        );
    }
    println!("{}", serde_json::to_string_pretty(&table)?);
    Ok(())
}

// ---- A1.3 (a): known answers of the proxy's own parsers ------------------------------------------------------------

/// The known-answer mode of `m4_measure replay`: the semantic facts of one connection's hand-written client stream
/// and host stream, fed in `c_cuts` and `h_cuts` chunk lengths (the rest one chunk), through the proxy's parsers.
fn known(c2h: &[u8], h2c: &[u8], c_cuts: &[usize], h_cuts: &[usize]) -> R<Value> {
    let dir = tempfile::Builder::new().prefix("m4t10s2b-r6k-").tempdir()?;
    std::fs::write(dir.path().join("c2h.bin"), c2h)?;
    std::fs::write(dir.path().join("h2c.bin"), h2c)?;
    let list = |cuts: &[usize]| {
        cuts.iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let out = dir.path().join("facts.json");
    let run = Command::new(example()?)
        .args([
            "replay",
            "--c2h",
            &dir.path().join("c2h.bin").to_string_lossy(),
        ])
        .args(["--h2c", &dir.path().join("h2c.bin").to_string_lossy()])
        .args(["--out", &out.to_string_lossy()])
        .args(["--c2h-chunks", &list(c_cuts), "--h2c-chunks", &list(h_cuts)])
        .stdin(Stdio::null())
        .output()?;
    assert!(
        run.status.success(),
        "the known-answer mode failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    Ok(serde_json::from_slice(&std::fs::read(out)?)?)
}

/// `n` one-byte chunks.
fn bytes(n: usize) -> Vec<usize> {
    vec![1; n]
}

/// A request's expected facts with no response.
fn req(method: &str, path: &str, query: Value, repeated: Value, length: usize) -> Value {
    json!({"method": method, "path": path, "query": query, "query_repeated": repeated, "length": length,
           "range": null, "command": null, "invalid": [], "response": null})
}

/// A response's expected facts.
fn resp(
    status: u16,
    media: &str,
    framing: &str,
    declared: Value,
    decoded: usize,
    ended: &str,
) -> Value {
    json!({"status": status, "media": media, "framing": framing, "declared_len": declared,
           "decoded_bytes": decoded, "items": null, "watermark": null, "ended_by": ended, "events": []})
}

/// Requests: pipelined in one stream, their heads split anywhere; a command's name and id; a repeated, escaped query
/// key; a Range; a partial request line at the end is unfinished, not a request.
#[test]
fn t10s2b_r6_known_answers_of_the_request_parser() -> R {
    let r1 = b"GET /v1/runs/r1 HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec();
    let body = br#"{"kind":"send_input","command_id":"c-1","text":"hi"}"#;
    let mut r2 = b"POST /v1/commands HTTP/1.1\r\nContent-Length: 52\r\n\r\n".to_vec();
    r2.extend_from_slice(body);
    let r3 = b"GET /v1/timeline?limit=7&after=%33&limit=8 HTTP/1.1\r\nRange: bytes=0-99\r\n\r\n"
        .to_vec();
    let stream = [r1.clone(), r2.clone(), r3.clone()].concat();
    assert_eq!(
        (r1.len(), r2.len(), r3.len(), body.len()),
        (45, 102, 74, 52)
    );
    let mut command = req("POST", "/v1/commands", json!({}), json!([]), 102);
    command["command"] = json!(["send_input", "c-1"]);
    let mut page = req(
        "GET",
        "/v1/timeline",
        json!({"after": "3", "limit": "8"}),
        json!(["limit"]),
        74,
    );
    page["range"] = json!([0, 99]);
    let want = json!({"requests": [req("GET", "/v1/runs/r1", json!({}), json!([]), 45), command, page],
                      "stray": 0, "invalid": [], "unfinished_request": 0});
    for (name, cuts) in [
        ("whole", vec![]),
        ("bytes", bytes(stream.len())),
        ("heads split", vec![10, 40, 3, 60, 49, 1]),
    ] {
        assert_eq!(known(&stream, b"", &cuts, &[])?, want, "{name}");
    }
    let mut cut = stream.clone();
    cut.extend_from_slice(b"GET /x HT");
    let mut unfinished = want.clone();
    unfinished["unfinished_request"] = json!(9);
    assert_eq!(known(&cut, b"", &bytes(cut.len()), &[])?, unfinished);
    Ok(())
}

/// Responses: an interim 100 skipped before a Content-Length body, a HEAD's, a 204's and a 304's empty bodies (their
/// Content-Length not read), a close-framed body (open until the host's end, which is the relay's, not the parser's).
#[test]
fn t10s2b_r6_known_answers_of_the_response_parser() -> R {
    let get = |m: &str, p: &str| format!("{m} {p} HTTP/1.1\r\nHost: h\r\n\r\n").into_bytes();
    let c2h = [
        get("GET", "/a"),
        get("HEAD", "/b"),
        get("GET", "/c"),
        get("GET", "/d"),
        get("GET", "/e"),
    ]
    .concat();
    let h2c = [
        &b"HTTP/1.1 100 Continue\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 26\r\n\r\n",
        br#"{"items":[1,2,3],"x":"]]"}"#,
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n",
        b"HTTP/1.1 204 No Content\r\n\r\n",
        b"HTTP/1.1 304 Not Modified\r\nContent-Length: 10\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\r\nabcdef",
    ]
    .concat();
    let lengths = |m: &str, p: &str| get(m, p).len();
    assert_eq!((lengths("GET", "/a"), lengths("HEAD", "/b")), (28, 29));
    let mut a = resp(200, "json", "length", json!(26), 26, "body");
    a["items"] = json!(3);
    let want = json!({"requests": [
        dict(req("GET", "/a", json!({}), json!([]), 28), a),
        dict(req("HEAD", "/b", json!({}), json!([]), 29), resp(200, "json", "none", json!(null), 0, "body")),
        dict(req("GET", "/c", json!({}), json!([]), 28), resp(204, "other", "none", json!(null), 0, "body")),
        dict(req("GET", "/d", json!({}), json!([]), 28), resp(304, "other", "none", json!(null), 0, "body")),
        dict(req("GET", "/e", json!({}), json!([]), 28), resp(200, "other", "close", json!(null), 6, "open")),
    ], "stray": 0, "invalid": [], "unfinished_request": 0});
    for (name, cuts) in [
        ("whole", vec![]),
        ("bytes", bytes(h2c.len())),
        ("heads split", vec![7, 30, 50, 9, 61]),
    ] {
        assert_eq!(known(&c2h, &h2c, &[], &cuts)?, want, "{name}");
    }
    Ok(())
}

/// `req` with its response.
fn dict(mut request: Value, response: Value) -> Value {
    request["response"] = response;
    request
}

/// Dechunk: a chunk extension, an upper-case size, a trailer section ends the body; a size that is not hex is the
/// response's `invalid` (chunk framing).
#[test]
fn t10s2b_r6_known_answers_of_the_dechunker() -> R {
    let c2h = b"GET /f HTTP/1.1\r\nHost: h\r\n\r\n";
    let head = &b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n"[..];
    let h2c = [
        head,
        b"5;ext=1\r\nhello\r\nA\r\n0123456789\r\n0\r\nX-Trailer: 1\r\n\r\n",
    ]
    .concat();
    let want = json!({"requests": [dict(req("GET", "/f", json!({}), json!([]), 28),
                                        resp(200, "other", "chunked", json!(null), 15, "body"))],
                      "stray": 0, "invalid": [], "unfinished_request": 0});
    for (name, cuts) in [("whole", vec![]), ("bytes", bytes(h2c.len()))] {
        assert_eq!(known(c2h, &h2c, &[], &cuts)?, want, "{name}");
    }
    let bad = [head, b"zz\r\nhello\r\n"].concat();
    let got = known(c2h, &bad, &[], &[])?;
    let why = got["requests"][0]["invalid"].to_string();
    assert!(why.contains("chunk framing: chunk size"), "{got}");
    assert_eq!(got["requests"][0]["response"]["ended_by"], "open", "{got}");
    Ok(())
}

/// The SSE parser: an event's id, its data's bytes, JSON or not, its payload's text bytes (UTF-8), a comment and an
/// empty block dispatch nothing, CRLF lines and a multi-line data joined by LF; an unfinished stream stays open.
#[test]
fn t10s2b_r6_known_answers_of_the_sse_parser() -> R {
    let c2h = b"GET /v1/events HTTP/1.1\r\nHost: h\r\n\r\n";
    let events = "id: 6\ndata: {\"payload\":{\"text\":\"h\u{e9}llo\"}}\n\n: keepalive\n\n\
                  id: 7\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: not json\n\n"
        .as_bytes();
    let h2c = [
        &b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
        &chunk(events),
    ]
    .concat();
    let mut sse = resp(200, "sse", "chunked", json!(null), events.len(), "open");
    sse["events"] = json!([
        {"id": "6", "data_bytes": 29, "json": true, "text_bytes": 6},
        {"id": "7", "data_bytes": 8, "json": true, "text_bytes": 0},
        {"id": null, "data_bytes": 8, "json": false, "text_bytes": 0},
    ]);
    let want = json!({"requests": [dict(req("GET", "/v1/events", json!({}), json!([]), 36), sse)],
                      "stray": 0, "invalid": [], "unfinished_request": 0});
    for (name, cuts) in [("whole", vec![]), ("bytes", bytes(h2c.len()))] {
        assert_eq!(known(c2h, &h2c, &[], &cuts)?, want, "{name}");
    }
    Ok(())
}

/// The JSON page counter: a page's top-level `items` count and a getRun's `watermark` (a negative one is none), not
/// fooled by brackets in strings or nested arrays; `items` that is no array, a body that is no object or no JSON:
/// none.
#[test]
fn t10s2b_r6_known_answers_of_the_json_page_counter() -> R {
    let bodies: [&[u8]; 5] = [
        br#"{"run":{"id":"r1"},"watermark":5,"items":[{"a":"[]"},[1,[2]],"x"]}"#,
        br#"{"items":[],"watermark":-1}"#,
        br#"{"items":{"a":1}}"#,
        b"[1,2]",
        b"not json",
    ];
    let want = [
        (json!(3), json!(5)),
        (json!(0), json!(null)),
        (json!(null), json!(null)),
        (json!(null), json!(null)),
        (json!(null), json!(null)),
    ];
    let mut c2h = Vec::new();
    let mut h2c = Vec::new();
    let mut expected = Vec::new();
    for (k, body) in bodies.iter().enumerate() {
        let request = format!("GET /v1/p{k} HTTP/1.1\r\nHost: h\r\n\r\n").into_bytes();
        let mut r = resp(200, "json", "length", json!(body.len()), body.len(), "body");
        r["items"] = want[k].0.clone();
        r["watermark"] = want[k].1.clone();
        expected.push(dict(
            req(
                "GET",
                &format!("/v1/p{k}"),
                json!({}),
                json!([]),
                request.len(),
            ),
            r,
        ));
        c2h.extend_from_slice(&request);
        h2c.extend_from_slice(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        );
        h2c.extend_from_slice(body);
    }
    let want = json!({"requests": expected, "stray": 0, "invalid": [], "unfinished_request": 0});
    for (name, cuts) in [("whole", vec![]), ("bytes", bytes(h2c.len()))] {
        assert_eq!(known(&c2h, &h2c, &[], &cuts)?, want, "{name}");
    }
    Ok(())
}

// ---- fix 1 (Amendment 3 C2): the replay compares the raw journal it produced ---------------------------------------

/// The live journal's lines as JSON values (the file read whole, split on `\n`).
fn live_lines(log: &Path) -> R<Vec<Value>> {
    Ok(std::fs::read_to_string(log)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn write_lines(log: &Path, lines: &[Value]) -> R {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(log, text)?;
    Ok(())
}

/// The replay's verdict as text: its validity, the journal comparison's problems (C2) and the other problems.
fn verdict_text(rep: &Value) -> String {
    rep["verdict"].to_string()
}

/// Whether the journal comparison names `reason` at `seq` (a diagnostic of the closed schema, C11.1).
fn journal_problem(rep: &Value, reason: &str, seq: usize) -> bool {
    let problems = rep["verdict"]["journal_problems"].as_array();
    problems.is_some_and(|all| {
        all.iter()
            .any(|p| p["reason"] == reason && p["seq"] == json!(seq))
    })
}

/// One connection whose GET gets `wire` from the host; the client reads `read` bytes of it; the host side is closed
/// when `close` (else the relay stays open until the proxy's stop).
fn one_exchange(host: &Host, wire: &[u8], read: usize, close: bool) -> R {
    let (mut client, mut server) = host.pair()?;
    let get = head("GET", "/v1/runs/r1/descriptors", "", b"");
    client.write_all(&get)?;
    take(&mut server, get.len())?;
    server.write_all(wire)?;
    assert_eq!(take(&mut client, read)?, &wire[..read]);
    if close {
        drop(client);
        assert!(wait_hup(&server, 10), "the relay did not end");
        drop(server);
    } else {
        std::mem::forget((client, server));
    }
    Ok(())
}

/// A capture of one ended 3-byte response (Content-Length 3): (cap, log).
fn ended_capture(host: &Host) -> R<(PathBuf, PathBuf)> {
    let proxy = Proxy::start(host, &[])?;
    let wire = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 3\r\n\r\n[1]";
    one_exchange(host, wire, wire.len(), true)?;
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "the proxy's exit: {status}");
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(code, 0, "{}", verdict_text(&rep));
    Ok((cap, log))
}

fn index_of(lines: &[Value], kind: &str) -> usize {
    lines
        .iter()
        .position(|l| l["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} line"))
}

/// R-1200 (Codex's ended_extra_body, probe2.jsonl): a `body` line no relay call wrote (offset 300000 after the
/// response's real 3 bytes, every later seq, `of` and the calls' `j` moved on by one) is a line outside every relay
/// whose kind is no lifecycle kind: `foreign_line`, never copied into the published journal.
#[test]
fn t10s2b_r6_fix1_r1200_an_extra_body_after_an_ended_response_is_foreign() -> R {
    let host = Host::start(TOKEN)?;
    let (cap, log) = ended_capture(&host)?;
    let mut lines = live_lines(&log)?;
    let at = index_of(&lines, "body_end");
    let resp = lines[at]["of"].clone();
    for l in &mut lines[at..] {
        l["seq"] = json!(int(&l["seq"]) + 1);
        if l["of"]
            .as_i64()
            .is_some_and(|of| of >= i64::try_from(at).unwrap())
        {
            l["of"] = json!(int(&l["of"]) + 1);
        }
    }
    let extra = json!({"seq": at, "mono_ns": lines[at]["mono_ns"], "kind": "body", "of": resp, "offset": 300000});
    lines.insert(at, extra);
    write_lines(&log, &lines)?;
    let mut recs = records(&cap)?;
    for r in &mut recs {
        if r["k"] == "line" && r["j"].as_u64().is_some_and(|j| j >= at as u64) {
            r["j"] = json!(int(&r["j"]) + 1);
        }
        if r["k"] == "end" {
            r["lines"] = json!(int(&r["lines"]) + 1);
        }
    }
    write_records(&cap, &recs)?;
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(rep["verdict"]["valid"], false, "{}", verdict_text(&rep));
    assert_ne!(code, 0);
    assert!(
        journal_problem(&rep, "foreign_line", at),
        "{}",
        verdict_text(&rep)
    );
    let offsets: Vec<&Value> = lines_of(&rep["journal"], "body")
        .iter()
        .map(|l| &l["offset"])
        .collect();
    assert!(
        !offsets.contains(&&json!(300000)),
        "an unverified line was published"
    );
    Ok(())
}

/// R-1200 (Codex's partial_extra_body): a partial response (3 of its 40 bytes) at the stop; only the live journal
/// changes: the main thread's `stop` line becomes a `body` of the open response (offset 300000) at the same seq and
/// stamp, a `stop` line is placed after `relay_end`. The lifecycle slot's kind is not its record's: `foreign_line`.
#[test]
fn t10s2b_r6_fix1_r1200_a_body_in_the_stop_slot_of_a_partial_response_is_foreign() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let wire =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 40\r\n\r\n[1,";
    one_exchange(&host, wire, wire.len(), false)?;
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "the proxy's exit: {status}");
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(code, 0, "{}", verdict_text(&rep));
    let mut lines = live_lines(&log)?;
    let stop = index_of(&lines, "stop");
    let resp = lines[index_of(&lines, "response")]["seq"].clone();
    lines[stop] = json!({"seq": stop, "mono_ns": lines[stop]["mono_ns"], "kind": "body", "of": resp,
                         "offset": 300000});
    let end = index_of(&lines, "relay_end");
    for l in &mut lines[end + 1..] {
        l["seq"] = json!(int(&l["seq"]) + 1);
    }
    lines.insert(
        end + 1,
        json!({"seq": end + 1, "mono_ns": lines[end]["mono_ns"], "kind": "stop"}),
    );
    write_lines(&log, &lines)?;
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(rep["verdict"]["valid"], false, "{}", verdict_text(&rep));
    assert_ne!(code, 0);
    assert!(
        journal_problem(&rep, "foreign_line", stop),
        "{}",
        verdict_text(&rep)
    );
    Ok(())
}

/// R-1201 (Codex's duplicate_body, swapped_lines, crlf on model.jsonl): the live journal is compared as raw bytes:
/// a second line with a body's seq (offset + 1000) before it and a body swapped with its body_end are `journal_seq`
/// (the seq checked in physical order before any table); CRLF line ends and a missing final newline are
/// `journal_framing`.
#[test]
fn t10s2b_r6_fix1_r1201_duplicate_swapped_and_crlf_journals_are_refused() -> R {
    let host = Host::start(TOKEN)?;
    let (cap, log) = ended_capture(&host)?;
    let lines = live_lines(&log)?;
    let text = std::fs::read_to_string(&log)?;
    let body = index_of(&lines, "body");
    let body_end = index_of(&lines, "body_end");
    let mut duplicate = lines.clone();
    let mut lie = lines[body].clone();
    lie["offset"] = json!(int(&lie["offset"]) + 1000);
    duplicate.insert(body, lie);
    let mut swapped = lines.clone();
    swapped.swap(body, body_end);
    let encode = |ls: &[Value]| ls.iter().map(|l| format!("{l}\n")).collect::<String>();
    let cases: Vec<(&str, String, &str)> = vec![
        ("duplicate_body", encode(&duplicate), "journal_seq"),
        ("swapped_lines", encode(&swapped), "journal_seq"),
        ("crlf", text.replace('\n', "\r\n"), "journal_framing"),
        (
            "no final newline",
            text.trim_end_matches('\n').to_owned(),
            "journal_framing",
        ),
    ];
    for (name, mutated, kind) in cases {
        let dir = host.project().join(format!("j-{}", name.replace(' ', "-")));
        copy_dir(&cap, &dir)?;
        std::fs::write(dir.join("proxy.jsonl"), mutated)?;
        let (code, rep) = replay(&dir, &dir.join("proxy.jsonl"))?;
        assert_eq!(
            rep["verdict"]["valid"],
            false,
            "{name}: {}",
            verdict_text(&rep)
        );
        assert_ne!(code, 0, "{name}");
        assert!(
            rep["verdict"]["journal_problems"]
                .to_string()
                .contains(kind),
            "{name}: expected {kind}: {}",
            verdict_text(&rep)
        );
    }
    Ok(())
}

/// C2.3: a live relay line the replay does not write is `unreplayed_line` (a client write's recorded length moved
/// by one: the replay diverges there, the live lines after it are not replayed); a replay line the live journal
/// lacks is `missing_line` (the live journal cut after the request's head).
#[test]
fn t10s2b_r6_fix1_c2_unreplayed_and_missing_lines_are_named() -> R {
    let host = Host::start(TOKEN)?;
    let (cap, log) = ended_capture(&host)?;
    let lines = live_lines(&log)?;
    let dir = host.project().join("unreplayed");
    copy_dir(&cap, &dir)?;
    let mut recs = records(&dir)?;
    let w = recs
        .iter()
        .position(|r| r["k"] == "write" && r["s"] == "c")
        .ok_or("no client write")?;
    recs[w]["len"] = json!(int(&recs[w]["len"]) + 1);
    write_records(&dir, &recs)?;
    let (_, rep) = replay(&dir, &dir.join("proxy.jsonl"))?;
    assert!(
        rep["verdict"]["journal_problems"]
            .to_string()
            .contains("unreplayed_line"),
        "{}",
        verdict_text(&rep)
    );
    let dir = host.project().join("missing");
    copy_dir(&cap, &dir)?;
    let cut = index_of(&lines, "request_head") + 1;
    write_lines(&dir.join("proxy.jsonl"), &lines[..cut])?;
    let (_, rep) = replay(&dir, &dir.join("proxy.jsonl"))?;
    assert!(
        journal_problem(&rep, "missing_line", cut),
        "{}",
        verdict_text(&rep)
    );
    Ok(())
}

// ---- fix 1 (Amendment 3 C3): the mediums ----------------------------------------------------------------------------

/// The consumer over a write-out in `cap` (scripts/product/m4measure/tui_path.py): `read_proxy`'s problems, then
/// the proxy journal's generic load and its one pass (`_Proxy`): {read_proxy, model} (the model's refusal or null).
fn consumer(cap: &Path) -> R<Value> {
    let out = Command::new("python3")
        .arg("-c")
        .arg(
            "import json, sys\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')\n\
             import tui_path\njournal, problems = tui_path.read_proxy(Path(sys.argv[2]))\nwhy = None\n\
             lines, more = tui_path.load(journal, 'proxy')\nif more:\n    why = list(more)\nelse:\n    try:\n\
             \x20       p = tui_path._Proxy(lines)\n        p.run()\n        p.model()\n    except tui_path.Unplaced as exc:\n\
             \x20       why = str(exc)\nprint(json.dumps({'read_proxy': problems, 'model': why}))",
        )
        .arg(repository())
        .arg(cap)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// R-1206 (Codex's limits.json): the test-only `--capture-cap` may only lower the cap: above 1 GiB it is a usage
/// error at the start (no ready file); at exactly 1 GiB the proxy runs, but its cap_option makes the consumer refuse
/// the observation (the begin line, the end record and cap_option are checked together).
#[test]
fn t10s2b_r6_fix1_r1206_a_cap_option_only_lowers_and_the_consumer_refuses_it() -> R {
    let host = Host::start(TOKEN)?;
    let got = Proxy::start(&host, &["--capture-cap", "1073741825"]);
    if let Ok(proxy) = got {
        let (status, _, _) = proxy.stop()?;
        panic!("a capture cap above 1 GiB was accepted (exit {status})");
    }
    let stderr = std::fs::read_to_string(host.project().join("proxy.stderr"))?;
    assert!(stderr.contains("capture-cap"), "{stderr}");
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &["--capture-cap", "1073741824"])?;
    let wire = b"HTTP/1.1 204 No Content\r\n\r\n";
    one_exchange(&host, wire, wire.len(), true)?;
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "{status}");
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(code, 0, "{}", verdict_text(&rep));
    assert_eq!(rep["capture"]["cap_option"], true);
    let seen = consumer(&cap)?;
    assert!(
        seen["read_proxy"].to_string().contains("cap_option"),
        "the consumer took a test option's capture: {seen}"
    );
    Ok(())
}

/// R-1207 (Codex's framing101.json), known answer: a 101 response's framing is none, and the upgraded stream that
/// follows cannot be metered: `invalid` upgrade_unmetered on its request; its bytes are the open response's.
#[test]
fn t10s2b_r6_fix1_r1207_a_101_has_framing_none_and_is_upgrade_unmetered() -> R {
    let c2h = b"GET /ws HTTP/1.1\r\nHost: h\r\nConnection: Upgrade\r\nUpgrade: demo\r\n\r\n";
    let h2c = [
        &b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: demo\r\n\r\n"[..],
        b"\x81\x05hello upgraded bytes",
    ]
    .concat();
    for (name, cuts) in [("whole", vec![]), ("bytes", bytes(h2c.len()))] {
        let got = known(c2h, &h2c, &[], &cuts)?;
        let r = &got["requests"][0];
        assert_eq!(r["response"]["status"], 101, "{name}: {got}");
        assert_eq!(r["response"]["framing"], "none", "{name}: {got}");
        assert_eq!(r["response"]["ended_by"], "open", "{name}: {got}");
        assert!(
            r["invalid"].to_string().contains("upgrade_unmetered"),
            "{name}: {got}"
        );
        assert_eq!(got["stray"], 0, "{name}: {got}");
    }
    Ok(())
}

/// R-1207 through the proxy (Codex's review_101_framing): the 101's head is framing none, the journal names the
/// upgrade unmetered, the replay still equals the live journal, and the consumer refuses the observation.
#[test]
fn t10s2b_r6_fix1_r1207_an_upgraded_connection_is_refused_by_the_consumer() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let (mut client, mut server) = host.pair()?;
    let raw = head(
        "GET",
        "/v1/runs/r1",
        "Connection: Upgrade\r\nUpgrade: demo\r\n",
        b"",
    );
    client.write_all(&raw)?;
    take(&mut server, raw.len())?;
    let wire = b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: demo\r\n\r\n";
    server.write_all(wire)?;
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got)?;
    assert_eq!(got, wire);
    drop(client);
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "{status}");
    let (_, rep) = replay(&cap, &log)?;
    assert_eq!(
        rep["verdict"]["journal_equal"],
        true,
        "{}",
        verdict_text(&rep)
    );
    let heads = lines_of(&rep["journal"], "response");
    assert_eq!(heads[0]["framing"], "none", "{}", heads[0]);
    assert!(
        lines_of(&rep["journal"], "invalid").iter().any(|l| l["why"]
            .as_str()
            .is_some_and(|w| w.starts_with("upgrade_unmetered"))),
        "no upgrade_unmetered line"
    );
    let seen = consumer(&cap)?;
    assert!(
        seen["model"].to_string().contains("upgrade_unmetered"),
        "the consumer took an upgraded connection: {seen}"
    );
    Ok(())
}

// ---- fix 1 (Amendment 3 C1): prove the exact output, or write no content --------------------------------------------

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// `%XX` and `+` decoded over the whole buffer (the query decoder's rule, proxy.rs `decode`).
fn percent_decoded(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = bytes.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(hex).unwrap_or("-"), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    out
}

/// Every chunk-size line (`CRLF hex [;ext] CRLF`) taken out of the buffer: what a de-chunker yields across the
/// framing.
fn dechunked(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"\r\n") {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j > i + 2 {
                while j < bytes.len() && bytes[j] != b'\r' && bytes[j] != b'\n' {
                    j += 1;
                }
                if bytes[j..].starts_with(b"\r\n") {
                    i = j + 2;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Every JSON string (keys and values) of the buffer read as one JSON value or as JSON lines.
fn json_strings(bytes: &[u8]) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(m) => m.iter().for_each(|(k, x)| {
                out.push(k.clone());
                walk(x, out);
            }),
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut values: Vec<Value> = serde_json::from_slice(bytes).into_iter().collect();
    for line in bytes.split(|b| *b == b'\n') {
        values.extend(serde_json::from_slice::<Value>(line));
    }
    for start in 0..bytes.len() {
        if bytes[start] == b'{' {
            let mut stream =
                serde_json::Deserializer::from_slice(&bytes[start..]).into_iter::<Value>();
            if let Some(Ok(v)) = stream.next() {
                values.push(v);
            }
        }
    }
    values.iter().for_each(|v| walk(v, &mut out));
    out
}

/// C1.6's decoder table, applied by the test to every written file: the forms of `token` found (raw; the query
/// decoder's percent-decoding; a JSON string; the de-chunked bytes, which hold the SSE field values and the bodies;
/// header values are raw bytes). Names only.
fn token_forms(bytes: &[u8], token: &[u8]) -> Vec<&'static str> {
    let mut found = Vec::new();
    let unchunked = dechunked(bytes);
    if contains(bytes, token) {
        found.push("raw");
    }
    if contains(&percent_decoded(bytes), token) || contains(&percent_decoded(&unchunked), token) {
        found.push("percent-decoded");
    }
    let text = String::from_utf8_lossy(token);
    if json_strings(bytes)
        .iter()
        .chain(json_strings(&unchunked).iter())
        .any(|s| s.contains(text.as_ref()))
    {
        found.push("JSON string");
    }
    if contains(&unchunked, token) {
        found.push("de-chunked");
    }
    found
}

/// Every file under the project but the token's source (`.hoh/host.json`): (path, its bytes).
fn written(host: &Host) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![host.project().to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !path.ends_with(".hoh/host.json")
                && let Ok(bytes) = std::fs::read(&path)
            {
                out.push((path.display().to_string(), bytes));
            }
        }
    }
    out
}

/// C1.6: no written file holds `value` in any form of the decoder table (the offline replay first runs over a
/// write-out when one exists, R-1250's path to replay.json). Names the file and the forms, never the bytes.
fn assert_no_token_forms(host: &Host, value: &[u8]) -> R {
    let cap = host.cap();
    if cap.join("proxy-calls.jsonl").exists() {
        let _ = replay(&cap, &cap.join("proxy.jsonl"))?;
    }
    let found: Vec<String> = written(host)
        .into_iter()
        .filter_map(|(path, bytes)| {
            let forms = token_forms(&bytes, value);
            (!forms.is_empty()).then(|| format!("{path}: {forms:?}"))
        })
        .collect();
    assert!(found.is_empty(), "the token is written: {found:?}");
    Ok(())
}

/// C1.4: an INVALID token verdict writes token-verdict.json and nothing else (no capture, call record, journal or
/// replay content); the verdict names `reason` and holds counts, reasons, connection ids, offsets and lengths only.
fn assert_only_the_verdict(host: &Host, reason: &str) -> R<Value> {
    let cap = host.cap();
    let mut names: Vec<String> = std::fs::read_dir(&cap)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["token-verdict.json".to_owned()],
        "an INVALID token verdict wrote content"
    );
    let verdict: Value = serde_json::from_slice(&std::fs::read(cap.join("token-verdict.json"))?)?;
    assert_eq!(verdict["valid"], false, "{verdict}");
    assert!(
        verdict["reasons"]
            .as_array()
            .is_some_and(|r| r.iter().any(|x| x == reason)),
        "expected {reason}: {verdict}"
    );
    fn bytes_free(v: &Value) -> bool {
        match v {
            Value::String(s) => {
                s.len() <= 40
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.:/ ".contains(&b))
            }
            Value::Array(a) => a.iter().all(bytes_free),
            Value::Object(m) => m.values().all(bytes_free),
            _ => true,
        }
    }
    assert!(
        bytes_free(&verdict),
        "the verdict holds more than names and numbers: {verdict}"
    );
    Ok(verdict)
}

/// One exchange on a new connection: the client's `raw`, the host's `wire`, the host closes, the client reads it
/// all.
fn exchange(host: &Host, raw: &[u8], wire: &[u8]) -> R {
    let (mut client, mut server) = host.pair()?;
    client.write_all(raw)?;
    assert_eq!(take(&mut server, raw.len())?, raw);
    server.write_all(wire)?;
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got)?;
    assert_eq!(got, wire);
    Ok(())
}

const NO_CONTENT: &[u8] = b"HTTP/1.1 204 No Content\r\n\r\n";

/// R-1202 (Codex's join_boundary.json): the host token, `TOKEN[..17] + "HTTP/1.1 204 No Content"`, appears whole only
/// where the first connection's host stream (ending in its first 17 bytes) meets the second's (a 204) in the written
/// h2c file: masking runs on the final joined buffers, the hit is elsewhere, the write-out is the verdict only.
#[test]
fn t10s2b_r6_fix1_r1202_a_token_across_the_join_of_two_streams_writes_only_the_verdict() -> R {
    let value = format!("{}HTTP/1.1 204 No Content", &TOKEN[..17]);
    let host = Host::start(&value)?;
    let proxy = Proxy::start(&host, &[])?;
    let raw =
        format!("GET /v1/runs/r1 HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {value}\r\n\r\n");
    let mut first = b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\n".to_vec();
    first.extend_from_slice(&value.as_bytes()[..17]);
    exchange(&host, raw.as_bytes(), &first)?;
    exchange(&host, raw.as_bytes(), NO_CONTENT)?;
    let (status, _, _) = proxy.stop()?;
    assert_no_token_forms(&host, value.as_bytes())?;
    assert!(!status.success(), "an elsewhere hit: exit 1");
    let verdict = assert_only_the_verdict(&host, "token_elsewhere")?;
    assert!(
        verdict["hits"].to_string().contains("proxy-h2c.bin"),
        "{verdict}"
    );
    Ok(())
}

/// R-1203 (Codex's overflow_header.json): a value the host sent earlier (in a response body) is forwarded later in an
/// X-HoH-Token header on the read that overflows the (test) capture cap; K is collected by the relay, not from the
/// capture, and an overflow writes no content.
#[test]
fn t10s2b_r6_fix1_r1203_an_overflow_with_a_late_header_writes_only_the_verdict() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &["--capture-cap", "16384"])?;
    let other: Vec<u8> = TOKEN.bytes().rev().collect();
    let mut wire =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", other.len()).into_bytes();
    wire.extend_from_slice(&other);
    exchange(&host, &head("GET", "/v1/runs/r1", "", b""), &wire)?;
    let mut raw = b"POST /v1/upload HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: ".to_vec();
    raw.extend_from_slice(&other);
    raw.extend_from_slice(b"\r\nContent-Length: 32000\r\n\r\n");
    raw.extend_from_slice(&[b'q'; 32000]);
    exchange(&host, &raw, NO_CONTENT)?;
    let (status, _, _) = proxy.stop()?;
    assert_no_token_forms(&host, &other)?;
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    assert!(!status.success(), "an overflow: exit 1");
    let verdict = assert_only_the_verdict(&host, "capture_overflow")?;
    assert_eq!(verdict["capture"]["cap"], 16384, "{verdict}");
    assert_eq!(verdict["capture"]["cap_option"], true, "{verdict}");
    Ok(())
}

/// R-1204 (Codex's header_body.json): a header-shaped line in a request body is no header value (a value counts
/// only inside a parsed request head): the token there is an elsewhere hit.
#[test]
fn t10s2b_r6_fix1_r1204_a_header_shaped_body_line_is_elsewhere() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let body = format!("x-hoh-token: {TOKEN}\r\n");
    exchange(
        &host,
        &head("POST", "/v1/upload", "", body.as_bytes()),
        NO_CONTENT,
    )?;
    let (status, _, _) = proxy.stop()?;
    assert!(!status.success(), "a token in a request body: exit 1");
    let verdict = assert_only_the_verdict(&host, "token_elsewhere")?;
    assert_eq!(verdict["counts"]["header_values"], 1, "{verdict}");
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    Ok(())
}

/// R-1250 (Grok): the token percent-encoded in a query value is not a raw occurrence; the query decoder yields it
/// (the request line's `query`): a decoded hit, no content.
#[test]
fn t10s2b_r6_fix1_r1250_a_percent_encoded_query_token_is_a_decoded_hit() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let encoded: String = TOKEN.bytes().map(|b| format!("%{b:02X}")).collect();
    let path = format!("/v1/runs?after={encoded}");
    exchange(&host, &head("GET", &path, "", b""), NO_CONTENT)?;
    let (status, _, _) = proxy.stop()?;
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    assert!(!status.success(), "a decoded hit: exit 1");
    assert_only_the_verdict(&host, "token_decoded")?;
    Ok(())
}

/// R-1250 (Grok): the token JSON-escaped (`\u00XX`) in a command's command_id is not a raw occurrence; the JSON
/// decoder yields it: a decoded hit, no content.
#[test]
fn t10s2b_r6_fix1_r1250_a_json_escaped_command_token_is_a_decoded_hit() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let escaped: String = TOKEN.bytes().map(|b| format!("\\u{b:04x}")).collect();
    let body =
        format!(r#"{{"kind":"SendInput","command_id":"{escaped}","payload":{{"text":"hi"}}}}"#);
    let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
    exchange(
        &host,
        &head(
            "POST",
            "/v1/commands",
            "Content-Type: application/json\r\n",
            body.as_bytes(),
        ),
        ok,
    )?;
    let (status, _, _) = proxy.stop()?;
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    assert!(!status.success(), "a decoded hit: exit 1");
    assert_only_the_verdict(&host, "token_decoded")?;
    Ok(())
}

/// R-1250 (Grok): an SSE id holding the token, split by the chunk framing (no raw occurrence on the wire); the
/// de-chunker and the SSE parser yield it: a decoded hit, no content.
#[test]
fn t10s2b_r6_fix1_r1250_a_chunk_split_sse_id_token_is_a_decoded_hit() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    let first = format!("id: {}", &TOKEN[..10]);
    let second = format!("{}\ndata: {{\"payload\":{{}}}}\n\n", &TOKEN[10..]);
    let wire = [
        &b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
        &chunk(first.as_bytes()),
        &chunk(second.as_bytes()),
        b"0\r\n\r\n",
    ]
    .concat();
    assert!(
        !contains(&wire, TOKEN.as_bytes()),
        "the wire holds the token raw"
    );
    exchange(
        &host,
        &head("GET", "/v1/runs/r1/events?after=5", "", b""),
        &wire,
    )?;
    let (status, _, _) = proxy.stop()?;
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    assert!(!status.success(), "a decoded hit: exit 1");
    assert_only_the_verdict(&host, "token_decoded")?;
    Ok(())
}

/// R-1251 (Grok): a known value inside a longer known one is masked as the union of every occurrence range, longest
/// first: the longer value's copy outside its header (a request body) is an elsewhere hit and nothing is written;
/// with the longer value only in its header, the write-out holds neither value nor any part around the shorter.
#[test]
fn t10s2b_r6_fix1_r1251_a_short_value_inside_a_long_one_is_masked_whole() -> R {
    let long = format!("LONGPREFIX-{TOKEN}-LONGSUFFIX");
    let raw = format!(
        "POST /v1/upload HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {long}\r\nContent-Length: {}\r\n\r\n{long}",
        long.len()
    );
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    exchange(&host, raw.as_bytes(), NO_CONTENT)?;
    let (status, _, _) = proxy.stop()?;
    for part in [&b"LONGPREFIX-"[..], b"-LONGSUFFIX", long.as_bytes()] {
        assert_no_token_forms(&host, part)?;
    }
    assert!(!status.success(), "an elsewhere hit: exit 1");
    assert_only_the_verdict(&host, "token_elsewhere")?;
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    exchange(
        &host,
        &head("GET", "/v1/runs", &format!("X-HoH-Token: {long}\r\n"), b""),
        NO_CONTENT,
    )?;
    let (status, cap, log) = proxy.stop()?;
    assert!(
        status.success(),
        "the longer value only in its header: {status}"
    );
    for part in [
        &b"LONGPREFIX-"[..],
        b"-LONGSUFFIX",
        long.as_bytes(),
        TOKEN.as_bytes(),
    ] {
        assert_no_token_forms(&host, part)?;
    }
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(code, 0, "{}", verdict_text(&rep));
    Ok(())
}

/// R-1252 (Grok): a short extra X-HoH-Token value is in K too (any non-empty value): its copy in a request body is
/// an elsewhere hit, the value itself `token_invalid`; nothing is written.
#[test]
fn t10s2b_r6_fix1_r1252_a_short_extra_header_value_is_known_and_invalid() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    exchange(&host, &head("GET", "/v1/runs", "", b""), NO_CONTENT)?;
    let short = "short-val-123";
    let raw = format!(
        "POST /v1/upload HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {short}\r\nContent-Length: {}\r\n\r\n{short}",
        short.len()
    );
    exchange(&host, raw.as_bytes(), NO_CONTENT)?;
    let (status, _, _) = proxy.stop()?;
    assert_no_token_forms(&host, short.as_bytes())?;
    assert!(!status.success(), "token_invalid: exit 1");
    let verdict = assert_only_the_verdict(&host, "token_invalid")?;
    assert!(
        verdict["reasons"].to_string().contains("token_elsewhere"),
        "{verdict}"
    );
    Ok(())
}

/// C1.4: a clean write-out publishes the dry replay: the proxy itself writes replay.json from its in-memory replay
/// of the masked buffers (valid, before any offline replay), the journal at --log is that replay's journal (the
/// exit line appended after it), and `m4_measure replay` over the written files derives the same journal.
#[test]
fn t10s2b_r6_fix1_c1_a_clean_write_out_publishes_the_dry_replay() -> R {
    let host = Host::start(TOKEN)?;
    let proxy = Proxy::start(&host, &[])?;
    scenario(&host)?;
    let (status, cap, log) = proxy.stop()?;
    assert!(status.success(), "{status}");
    assert!(
        !cap.join("token-verdict.json").exists(),
        "a clean write-out wrote a token verdict"
    );
    let dry: Value = serde_json::from_slice(
        &std::fs::read(cap.join("replay.json"))
            .map_err(|e| format!("no replay.json from the proxy: {e}"))?,
    )?;
    assert_eq!(dry["verdict"]["valid"], true, "{}", dry["verdict"]);
    let live = live_lines(&log)?;
    assert_eq!(live.last().map(|l| &l["kind"]), Some(&json!("exit")));
    assert_eq!(
        dry["journal"],
        json!(live[..live.len() - 1]),
        "the journal at --log is not the dry replay's"
    );
    let (code, rep) = replay(&cap, &log)?;
    assert_eq!(code, 0, "{}", verdict_text(&rep));
    assert_eq!(rep["journal"], json!(live));
    assert_no_token_forms(&host, TOKEN.as_bytes())?;
    Ok(())
}

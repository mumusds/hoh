//! M4-T10 S2-B r6 phase A fix 2: every published line of the proxy's replay equals a source the producer sealed, byte
//! for byte (DC-T10S2B-OBS r6 Amendment 4 C5; review round 2 T10S2B-R-1300). Component evidence with a scripted host
//! socket, never gate evidence.
//!
//! Each test runs the plain `m4_measure` example (built once by the cargo running the test, as m4measure_replay.rs
//! does) in its `proxy` role in front of a scripted upstream at `<dir>/.hoh/host.sock` whose `.hoh/host.json` carries a
//! SYNTHETIC token, then `m4_measure replay` over the proxy's write-out, editing ONLY the live journal
//! (`proxy.jsonl`): the call records and both capture files stay byte-identical. The harness (the host, the proxy,
//! the scenario) is a copy of m4measure_replay.rs's, kept self-contained here. No test prints a token value.
//!
//! - The named rows (R-1300): Grok's three edits on a real capture whose names were not exchanged back
//!   (`exit.status` 7, `begin.pid` - 1, `swap_back.restored` false -> true) and Codex's attempt-1 `swap_back.restored`
//!   (the raw text edit of its restore.diff): each refused (`unrecorded_line`), the edited value never published, the
//!   consumer (`tui_path.read_proxy`) refusing.
//! - The exit status (C5.2): the end record of the call records holds the exit line's exact bytes, the journal's last
//!   line is that line, and the real process exit code is its status, for an exit 0 and an exit 1; the exit line
//!   edited to the other status is refused.
//! - The sweep (C5.5, the class): for EVERY line of a real capture's proxy.jsonl and EVERY JSON field in it (each
//!   scalar leaf: a number +1 and -1, a boolean flipped, a string by a one-byte edit, null and an empty array or object
//!   by a value change), the edited journal is refused (not valid, a non-zero exit) and no published line is the
//!   edited one (an INVALID replay publishes no line at all, Amendment 5 C7.5). [`FREE`] is the reasoned allowlist of
//!   fields that may legitimately differ: empty.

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

/// C5.5's allowlist: (journal kind, field path, the reason it may differ from its sealed source). Expected EMPTY: every
/// field of every line is compared byte for byte with the replay's own line (a relay's), the `line` record's bytes
/// (a lifecycle line's) or the end record's exit line (the exit line's).
const FREE: &[(&str, &str, &str)] = &[];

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

/// A host socket the test serves itself, in a project whose host.json names the synthetic token.
struct Host {
    dir: tempfile::TempDir,
    listener: UnixListener,
}

impl Host {
    fn start() -> R<Host> {
        let dir = tempfile::Builder::new().prefix("m4t10s2b-f2-").tempdir()?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        let listener = UnixListener::bind(dir.path().join(".hoh/host.sock"))?;
        listener.set_nonblocking(true)?;
        std::fs::write(
            dir.path().join(".hoh/host.json"),
            json!({"pid": std::process::id(), "socket": dir.path().join(".hoh/host.sock"), "token": TOKEN})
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

/// The proxy, this test's own child.
struct Proxy {
    child: Child,
}

impl Proxy {
    fn start(host: &Host) -> R<Proxy> {
        let ready = host.project().join("proxy-ready.json");
        let mut child = Command::new(example()?)
            .arg("proxy")
            .args(["--project", &host.project().to_string_lossy()])
            .args(["--log", &host.cap().join("proxy.jsonl").to_string_lossy()])
            .args(["--capture", &host.cap().to_string_lossy()])
            .args([
                "--token-file",
                &host.project().join(".hoh/host.json").to_string_lossy(),
            ])
            .args(["--ready", &ready.to_string_lossy()])
            .args(["--parent", &std::process::id().to_string()])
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
        Ok(Proxy { child })
    }

    /// SIGTERM to the proxy (this test's own child): its exit status.
    fn stop(mut self) -> R<std::process::ExitStatus> {
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        )?;
        Ok(self.child.wait()?)
    }
}

/// `m4_measure replay --dir D` (its journal D/proxy.jsonl): (its exit code, the replay.json it wrote now).
fn replay(dir: &Path) -> R<(i32, Value)> {
    replay_with(dir, None)
}

/// [`replay`] with the metamorphic `seed` (none: the default one, the call records' digest).
fn replay_with(dir: &Path, seed: Option<u64>) -> R<(i32, Value)> {
    let path = dir.join("replay.json");
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let out = Command::new(example()?)
        .args(["replay", "--dir", &dir.to_string_lossy()])
        .args(seed.map_or_else(Vec::new, |s| vec!["--seed".to_owned(), s.to_string()]))
        .stdin(Stdio::null())
        .output()?;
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

/// The consumer's `tui_path.read_proxy` over the write-out in `dir`: its problems (empty: it reads the journal).
fn read_proxy(dir: &Path) -> R<Vec<String>> {
    let out = Command::new("python3")
        .arg("-c")
        .arg(
            "import json, sys\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')\n\
             import tui_path\njournal, problems = tui_path.read_proxy(Path(sys.argv[2]))\nprint(json.dumps(problems))",
        )
        .arg(repository())
        .arg(dir)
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

/// The write-out files the replay reads (the live journal last): copied to `to`.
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

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The sealed inputs of a write-out (the call records and both capture files): name -> sha256.
fn sealed(dir: &Path) -> R<Vec<(String, String)>> {
    ["proxy-calls.jsonl", "proxy-c2h.bin", "proxy-h2c.bin"]
        .iter()
        .map(|n| Ok(((*n).to_owned(), sha256_hex(&std::fs::read(dir.join(n))?))))
        .collect()
}

/// The live journal's lines, raw (split on `\n`, the final newline dropped).
fn raw_lines(log: &Path) -> R<Vec<Vec<u8>>> {
    let raw = std::fs::read(log)?;
    let body = raw
        .strip_suffix(b"\n")
        .ok_or("the journal does not end with a newline")?;
    Ok(body.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect())
}

fn write_raw(log: &Path, lines: &[Vec<u8>]) -> R {
    let mut text = Vec::new();
    for l in lines {
        text.extend_from_slice(l);
        text.push(b'\n');
    }
    std::fs::write(log, text)?;
    Ok(())
}

/// The call records' end record (the last record of proxy-calls.jsonl).
fn end_record(dir: &Path) -> R<Value> {
    let text = std::fs::read_to_string(dir.join("proxy-calls.jsonl"))?;
    let last = text.lines().last().ok_or("no call records")?;
    let end: Value = serde_json::from_str(last)?;
    assert_eq!(
        end["k"], "end",
        "the last call record is not the end record"
    );
    Ok(end)
}

/// C7.5: what an INVALID replay's output holds beyond its verdict, reasons and diagnostics (empty: nothing).
fn published(rep: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match rep["journal"].as_array().map_or(0, Vec::len) {
        0 => {}
        n => out.push(format!("{n} journal line(s)")),
    }
    if !rep["capture"]["exit"].is_null() {
        out.push("the exit line in the capture's account".to_owned());
    }
    if !rep["metamorphic"]["connections"].is_null() {
        out.push("the metamorphic connections".to_owned());
    }
    out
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

/// m4measure_replay.rs's scenario (every relay line kind the proxy writes on one run): pipelined requests (a JSON page
/// with its items, a HEAD, a 204), an interim 100 before a length-framed response, a command whose head is split
/// across client writes, a close-framed body, a chunked SSE stream with events split across writes and left open at
/// the stop.
fn scenario(host: &Host) -> R {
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
    wire.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 999\r\n\r\n",
    );
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    let gone = head("DELETE", "/v1/runs/r1/x", "", b"");
    client.write_all(&gone)?;
    take(&mut server, gone.len())?;
    let none = b"HTTP/1.1 204 No Content\r\n\r\n";
    server.write_all(none)?;
    assert_eq!(take(&mut client, none.len())?, none);
    drop(client);
    assert!(wait_hup(&server, 10), "the first relay did not end");
    drop(server);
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
    server.write_all(ok)?;
    assert_eq!(take(&mut client, ok.len())?, ok);
    drop(client);
    assert!(wait_hup(&server, 10), "the command's relay did not end");
    drop(server);
    let (mut client, mut server) = host.pair()?;
    let get = head("GET", "/v1/artifacts/a1", "Range: bytes=0-99\r\n", b"");
    client.write_all(&get)?;
    take(&mut server, get.len())?;
    let close = b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\n\r\nclose-framed body";
    server.write_all(close)?;
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got)?;
    assert_eq!(got, close);
    drop(client);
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
    Ok(())
}

/// One ended 3-byte response (Content-Length 3), the client's close ending the relay.
fn one_exchange(host: &Host) -> R {
    let (mut client, mut server) = host.pair()?;
    let get = head("GET", "/v1/artifacts/a1", "", b"");
    client.write_all(&get)?;
    assert_eq!(take(&mut server, get.len())?, get);
    let wire = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 3\r\n\r\n[1]";
    server.write_all(wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop(client);
    assert!(wait_hup(&server, 10), "the relay did not end");
    drop(server);
    Ok(())
}

/// R-406's preline case: a request line the client cut before its CRLF and closed (bytes the proxy accepted that no
/// request accounts for: an upload not delivered, the proxy's exit 1).
fn cut_request_line(host: &Host) -> R {
    let partial = b"POST /v1/commands HTTP/1.";
    let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
    let mut server = host.accept()?;
    client.write_all(partial)?;
    drop(client);
    let mut got = Vec::new();
    server.read_to_end(&mut got)?;
    assert_eq!(got, partial, "the accepted bytes were not passed on");
    drop(server);
    Ok(())
}

/// Grok's round-2 probe (`s2b-r6a-review2-grokA-evidence/probe.rs`): the proxy's socket (at the host's name after the
/// exchange) renamed away before the stop, so the names are not exchanged back (`swap_back.restored` false).
fn rename_the_proxy_socket(host: &Host) -> R {
    use std::os::unix::fs::MetadataExt as _;
    let ready: Value =
        serde_json::from_slice(&std::fs::read(host.project().join("proxy-ready.json"))?)?;
    let socket = PathBuf::from(ready["socket"].as_str().ok_or("ready socket")?);
    let meta = std::fs::symlink_metadata(&socket)?;
    assert_eq!(
        ready["ours"],
        json!([meta.dev(), meta.ino()]),
        "the host's name does not hold the proxy's socket"
    );
    std::fs::rename(&socket, host.project().join(".hoh/m4t10f2-moved.sock"))?;
    Ok(())
}

/// The journal line of `kind` (the first): its index.
fn index_of(lines: &[Value], kind: &str) -> usize {
    lines
        .iter()
        .position(|l| l["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} line"))
}

fn parsed(lines: &[Vec<u8>]) -> R<Vec<Value>> {
    Ok(lines
        .iter()
        .map(|l| serde_json::from_slice(l))
        .collect::<Result<_, _>>()?)
}

/// One edit's outcome: None when it is refused and nothing at all is published (C7.5), else why not.
fn refused(dir: &Path) -> R<(Option<String>, Value)> {
    let (code, rep) = replay(dir)?;
    let why = if rep["verdict"]["valid"] != false || code == 0 {
        Some(format!(
            "the replay is valid (exit {code}): {}",
            rep["verdict"]
        ))
    } else {
        let left = published(&rep);
        (!left.is_empty()).then(|| format!("an INVALID replay publishes {left:?}"))
    };
    Ok((why, rep))
}

/// R-1300 (Grok's round-2 report, its run-head/observations.json; Codex's attempt-1 restore.diff): on a real capture
/// whose names were not exchanged back (the proxy's exit 0), only proxy.jsonl edited: `exit.status` 7, `begin.pid` - 1,
/// `swap_back.restored` true (a JSON edit), and Codex's raw `"restored":false` -> `"restored":true`. Each is refused as
/// `unrecorded_line` (a lifecycle line not its `line` record's bytes, the exit line not the end record's), the edited
/// value is never published, and the consumer refuses the write-out. The call records and the capture files are
/// unchanged.
#[test]
fn t10s2b_r6_fix2_r1300_lifecycle_and_exit_edits_are_unrecorded() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(&host)?;
    one_exchange(&host)?;
    rename_the_proxy_socket(&host)?;
    let status = proxy.stop()?;
    assert_eq!(status.code(), Some(0), "the proxy's exit: {status}");
    let cap = host.cap();
    let lines = raw_lines(&cap.join("proxy.jsonl"))?;
    let originals = parsed(&lines)?;
    let (code, control) = replay(&cap)?;
    assert_eq!(code, 0, "{}", control["verdict"]);
    assert_eq!(control["journal"], json!(originals));
    let swap = index_of(&originals, "swap_back");
    assert_eq!(
        originals[swap]["restored"], false,
        "the names were exchanged back"
    );
    let seal = sealed(&cap)?;
    type Edit = Box<dyn Fn(&mut Vec<Vec<u8>>, &[Value])>;
    let json_edit = |kind: &'static str, f: fn(&mut Value)| -> Edit {
        Box::new(move |raw: &mut Vec<Vec<u8>>, lines: &[Value]| {
            let at = index_of(lines, kind);
            let mut v = lines[at].clone();
            f(&mut v);
            raw[at] = v.to_string().into_bytes();
        })
    };
    let rows: Vec<(&str, Edit)> = vec![
        (
            "grok_exit_status_7",
            json_edit("exit", |l| l["status"] = json!(7)),
        ),
        (
            "grok_begin_pid_minus_1",
            json_edit("begin", |l| {
                l["pid"] = json!(l["pid"].as_i64().unwrap() - 1);
            }),
        ),
        (
            "grok_restored_true",
            json_edit("swap_back", |l| l["restored"] = json!(true)),
        ),
        (
            "codex_swap_back_restored",
            Box::new(|raw: &mut Vec<Vec<u8>>, lines: &[Value]| {
                let at = index_of(lines, "swap_back");
                let text = String::from_utf8(raw[at].clone()).unwrap();
                assert!(text.contains("\"restored\":false"), "{text}");
                raw[at] = text
                    .replace("\"restored\":false", "\"restored\":true")
                    .into_bytes();
            }),
        ),
    ];
    let mut table = Vec::new();
    let mut failed = Vec::new();
    for (name, edit) in &rows {
        let dir = host.project().join(name);
        copy_dir(&cap, &dir)?;
        let mut raw = lines.clone();
        edit(&mut raw, &originals);
        assert_ne!(raw, lines, "{name}: no edit");
        write_raw(&dir.join("proxy.jsonl"), &raw)?;
        let (why, rep) = refused(&dir)?;
        let problems = rep["verdict"]["journal_problems"].to_string();
        let why = why.or_else(|| {
            (!problems.contains("unrecorded_line"))
                .then(|| format!("refused, but not as unrecorded_line: {problems}"))
        });
        let consumer = read_proxy(&dir)?;
        let why = why.or_else(|| {
            consumer
                .is_empty()
                .then(|| "the consumer reads the edited journal".to_owned())
        });
        assert_eq!(sealed(&dir)?, seal, "{name}: a sealed file changed");
        table.push(json!({"row": name, "refused": why.is_none(), "journal_problems": rep["verdict"]["journal_problems"],
                          "consumer": consumer.iter().take(2).collect::<Vec<_>>()}));
        if let Some(why) = why {
            failed.push(format!("{name}: {why}"));
        }
    }
    println!("{}", serde_json::to_string_pretty(&table)?);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

/// C5.2: the main thread computes the exit status once: the end record of the call records holds the exit line's exact
/// bytes, the journal's last line is that line, the published exit line is it, and the real process exit code is its
/// status; for a complete capture (exit 0) and an upload not delivered (exit 1). The exit line edited to the other
/// status (only proxy.jsonl) is refused as `unrecorded_line` and not published.
#[test]
fn t10s2b_r6_fix2_c5_the_real_exit_code_is_the_sealed_status() -> R {
    type Make = fn(&Host) -> R;
    let cases: [(&str, Make, i32); 2] = [
        ("complete", one_exchange, 0),
        ("upload_not_delivered", cut_request_line, 1),
    ];
    let mut failed = Vec::new();
    for (name, make, want) in cases {
        let host = Host::start()?;
        let proxy = Proxy::start(&host)?;
        make(&host)?;
        let code = proxy.stop()?.code().ok_or("the proxy ended by a signal")?;
        assert_eq!(code, want, "{name}: the proxy's exit");
        let cap = host.cap();
        let lines = raw_lines(&cap.join("proxy.jsonl"))?;
        let originals = parsed(&lines)?;
        // The exit line edited to the other status: refused, not published.
        let dir = host.project().join("edited");
        copy_dir(&cap, &dir)?;
        let mut raw = lines.clone();
        let last = raw.len() - 1;
        let mut exit = originals[last].clone();
        assert_eq!(exit["kind"], "exit", "{name}: the last line");
        exit["status"] = json!(1 - code);
        raw[last] = exit.to_string().into_bytes();
        write_raw(&dir.join("proxy.jsonl"), &raw)?;
        if let (Some(why), _) = refused(&dir)? {
            failed.push(format!(
                "{name}: status {} for exit {code}: {why}",
                1 - code
            ));
            continue;
        }
        // The sealed status: the end record's exit line, byte for byte the journal's last line.
        let end = end_record(&cap)?;
        let Some(sealed_line) = end["exit"].as_str() else {
            failed.push(format!(
                "{name}: the end record holds no exit line: {}",
                end.to_string().chars().take(200).collect::<String>()
            ));
            continue;
        };
        if sealed_line.as_bytes() != lines[last].as_slice() {
            failed.push(format!(
                "{name}: the end record's exit line is not the journal's last line"
            ));
            continue;
        }
        let (rc, rep) = replay(&cap)?;
        let published = rep["journal"]
            .as_array()
            .and_then(|a| a.last())
            .cloned()
            .unwrap_or(Value::Null);
        let sealed_status = serde_json::from_str::<Value>(sealed_line)?["status"].clone();
        if rc != 0
            || published["kind"] != "exit"
            || published["status"] != json!(code)
            || sealed_status != json!(code)
        {
            failed.push(format!(
                "{name}: exit code {code}, sealed status {sealed_status}, published {published} (replay exit {rc}: {})",
                rep["verdict"]
            ));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

#[derive(Debug, Clone)]
enum Step {
    Key(String),
    At(usize),
}

/// Every leaf of `v` (a scalar, or an empty array or object) with its path.
fn leaves(v: &Value, path: &mut Vec<Step>, out: &mut Vec<(Vec<Step>, Value)>) {
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, x) in m {
                path.push(Step::Key(k.clone()));
                leaves(x, path, out);
                path.pop();
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for (i, x) in a.iter().enumerate() {
                path.push(Step::At(i));
                leaves(x, path, out);
                path.pop();
            }
        }
        _ => out.push((path.clone(), v.clone())),
    }
}

fn path_name(path: &[Step]) -> String {
    path.iter()
        .map(|s| match s {
            Step::Key(k) => k.clone(),
            Step::At(i) => i.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn set(v: &mut Value, path: &[Step], to: Value) {
    let mut at = v;
    for s in path {
        at = match s {
            Step::Key(k) => &mut at[k.as_str()],
            Step::At(i) => &mut at[*i],
        };
    }
    *at = to;
}

/// A one-byte edit of `s`: its last byte to another ASCII byte (an empty string gets one byte).
fn one_byte(s: &str) -> String {
    let mut b = s.as_bytes().to_vec();
    match b.last().copied() {
        None => "x".to_owned(),
        Some(c) if c.is_ascii() => {
            let last = b.len() - 1;
            b[last] = match c {
                b'z' => b'a',
                b'Z' => b'A',
                b'9' => b'0',
                c if c.is_ascii_alphanumeric() => c + 1,
                _ => b'x',
            };
            String::from_utf8(b).unwrap()
        }
        Some(_) => {
            let mut t = s.to_owned();
            t.pop();
            t.push('x');
            t
        }
    }
}

/// C5.5's edits of one leaf: (label, the new value).
fn edits(v: &Value) -> Vec<(&'static str, Value)> {
    match v {
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => vec![("+1", json!(i + 1)), ("-1", json!(i - 1))],
            (None, Some(u), _) => vec![("+1", json!(u.wrapping_add(1))), ("-1", json!(u - 1))],
            (_, _, Some(f)) => vec![("+1", json!(f + 1.0)), ("-1", json!(f - 1.0))],
            _ => unreachable!("a JSON number"),
        },
        Value::Bool(b) => vec![("flipped", json!(!b))],
        Value::String(s) => vec![("one byte", json!(one_byte(s)))],
        Value::Null => vec![("null to 0", json!(0))],
        Value::Array(_) => vec![("[] to [0]", json!([0]))],
        Value::Object(_) => vec![("{} to {x: 0}", json!({"x": 0}))],
    }
}

/// C5.5 (the class, not the instance): on a real capture (the scenario: every relay line kind; begin, accept, stop,
/// swap_back and exit), for EVERY line of proxy.jsonl and EVERY JSON field in it, the journal with that one edit (only
/// proxy.jsonl; the call records and both capture files byte-identical) is refused (not valid, exit non-zero) and
/// publishes nothing at all (C7.5). An edit the replay accepts fails the test unless [`FREE`] names its (kind, field) with a reason; FREE is empty. The counts go to stdout.
#[test]
fn t10s2b_r6_fix2_c5_every_field_of_every_journal_line_is_sealed() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(&host)?;
    scenario(&host)?;
    let status = proxy.stop()?;
    assert!(status.success(), "the proxy's exit: {status}");
    let cap = host.cap();
    let lines = raw_lines(&cap.join("proxy.jsonl"))?;
    let originals = parsed(&lines)?;
    for (i, (raw, v)) in lines.iter().zip(&originals).enumerate() {
        assert_eq!(
            v.to_string().as_bytes(),
            raw.as_slice(),
            "line {i}: its JSON does not re-serialize to its own bytes (an edit would change more than one value)"
        );
    }
    let scratch = host.project().join("sweep");
    copy_dir(&cap, &scratch)?;
    let seal = sealed(&scratch)?;
    let (code, control) = replay(&scratch)?;
    assert_eq!(code, 0, "{}", control["verdict"]);
    assert_eq!(control["journal"], json!(originals), "the control");
    let kinds: std::collections::BTreeSet<&str> = originals
        .iter()
        .filter_map(|l| l["kind"].as_str())
        .collect();
    for kind in [
        "begin",
        "accept",
        "stop",
        "swap_back",
        "exit",
        "request",
        "response",
        "body",
        "body_end",
        "event",
        "command",
        "relay_end",
    ] {
        assert!(
            kinds.contains(kind),
            "the capture has no {kind} line: {kinds:?}"
        );
    }
    let (mut fields, mut runs) = (0usize, 0usize);
    let mut accepted = Vec::new();
    let mut free_used = std::collections::BTreeSet::new();
    for (i, v) in originals.iter().enumerate() {
        let kind = v["kind"].as_str().unwrap_or("?").to_owned();
        let mut found = Vec::new();
        leaves(v, &mut Vec::new(), &mut found);
        for (path, leaf) in found {
            fields += 1;
            let name = path_name(&path);
            for (label, to) in edits(&leaf) {
                runs += 1;
                let mut e = v.clone();
                set(&mut e, &path, to);
                assert_ne!(&e, v, "line {i} {kind}.{name} {label}: no edit");
                let mut raw = lines.clone();
                raw[i] = e.to_string().into_bytes();
                write_raw(&scratch.join("proxy.jsonl"), &raw)?;
                let (why, _) = refused(&scratch)?;
                if let Some(why) = why {
                    if let Some(f) = FREE.iter().find(|(k, p, _)| *k == kind && *p == name) {
                        free_used.insert((f.0, f.1));
                        continue;
                    }
                    accepted.push(format!(
                        "line {i} {kind}.{name} {label}: {}",
                        why.chars().take(160).collect::<String>()
                    ));
                }
            }
        }
    }
    assert_eq!(sealed(&scratch)?, seal, "a sealed file changed");
    println!(
        "sweep: {} lines, {fields} fields, {runs} edits, {} accepted, {} allowlisted (FREE has {} entries)",
        originals.len(),
        accepted.len(),
        free_used.len(),
        FREE.len()
    );
    assert!(
        accepted.is_empty(),
        "{} of {runs} single-field edits of proxy.jsonl were not refused:\n{}",
        accepted.len(),
        accepted.join("\n")
    );
    assert_eq!(
        free_used.len(),
        FREE.len(),
        "an allowlist entry is not needed"
    );
    Ok(())
}

/// The leaves where two JSON values differ (a leaf of one that the other lacks too).
fn changed(a: &Value, b: &Value) -> std::collections::BTreeSet<String> {
    let map = |v: &Value| {
        let mut found = Vec::new();
        leaves(v, &mut Vec::new(), &mut found);
        found
            .into_iter()
            .map(|(p, v)| (path_name(&p), v))
            .collect::<std::collections::BTreeMap<String, Value>>()
    };
    let (a, b) = (map(a), map(b));
    a.keys()
        .chain(b.keys())
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect()
}

/// Amendment 5 C7.2, C7.6: the sealed records' fields whose edit the replay does not refuse: (record kind, field, the
/// published fields that change with it, each with its reason); every other field of replay.json is equal under each of
/// two metamorphic seeds.
type Equivalent = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
const EQUIVALENT: &[Equivalent] = &[
    (
        "end",
        "write_out_ns",
        &[(
            "capture.write_out_ns",
            "the write-out's own duration, in no line: replay.json copies the end record",
        )],
    ),
    (
        "end",
        "token.known",
        &[(
            "capture.token.known",
            "how many distinct values were masked: the values are gone, so nothing sealed can recount them",
        )],
    ),
    (
        "end",
        "token.header_values",
        &[(
            "capture.token.header_values",
            "how many header values were masked, in no line: replay.json copies the end record",
        )],
    ),
];
/// What only the consumer refuses (tui_path.read_proxy): the test option's flag.
const CONSUMER: &[(&str, &str)] = &[("end", "cap_option")];

/// R-1502 (Amendment 5 C7.2) for the proxy's half: the sweep on the sealed side: for EVERY `line` and `end` record of a
/// real capture's proxy-calls.jsonl and EVERY JSON field in it, one edit each (only proxy-calls.jsonl): refused with
/// nothing published, or listed in [`EQUIVALENT`] and proved so field by field under two seeds, or in [`CONSUMER`] and
/// refused there. The counts go to stdout.
#[test]
fn t10s2b_r6b_fix1_every_field_of_every_sealed_proxy_record_is_sealed() -> R {
    const SEEDS: [u64; 2] = [4242, 77];
    let host = Host::start()?;
    let proxy = Proxy::start(&host)?;
    scenario(&host)?;
    let status = proxy.stop()?;
    assert!(status.success(), "the proxy's exit: {status}");
    let dir = host.project().join("sealed sweep");
    copy_dir(&host.cap(), &dir)?;
    let calls = dir.join("proxy-calls.jsonl");
    let recs = parsed(&raw_lines(&calls)?)?;
    let base: Vec<Value> = SEEDS
        .iter()
        .map(|seed| replay_with(&dir, Some(*seed)).map(|r| r.1))
        .collect::<R<_>>()?;
    let (mut total, mut fields, mut runs, mut refusals) = (0usize, 0usize, 0usize, 0usize);
    let (mut equivalent, mut consumer) = (0usize, 0usize);
    let mut accepted = Vec::new();
    for (i, r) in recs.iter().enumerate() {
        let kind = r["k"].as_str().unwrap_or("?").to_owned();
        if !["line", "end"].contains(&kind.as_str()) {
            continue;
        }
        total += 1;
        let mut found = Vec::new();
        leaves(r, &mut Vec::new(), &mut found);
        for (path, leaf) in found {
            fields += 1;
            let name = path_name(&path);
            for (label, to) in edits(&leaf) {
                runs += 1;
                let mut edited = recs.clone();
                set(&mut edited[i], &path, to);
                let text: Vec<Vec<u8>> =
                    edited.iter().map(|r| r.to_string().into_bytes()).collect();
                write_raw(&calls, &text)?;
                let what = format!("record {i} {kind}.{name} {label}");
                let mut apart = Vec::new();
                for (seed, base) in SEEDS.iter().zip(&base) {
                    let (code, rep) = replay_with(&dir, Some(*seed))?;
                    let valid = code == 0 || rep["verdict"]["valid"] != false;
                    if !valid {
                        let left = published(&rep);
                        if !left.is_empty() {
                            accepted.push(format!("{what}: refused, published {left:?}"));
                        } else if *seed == SEEDS[0] {
                            refusals += 1;
                        }
                        break;
                    }
                    apart.push(changed(base, &rep));
                }
                let Some(first) = apart.first() else {
                    continue;
                };
                let listed = EQUIVALENT
                    .iter()
                    .find(|(k, f, _)| *k == kind && *f == name)
                    .map(|(_, _, may)| may.iter().map(|(f, _)| (*f).to_owned()).collect());
                if listed.is_some_and(|may| apart.iter().all(|a| *a == may)) {
                    equivalent += 1;
                } else if CONSUMER.contains(&(kind.as_str(), name.as_str()))
                    && !read_proxy(&dir)?.is_empty()
                {
                    consumer += 1;
                } else {
                    accepted.push(format!("{what}: the replay is valid, changed {first:?}"));
                }
            }
        }
    }
    let valid = accepted.iter().filter(|a| a.contains("is valid")).count();
    println!(
        "sealed proxy sweep: {total} records, {fields} fields, {runs} edits: {refusals} refused, {equivalent} \
         equivalent, {consumer} refused by the consumer, {} not sealed ({valid} of them leave the replay valid)",
        accepted.len()
    );
    accepted.sort_by_key(|a| !a.contains("is valid"));
    assert!(
        accepted.is_empty(),
        "{} of {runs} single-field edits of the sealed records are neither refused nor equivalent ({valid} leave the \
         replay valid):\n{}",
        accepted.len(),
        accepted
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(equivalent > 0 && consumer == 1, "{equivalent} {consumer}");
    Ok(())
}

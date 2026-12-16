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

mod m4measure_sweep;
use m4measure_sweep::{
    Capture, Equivalent, Half, KNOWN_MAX, SEEDS, bounds, classes, edits, leaves, line_kinds, named,
    path_name, path_of, published, rows, schema, set, shapes, sweep, undeclared, v_fields,
    write_out_bound,
};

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
        Proxy::start_with(host, &[])
    }

    /// The proxy with `extra` options.
    fn start_with(host: &Host, extra: &[&str]) -> R<Proxy> {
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

/// C7.2, C9.4, C12.4: the sealed fields whose edit the replay does not refuse, each with why; nothing it publishes changes
/// with them. `token.header_values` is re-derived (R-1601) and no field is refused by the consumer alone (R-1600).
const EQUIVALENT: &[Equivalent] = &[
    ("*", "ns", STAMP),
    ("*", "pre", STAMP),
    (
        "end",
        "write_out_ns",
        "the write-out's own duration, in no line: bounded by the sealed stamps beside it, and not published",
    ),
    (
        "end",
        "token.known",
        "how many distinct values were masked: the values are gone, so within its bounds nothing sealed can recount \
         them; not published",
    ),
];
/// The stamps of a call (C9.2-V): no argument or result of the replayed code; their order is kept.
const STAMP: &str =
    "the call's own stamp between its neighbours': in no line, and the relay's code reads no clock";

/// The proxy's production cap (proxy_env.rs CAP), given explicitly: the option used, its number the default's.
const DEFAULT_CAP: &str = "1073741824";

/// The connections of [`values`] and the request heads of each, the header values of one head.
const HEADS: usize = 3;
const VALUES: usize = 30;

/// One connection whose request heads carry the host's token and 63 other values of [`KNOWN_MAX`]'s 64, each of 16
/// bytes or more, the host's again in every other line: the known set full, the header values more than it.
fn values(host: &Host) -> R {
    let (mut client, mut server) = host.pair()?;
    let mut next = 0;
    for h in 0..HEADS {
        let mut get = format!("GET /v1/artifacts/a{h} HTTP/1.1\r\nHost: localhost\r\n");
        for _ in 0..VALUES {
            let value = if next < usize::try_from(KNOWN_MAX)? - 1 {
                next += 1;
                format!("m4t10-other-value-{next:04}")
            } else {
                TOKEN.to_owned()
            };
            get.push_str(&format!("X-HoH-Token: {value}\r\n"));
        }
        get.push_str("Content-Length: 0\r\n\r\n");
        client.write_all(get.as_bytes())?;
        assert_eq!(take(&mut server, get.len())?, get.as_bytes());
        let wire =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 3\r\n\r\n[1]";
        server.write_all(wire)?;
        assert_eq!(take(&mut client, wire.len())?, wire);
    }
    drop(client);
    assert!(wait_hup(&server, 10), "the relay did not end");
    Ok(())
}

/// A proxy run of `traffic` with `extra` options: its host (the capture in it), the proxy's exit code checked.
fn captured(extra: &[&str], code: i32, traffic: fn(&Host) -> R) -> R<Host> {
    let host = Host::start()?;
    let proxy = Proxy::start_with(&host, extra)?;
    traffic(&host)?;
    let status = proxy.stop()?;
    assert_eq!(status.code(), Some(code), "the proxy's exit: {status}");
    Ok(host)
}

/// The proxy's captures of the sweep and the schema test, each with the largest known set its header values allow (the
/// host's value and one a value of 16 bytes or more): an ordinary run, the edge run (an explicit `--capture-cap` equal
/// to the production cap), the empty run (no connection), the failure (an upload cut in its request line: exit 1).
fn captures() -> R<Vec<(&'static str, Host, u64)>> {
    Ok(vec![
        ("ordinary", captured(&[], 0, scenario)?, 7),
        (
            "edge",
            captured(&["--capture-cap", DEFAULT_CAP], 0, one_exchange)?,
            2,
        ),
        ("empty", captured(&[], 0, |_| Ok(()))?, 1),
        ("failed", captured(&[], 1, cut_request_line)?, 1),
    ])
}

fn capture(name: &'static str, host: &Host) -> R<Capture> {
    let dir = host.project().join("sweep of the sealed records");
    copy_dir(&host.cap(), &dir)?;
    Ok(Capture {
        name,
        dir,
        calls: "proxy-calls.jsonl",
        half: Half::Proxy,
    })
}

fn call_records(cap: &Capture) -> R<Vec<Value>> {
    parsed(&raw_lines(&cap.dir.join(cap.calls))?)
}

/// R-1502 (Amendment 5 C7.2), R-1601, R-1603, R-1604 (C9.4) for the proxy's half: the sweep on the sealed side: every
/// edit (by value of every `line` and `end` record; of the schema: a field deleted, of another type, an unknown one; of
/// each bound) of the proxy's call records of four real runs (an ordinary one, the edge run whose option names the
/// production cap, one without a connection, a failed one), only proxy-calls.jsonl: refused with nothing published
/// under every seed, or listed in [`EQUIVALENT`] and proved so field by field under every seed. The counts go to
/// stdout.
#[test]
fn t10s2b_r6b_fix1_every_field_of_every_sealed_proxy_record_is_sealed() -> R {
    let runs = captures()?;
    let mut sealed = Vec::new();
    for (name, host, known_max) in &runs {
        sealed.push((capture(name, host)?, *known_max));
    }
    sweep(&sealed, EQUIVALENT, &example()?)
}

/// R-1600, R-1601, R-1603 (C9.4): the round-2 report's edits of the proxy's end record as named rows, each refused with
/// nothing published under every seed: `known` 2 and `header_values` 1 without a connection, `known` 65 and
/// `header_values` 0 of a capture that holds six, the option's flag true -> false on the edge run, the write-out's
/// duration -1, an object, deleted, the streams a number and absent, the overflow deleted, a field added.
#[test]
fn t10s2b_r6b_fix2_the_round_2_proxy_end_edits_are_refused() -> R {
    let mut open = Vec::new();
    for (name, host, _) in captures()? {
        let cap = capture(name, &host)?;
        let recs = call_records(&cap)?;
        let (last, end) = (recs.len() - 1, &recs[recs.len() - 1]);
        let with = |field: &str, to: Value| {
            let mut e = end.clone();
            set(&mut e, &path_of(field), to);
            e
        };
        let without = |field: &str| {
            let mut e = end.clone();
            e.as_object_mut().unwrap().remove(field);
            e
        };
        let rows = match name {
            "empty" => vec![
                ("known 1 -> 2", with("token.known", json!(2))),
                (
                    "header_values 0 -> 1",
                    with("token.header_values", json!(1)),
                ),
                ("write_out_ns -1", with("write_out_ns", json!(-1))),
                ("write_out_ns an object", with("write_out_ns", json!({}))),
                ("write_out_ns deleted", without("write_out_ns")),
                (
                    "write_out_ns past the exit line",
                    with("write_out_ns", json!(write_out_bound(&recs)? + 1)),
                ),
                ("conns a number", with("conns", json!(7))),
                ("conns absent", without("conns")),
                ("overflow deleted", without("overflow")),
                ("a field added", with("note", json!(1))),
            ],
            "ordinary" => {
                assert_eq!(end["token"]["header_values"], json!(6));
                vec![
                    ("known 1 -> 65", with("token.known", json!(65))),
                    (
                        "header_values 6 -> 0",
                        with("token.header_values", json!(0)),
                    ),
                ]
            }
            "edge" => {
                assert_eq!(end["cap_option"], json!(true), "the option was used");
                // The report a consumer judges is `m4_measure replay`'s: the producer's own has no exit line, so it is
                // not the sealed journal (R-1851).
                let dir = host.project().join("the edge run replayed");
                copy_dir(&host.cap(), &dir)?;
                assert_eq!(replay(&dir)?.0, 0, "the edge run's replay");
                let refused = read_proxy(&dir)?;
                assert!(
                    refused.iter().any(|p| p.contains("cap_option")),
                    "the consumer refuses the edge run: {refused:?}"
                );
                vec![("cap_option true -> false", with("cap_option", json!(false)))]
            }
            _ => continue,
        };
        let rows = rows
            .into_iter()
            .map(|(what, e)| (what.to_owned(), last, e))
            .collect();
        open.extend(named(&cap, rows, &example()?)?);
    }
    assert!(open.is_empty(), "{}", open.join("\n"));
    Ok(())
}

/// R-1601 (C9.2-V): the known set's own bound, where the header values allow more: a capture whose heads carry 64
/// distinct values (the host's and 63 others) and 90 header values is valid with `known` 64 (the producer's bound
/// itself); one more is refused, with the overflow's flag false or true.
#[test]
fn t10s2b_r6b_fix2_the_known_set_is_bounded_where_the_headers_allow_more() -> R {
    let host = captured(&[], 0, values)?;
    let cap = capture("values", &host)?;
    let recs = call_records(&cap)?;
    let (last, end) = (recs.len() - 1, &recs[recs.len() - 1]);
    let headers = u64::try_from(HEADS * VALUES)?;
    assert_eq!(
        (&end["token"]["known"], &end["token"]["header_values"]),
        (&json!(KNOWN_MAX), &json!(headers)),
        "the capture's account"
    );
    let mut edited = Vec::new();
    for overflow in [false, true] {
        let mut e = end.clone();
        e["token"]["known"] = json!(KNOWN_MAX + 1);
        e["token"]["set_overflow"] = json!(overflow);
        edited.push((format!("known 65, set_overflow {overflow}"), last, e));
    }
    // Every predicate's bound on this capture too (the sweep's captures hold no known set near the bound).
    for (field, label, to, allowed) in bounds(&recs, 1 + headers)? {
        if !allowed {
            let mut e = end.clone();
            set(&mut e, &path_of(field), to);
            edited.push((format!("{field} {label}"), last, e));
        }
    }
    let open = named(&cap, edited, &example()?)?;
    assert!(open.is_empty(), "{}", open.join("\n"));
    Ok(())
}

/// The rows of the schema these runs do not reach, with who does: the unit tests of proxy_env.rs drive the live Env
/// there.
const UNREACHED: &[&str] = &[
    "relay socket err",
    "relay connect err",
    "relay nonblock err",
    "relay poll err",
    "relay sleep",
    "relay read intr",
    "relay read again",
    "relay read err",
    "relay write again",
    "relay write intr",
    "relay write err",
    "relay shutdown err",
];

/// C9.1: every record, the end record and every journal line the proxy writes on each of its paths (an ordinary run, the
/// option used, no connection, a failure) has exactly the key set and the types of its row of the one schema
/// (examples/m4_measure/schema.rs, printed by `m4_measure schema`); the rows no run here reaches are the listed ones.
#[test]
fn t10s2b_r6b_fix2_the_proxys_records_are_the_schemas() -> R {
    let table = schema(&example()?)?;
    let (mut wrong, mut reached) = (Vec::new(), std::collections::BTreeSet::new());
    for (name, host, _) in captures()? {
        let cap = capture(name, &host)?;
        let journal = parsed(&raw_lines(&cap.dir.join("proxy.jsonl"))?)?;
        let (apart, rows) = shapes(&table, Half::Proxy, &call_records(&cap)?, &journal);
        wrong.extend(apart.into_iter().map(|why| format!("{name}: {why}")));
        reached.extend(rows);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let missed: Vec<String> = rows(&table, Half::Proxy)
        .into_iter()
        .filter(|r| !reached.contains(r) && !UNREACHED.contains(&r.as_str()))
        .collect();
    assert!(missed.is_empty(), "rows no run reaches: {missed:?}");
    assert_eq!(line_kinds(&table, Half::Proxy), 24);
    Ok(())
}

// ---- fix 3 (round 3, Amendment 7 C11-C13) --------------------------------------------------------------------------

/// The call records of `recs` written to `dir`.
fn write_records(dir: &Path, recs: &[Value]) -> R {
    let lines: Vec<Vec<u8>> = recs.iter().map(|r| r.to_string().into_bytes()).collect();
    write_raw(&dir.join("proxy-calls.jsonl"), &lines)
}

/// `m4_measure replay --dir D` with `args` as a user runs it, whatever replay.json is there: (its exit code, the
/// replay.json left: None when there is none or it is no JSON file).
fn replay_over(dir: &Path, args: &[&str]) -> R<(i32, Option<Value>)> {
    let out = Command::new(example()?)
        .args(["replay", "--dir", &dir.to_string_lossy()])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    let rep = std::fs::read(dir.join("replay.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    Ok((out.status.code().unwrap_or(-1), rep))
}

/// The journal lines `tui_path.read_proxy` takes from `dir`.
fn lines_read(dir: &Path) -> R<usize> {
    let out = Command::new("python3")
        .arg("-c")
        .arg(
            "import sys\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')\n\
             import tui_path\nprint(len(tui_path.read_proxy(Path(sys.argv[2]))[0]))",
        )
        .arg(repository())
        .arg(dir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    Ok(String::from_utf8(out.stdout)?.trim().parse()?)
}

/// R-1700 (C11) for the proxy's half: an undeclared field of a sealed record that holds the journal: the INVALID
/// replay.json holds the DIAGNOSTICS schema only, under every seed.
#[test]
fn t10s2b_r6b_fix3_r1700_an_undeclared_field_never_reaches_the_proxys_output() -> R {
    let host = captured(&[], 0, scenario)?;
    let cap = capture("ordinary", &host)?;
    let table = schema(&example()?)?;
    let recs = call_records(&cap)?;
    let journal = parsed(&raw_lines(&cap.dir.join("proxy.jsonl"))?)?;
    let text = std::fs::read_to_string(cap.dir.join("proxy.jsonl"))?;
    let last = recs.len() - 1;
    let rows: [(&str, usize, &[&str], Value); 4] = [
        ("end.journal", last, &["journal"], json!(journal)),
        ("end.anything", last, &["anything"], json!(text)),
        (
            "end.token.journal",
            last,
            &["token", "journal"],
            json!(journal),
        ),
        ("record 1's journal", 1, &["journal"], json!(journal)),
    ];
    let mut wrong = Vec::new();
    for (name, at, path, to) in rows {
        let mut edited = recs.clone();
        let mut v = &mut edited[at];
        for k in path {
            v = &mut v[*k];
        }
        *v = to;
        write_records(&cap.dir, &edited)?;
        for seed in SEEDS {
            let (code, rep) = replay_with(&cap.dir, Some(seed))?;
            let held = undeclared(&rep, &table);
            if code == 0 || rep["verdict"]["valid"] != json!(false) || !held.is_empty() {
                let kept = rep["capture"]["journal"].as_array().map_or(0, Vec::len);
                wrong.push(format!(
                    "{name}, seed {seed}: exit {code}, {kept} line(s) in capture.journal, {held:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The call records' text with the record at `at` beginning with `first` (a key it holds again later), in `dir`.
fn repeat_key(dir: &Path, at: usize, first: &str) -> R {
    let path = dir.join("proxy-calls.jsonl");
    let mut lines = raw_lines(&path)?;
    let rest = lines[at].split_off(1);
    lines[at] = [b"{", first.as_bytes(), b",", &rest].concat();
    write_raw(&path, &lines)
}

/// R-1702 (C12.1), R-1705 (C13.3), R-1709 (C13.2) for the proxy: in a directory that holds a valid report first: each
/// edit of its call records ends the replay with exit 1 (never a panic) and an INVALID report that names
/// `sealed_record`: a write's and a read's count 2^64 - 1 (the round-3 report's); a poll with three ready of its two
/// descriptors, with an event the relay did not ask, with more than 16 bits; a repeated key in a call record and in the
/// end record.
#[test]
fn t10s2b_r6b_fix3_r1702_r1705_r1709_the_proxys_bounds_are_sealed_records() -> R {
    let host = captured(&[], 0, scenario)?;
    let cap = capture("ordinary", &host)?;
    let recs = call_records(&cap)?;
    let seen = |what: &str, is: &dyn Fn(&Value) -> bool| {
        recs.iter().position(is).ok_or(format!("no {what}"))
    };
    let write = seen("write", &|r| r["k"] == "write" && r["r"] == "n")?;
    let read = seen("read", &|r| r["k"] == "read" && r["r"] == "n")?;
    let poll = seen("poll of both sides with an event", &|r| {
        r["k"] == "poll" && r["ec"].is_u64() && r["eh"].is_u64() && r["rc"].as_u64() > Some(0)
    })?;
    let number = |at: usize, field: &'static str, to: u64| {
        let mut edited = recs.clone();
        edited[at][field] = json!(to);
        move |dir: &Path| write_records(dir, &edited)
    };
    let events = recs[poll]["rc"].as_u64().ok_or("rc")?;
    let free = [4u64, 2, 64]
        .into_iter()
        .find(|b| recs[poll]["ec"].as_u64().is_some_and(|ec| ec & b == 0))
        .ok_or("an event not asked")?;
    let last = recs.len() - 1;
    type Make<'a> = Box<dyn Fn(&Path) -> R + 'a>;
    let rows: Vec<(&str, Make<'_>)> = vec![
        ("write.n 2^64 - 1", Box::new(number(write, "n", u64::MAX))),
        ("read.n 2^64 - 1", Box::new(number(read, "n", u64::MAX))),
        ("poll.r 3 of 2", Box::new(number(poll, "r", 3))),
        (
            "poll.rc with an event not asked",
            Box::new(number(poll, "rc", events | free)),
        ),
        (
            "poll.rc past 16 bits",
            Box::new(number(poll, "rc", events | 1 << 16)),
        ),
        (
            "a call record's k twice",
            Box::new(|d| repeat_key(d, read, "\"k\":\"write\"")),
        ),
        (
            "the end record's cap_option twice",
            Box::new(move |d| repeat_key(d, last, "\"cap_option\":true")),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, make) in rows {
        let dir = host.project().join("over a report");
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&host.cap(), &dir)?;
        assert_eq!(replay(&dir)?.0, 0, "the control");
        make(&dir)?;
        let (code, rep) = replay_over(&dir, &[])?;
        let rep = rep.unwrap_or(Value::Null);
        let named = rep["verdict"].to_string().contains("sealed_record");
        if code != 1 || rep["verdict"]["valid"] != json!(false) || !named {
            wrong.push(format!(
                "{name}: the replay ends with exit {code}, the report there: valid {}, sealed_record {named}; the \
                 consumer takes {} line(s), its problems {:?}",
                rep["verdict"]["valid"],
                lines_read(&dir)?,
                read_proxy(&dir)?
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// C12.1: the replay's first action after its options is to remove the report it will write, the new one is renamed into
/// place last: a replay that cannot write its report (a directory at its temporary name) exits non-zero and leaves
/// none, the valid one that was there included; a target it cannot remove (a directory) is a non-zero exit; a usage
/// error touches nothing.
#[test]
fn t10s2b_r6b_fix3_r1702_the_replay_removes_its_report_first() -> R {
    let host = captured(&[], 0, one_exchange)?;
    let cap = host.cap();
    let mut wrong = Vec::new();
    let report = cap.join("replay.json");
    assert_eq!(replay_over(&cap, &[])?.0, 0, "the control");
    std::fs::create_dir(cap.join("replay.tmp"))?;
    let (code, rep) = replay_over(&cap, &[])?;
    if code == 0 || report.exists() {
        wrong.push(format!(
            "no room for the report: exit {code}, the earlier report there: {}, valid {:?}",
            report.exists(),
            rep.map(|r| r["verdict"]["valid"].clone())
        ));
    }
    std::fs::remove_dir(cap.join("replay.tmp"))?;
    let _ = std::fs::remove_file(&report);
    std::fs::create_dir(&report)?;
    let (code, _) = replay_over(&cap, &[])?;
    if code == 0 || !report.is_dir() {
        wrong.push(format!("a directory at the report's name: exit {code}"));
    }
    std::fs::remove_dir(&report)?;
    assert_eq!(replay_over(&cap, &[])?.0, 0, "the control again");
    let valid = std::fs::read(&report)?;
    for args in [
        &["--seed"][..],
        &["--seed", "-1"],
        &["--seed", "1", "--seed", "2"],
    ] {
        let (code, _) = replay_over(&cap, args)?;
        if code != 2 || std::fs::read(&report).ok().as_deref() != Some(&valid[..]) {
            wrong.push(format!("{args:?}: exit {code}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1702 (C12.2) for a capture of the proxy's alone, and for the report its own write-out left: each of its four sealed
/// files changed after it: the consumer refuses by `sources`.
#[test]
fn t10s2b_r6b_fix3_r1702_the_proxys_report_binds_to_its_files() -> R {
    let host = captured(&[], 0, one_exchange)?;
    let mut wrong = Vec::new();
    for by in ["the replay", "the proxy"] {
        if by == "the replay" {
            assert_eq!(replay_over(&host.cap(), &[])?.0, 0, "the control");
        }
        for name in [
            "proxy-calls.jsonl",
            "proxy-c2h.bin",
            "proxy-h2c.bin",
            "proxy.jsonl",
        ] {
            let dir = host.project().join(format!("{by} {name}"));
            copy_dir(&host.cap(), &dir)?;
            std::fs::copy(host.cap().join("replay.json"), dir.join("replay.json"))?;
            let control = (lines_read(&dir)?, read_proxy(&dir)?);
            let mut bytes = std::fs::read(dir.join(name))?;
            // A change every reader of the file takes: a trailing space of a JSON line, a last byte.
            if name.ends_with(".jsonl") {
                bytes.pop();
                bytes.extend_from_slice(b" \n");
            } else {
                *bytes.last_mut().ok_or("an empty file")? ^= 1;
            }
            std::fs::write(dir.join(name), bytes)?;
            let (lines, problems) = (lines_read(&dir)?, read_proxy(&dir)?);
            if control.0 == 0 || !control.1.is_empty() {
                wrong.push(format!("{by}: {name}: the control {control:?}"));
            }
            if lines > 0 || !problems.iter().any(|p| p.contains("sources")) {
                wrong.push(format!(
                    "{by}'s report, {name} changed since: the consumer takes {lines} line(s), {problems:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The proxy's real command with `extra` options: what is not a usage error's end within 5 s: exit 2, its capture
/// directory empty. One that runs is stopped (this test's own child).
fn usage_error(extra: &[&str]) -> R<Option<String>> {
    let host = Host::start()?;
    let mut child = Command::new(example()?)
        .arg("proxy")
        .args(["--project", &host.project().to_string_lossy()])
        .args(["--log", &host.cap().join("proxy.jsonl").to_string_lossy()])
        .args(["--capture", &host.cap().to_string_lossy()])
        .args([
            "--token-file",
            &host.project().join(".hoh/host.json").to_string_lossy(),
        ])
        .args([
            "--ready",
            &host.project().join("proxy-ready.json").to_string_lossy(),
        ])
        .args(["--parent", &std::process::id().to_string()])
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let end = mono_ns() + 5_000 * MS;
    let mut status = child.try_wait()?;
    while status.is_none() && mono_ns() < end {
        std::thread::sleep(Duration::from_millis(10));
        status = child.try_wait()?;
    }
    let ran = status.is_none();
    if ran {
        Proxy { child }.stop()?;
    }
    let left: Vec<_> = std::fs::read_dir(host.cap())?.collect::<Result<_, _>>()?;
    let begin: Value = raw_lines(&host.cap().join("proxy.jsonl"))
        .ok()
        .and_then(|l| serde_json::from_slice(l.first()?).ok())
        .unwrap_or(Value::Null);
    let code = status.and_then(|s| s.code());
    Ok((code != Some(2) || !left.is_empty()).then(|| {
        format!(
            "{extra:?}: exit {code:?} (it ran: {ran}), {} file(s), the begin line's cap {} and cap_option {}",
            left.len(),
            begin["capture_cap"],
            begin["cap_option"]
        )
    }))
}

/// R-1703 (C13.1): the proxy's real command with a bare single-value option, a repeated one, both, a count that is no
/// integer from 0, an option it does not have: a usage error: exit 2, no proxy runs, its capture directory stays empty.
#[test]
fn t10s2b_r6b_fix3_r1703_the_proxys_options_are_strict() -> R {
    let mut wrong = Vec::new();
    for extra in [
        &["--capture-cap"][..],
        &["--capture-cap", "50000000", "--capture-cap"],
        &["--capture-cap", "50000000", "--capture-cap", "50000000"],
        &["--capture-cap", "-1"],
        &["--capture-cap", "1.5"],
        &["--capture-cap", "1073741825"],
        &["--pause-write-out"],
        &["--parent", "1"],
        &["--no-such-option"],
        &["a-word"],
    ] {
        wrong.extend(usage_error(extra)?);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1704 (C12.4): the capture's account of a valid report holds no class V field of the proxy's end record, the report
/// the proxy writes itself included.
#[test]
fn t10s2b_r6b_fix3_r1704_a_validated_field_of_the_proxys_is_not_published() -> R {
    let host = captured(&[], 0, one_exchange)?;
    let table = schema(&example()?)?;
    let own: Value = serde_json::from_slice(&std::fs::read(host.cap().join("replay.json"))?)?;
    let (code, rep) = replay(&host.cap())?;
    assert_eq!(code, 0, "{}", rep["verdict"]);
    for (by, rep) in [("the proxy", own), ("the replay", rep)] {
        let held = v_fields(&table, Half::Proxy, &rep["capture"]);
        assert_eq!(held, Vec::<String>::new(), "{by}: published class V fields");
        assert_eq!(rep["capture"]["cap_option"], json!(false), "{by}");
    }
    Ok(())
}

/// R-1708 (C13.6) for the proxy's lines: each line's class is the table's.
#[test]
fn t10s2b_r6b_fix3_r1708_the_proxys_lines_classes_are_the_tables() -> R {
    let table = schema(&example()?)?;
    let mut wrong = Vec::new();
    for (name, host, _) in captures()? {
        let apart = classes(&table, Half::Proxy, &call_records(&capture(name, &host)?)?);
        wrong.extend(apart.into_iter().map(|why| format!("{name}: {why}")));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
